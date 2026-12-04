//! Skywin operations server (plan sections 10 and 14). Field stations push closed mission
//! records, their FlightLens analysis, flight logs and their audit log here whenever they can
//! reach it; the operations centre reads records, audit and fleet totals across stations.
//!
//! The server never talks to aircraft and never commands anything. Stations fly without it
//! (NF-06): it only ever receives copies.

pub mod bridge;
pub mod db;
pub mod live;
pub mod testing;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use db::{Db, DbError};
use serde::Deserialize;
use serde_json::{json, Value};
use skywin_auth::{Sessions, UserStore};
use skywin_proto::api::{LogSync, RecordSummary};
use skywin_recorder::AuditEntry;
use std::net::SocketAddr;
use std::path::PathBuf;
use skywin_records::fleet::Rules;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tower_http::services::{ServeDir, ServeFile};

/// Largest flight log accepted in one upload.
const MAX_LOG_BYTES: usize = 1 << 30;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// HTTPS address for stations and the operations centre. Beyond localhost it needs `tls`.
    pub listen: String,
    #[serde(default)]
    pub tls: Option<TlsConfig>,
    /// e.g. postgres://skywin:<password>@db:5432/skywin
    pub database_url: String,
    /// Flight logs are stored here, one folder per station.
    pub data_dir: PathBuf,
    /// Operations-centre accounts (same format as the core's users.yaml).
    pub users_file: PathBuf,
    /// Maintenance rules, the same file the stations use (config/maintenance.yaml). Without it
    /// the built-in defaults apply and the server says so at start.
    #[serde(default)]
    pub maintenance_file: Option<PathBuf>,
    /// The built operations-centre pages (clients/ops/dist). Without it only the API is served.
    #[serde(default)]
    pub web_dir: Option<PathBuf>,
    /// FlightLens next to the server. The server then sends every flight log a station could
    /// not send itself and writes the verdict back (plan section 10).
    #[serde(default)]
    pub flightlens: Option<skywin_sync::FlightLensConfig>,
    /// Live relay of stations' state and video to remote viewers.
    #[serde(default)]
    pub live: live::LiveConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TlsConfig {
    pub cert: PathBuf,
    pub key: PathBuf,
}

impl Config {
    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
        // Windows editors (Notepad, PowerShell 5) may start the file with a byte-order mark.
        let text = text.trim_start_matches('\u{feff}');
        let mut cfg: Self = serde_yaml::from_str(text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        // Containers pass the database URL (with its password) in the environment, so the
        // config file holds no secret.
        if let Ok(url) = std::env::var("SKYWIN_DATABASE_URL")
            && !url.is_empty()
        {
            cfg.database_url = url;
        }
        // Inside a container the server's own address is not one browsers can reach: compose
        // passes the host's address for live video.
        if let Ok(ips) = std::env::var("SKYWIN_WEBRTC_IPS")
            && !ips.trim().is_empty()
        {
            cfg.live.webrtc_ips = ips
                .split(',')
                .map(|s| s.trim().parse().map_err(|e| anyhow::anyhow!("SKYWIN_WEBRTC_IPS: {s:?}: {e}")))
                .collect::<anyhow::Result<_>>()?;
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.tls.is_none() && !skywin_tls::listen_is_local(&self.listen) {
            anyhow::bail!(
                "listen {} accepts connections from other machines, which needs tls (cert and key); \
                 create a certificate with `skywin-server tls self-signed`, or listen on 127.0.0.1",
                self.listen
            );
        }
        if let Some(f) = &self.flightlens {
            f.validate()?;
        }
        Ok(())
    }
}

pub struct App {
    pub cfg: Config,
    pub db: Db,
    pub rules: Rules,
    users: UserStore,
    sessions: Mutex<Sessions>,
    pub live: live::Hub,
}

pub struct Server {
    pub addr: SocketAddr,
    pub app: Arc<App>,
}

pub async fn start(cfg: Config, users: UserStore) -> anyhow::Result<Server> {
    cfg.validate()?;
    let tls = match &cfg.tls {
        Some(t) => Some((skywin_tls::server_config(&t.cert, &t.key)?, skywin_tls::fingerprint(&t.cert)?)),
        None => None,
    };
    let rules = match &cfg.maintenance_file {
        Some(p) => skywin_records::fleet::load_rules(p).map_err(anyhow::Error::msg)?,
        None => {
            tracing::warn!("no maintenance_file: using the built-in maintenance rules, which may differ from the stations'");
            Rules::default()
        }
    };
    std::fs::create_dir_all(cfg.data_dir.join("logs"))?;
    let db = Db::connect(&cfg.database_url).await?;
    let listener = tokio::net::TcpListener::bind(&cfg.listen).await.map_err(|e| anyhow::anyhow!("listen on {}: {e}", cfg.listen))?;
    let addr = listener.local_addr()?;
    let live = live::Hub::new(cfg.live.clone());
    let app = Arc::new(App { cfg, db, rules, users, sessions: Mutex::new(Sessions::default()), live });
    let router = router(app.clone());
    match tls {
        Some((server_cfg, fingerprint)) => {
            tracing::info!(%fingerprint, "TLS on");
            let listener = skywin_tls::TlsListener::new(listener, server_cfg)?;
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, router).await {
                    tracing::error!(error = %e, "server stopped");
                }
            });
        }
        None => {
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, router).await {
                    tracing::error!(error = %e, "server stopped");
                }
            });
        }
    }
    if let Some(b) = bridge::Bridge::new(app.clone()) {
        tracing::info!(url = %app.cfg.flightlens.as_ref().map_or("", |f| f.url.as_str()), "FlightLens bridge on");
        tokio::spawn(b.run());
    }
    tracing::info!(%addr, tls = app.cfg.tls.is_some(), "skywin operations server listening");
    Ok(Server { addr, app })
}

fn router(app: Arc<App>) -> Router {
    let mut r = Router::new()
        // Stations (sync key).
        .route("/api/sync/audit", get(audit_position).post(audit_append))
        .route("/api/sync/records/{id}", put(put_record))
        .route("/api/sync/records/{id}/analysis", put(put_analysis))
        .route("/api/sync/records/{id}/log", put(put_log).layer(DefaultBodyLimit::max(MAX_LOG_BYTES)))
        .route("/api/sync/analyses", get(analyses))
        // The live feed has no size limit: it is one upload for as long as the station runs.
        .route("/api/sync/live", post(live_upload).layer(DefaultBodyLimit::disable()))
        .route("/api/sync/live/wanted", get(live_wanted))
        // Operations centre (user sign-in).
        .route("/api/login", post(login))
        .route("/api/stations", get(stations))
        .route("/api/records", get(records))
        .route("/api/records/{id}", get(record))
        .route("/api/records/{id}/log", get(record_log))
        .route("/api/audit/{station}", get(audit))
        .route("/api/fleet", get(fleet))
        .route("/api/flightlens", get(flightlens_status))
        .route("/api/live", get(live_list))
        .route("/api/live/{station}/{aircraft}/video", post(live_video))
        .route("/api/health", get(|| async { Json(json!({"ok": true, "version": skywin_proto::CORE_VERSION})) }))
        .route("/api/{*rest}", get(|| async { ApiError(StatusCode::NOT_FOUND, "no such API".into()) }))
        .layer(DefaultBodyLimit::max(16 << 20));
    if let Some(dir) = &app.cfg.web_dir {
        r = r.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html"))));
    }
    r.with_state(app)
}

// ---- Errors -----------------------------------------------------------------------------------

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<DbError> for ApiError {
    fn from(e: DbError) -> Self {
        match e {
            DbError::Conflict(m) => Self(StatusCode::CONFLICT, m),
            DbError::NotFound(m) => Self(StatusCode::NOT_FOUND, m),
            DbError::Forbidden(m) => Self(StatusCode::FORBIDDEN, m),
            DbError::Pg(e) => {
                tracing::error!(error = %e, "database error");
                Self(StatusCode::SERVICE_UNAVAILABLE, "database unavailable".into())
            }
        }
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ")
}

/// The station behind a sync request: its name header and its current sync key.
async fn station(app: &App, h: &HeaderMap) -> Result<String, ApiError> {
    let unauthorized = || ApiError(StatusCode::UNAUTHORIZED, "unknown station or wrong sync key".into());
    let name = h.get("x-skywin-station").and_then(|v| v.to_str().ok()).ok_or_else(unauthorized)?;
    let key = bearer(h).ok_or_else(unauthorized)?;
    let version = h.get("x-skywin-version").and_then(|v| v.to_str().ok()).filter(|v| v.len() <= 40);
    if app.db.check_station(name, key, version).await? {
        Ok(name.to_string())
    } else {
        tracing::warn!(station = name, "sync refused: unknown station or wrong key");
        Err(unauthorized())
    }
}

/// An operations-centre user session.
fn user(app: &App, h: &HeaderMap) -> Result<String, ApiError> {
    let token = bearer(h).ok_or(ApiError(StatusCode::UNAUTHORIZED, "sign in first".into()))?;
    let mut sessions = app.sessions.lock().unwrap();
    let expired = || ApiError(StatusCode::UNAUTHORIZED, "session expired; sign in again".into());
    let s = sessions.get(token).ok_or_else(expired)?;
    if skywin_proto::time::utc_ms().saturating_sub(s.created_utc_ms) > SESSION_MS {
        sessions.remove(token);
        return Err(expired());
    }
    Ok(s.username.clone())
}

/// Operations-centre sessions last one working day.
const SESSION_MS: u64 = 12 * 3600 * 1000;

/// Record ids become file names: letters, digits, '-', '_' and '.' only.
fn valid_id(id: &str) -> Result<(), ApiError> {
    let ok = !id.is_empty()
        && id.len() <= 80
        && !id.starts_with('.')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok { Ok(()) } else { Err(ApiError(StatusCode::BAD_REQUEST, format!("bad record id {id:?}"))) }
}

// ---- Station sync -----------------------------------------------------------------------------

/// The station's live feed (`skywin_proto::live`): read until the station closes it. A
/// corrupt stream ends the upload; the station reconnects.
async fn live_upload(State(app): State<Arc<App>>, h: HeaderMap, body: axum::body::Body) -> Result<StatusCode, ApiError> {
    use futures_util::StreamExt;
    let station = station(&app, &h).await?;
    tracing::info!(%station, "live feed connected");
    app.live.upload_started(&station);
    let mut stream = body.into_data_stream();
    let mut dec = skywin_proto::live::Decoder::default();
    let result = 'feed: loop {
        let Some(chunk) = stream.next().await else { break Ok(StatusCode::NO_CONTENT) };
        let Ok(chunk) = chunk else { break Ok(StatusCode::NO_CONTENT) };
        dec.push(&chunk);
        loop {
            match dec.next_frame() {
                Ok(Some(f)) => app.live.frame(&station, f),
                Ok(None) => break,
                Err(e) => break 'feed Err(ApiError(StatusCode::BAD_REQUEST, format!("live feed: {e}"))),
            }
        }
    };
    app.live.upload_ended(&station);
    tracing::info!(%station, "live feed closed");
    result
}

async fn live_wanted(State(app): State<Arc<App>>, h: HeaderMap) -> ApiResult {
    let station = station(&app, &h).await?;
    Ok(Json(json!({ "video": app.live.wanted(&station) })))
}

async fn audit_position(State(app): State<Arc<App>>, h: HeaderMap) -> ApiResult {
    let st = station(&app, &h).await?;
    let (count, last_hash) = app.db.audit_position(&st).await?;
    Ok(Json(json!({ "count": count, "last_hash": last_hash })))
}

#[derive(Deserialize)]
struct AuditBatch {
    entries: Vec<AuditEntry>,
}

async fn audit_append(State(app): State<Arc<App>>, h: HeaderMap, Json(b): Json<AuditBatch>) -> ApiResult {
    let st = station(&app, &h).await?;
    let (count, last_hash) = app.db.append_audit(&st, &b.entries).await.inspect_err(|e| {
        if matches!(e, DbError::Conflict(_)) {
            tracing::warn!(station = %st, error = %e, "audit batch refused");
        }
    })?;
    Ok(Json(json!({ "count": count, "last_hash": last_hash })))
}

async fn put_record(State(app): State<Arc<App>>, h: HeaderMap, Path(id): Path<String>, Json(r): Json<RecordSummary>) -> ApiResult {
    let st = station(&app, &h).await?;
    valid_id(&id)?;
    if r.id != id {
        return Err(ApiError(StatusCode::BAD_REQUEST, format!("record id {} does not match the URL", r.id)));
    }
    let new = app.db.put_record(&st, &r).await?;
    if new {
        tracing::info!(station = %st, record = %id, aircraft = %r.aircraft_name, "record received");
    }
    Ok(Json(json!({ "stored": new })))
}

async fn put_analysis(State(app): State<Arc<App>>, h: HeaderMap, Path(id): Path<String>, Json(a): Json<LogSync>) -> ApiResult {
    let st = station(&app, &h).await?;
    valid_id(&id)?;
    app.db.put_analysis(&st, &id, &a).await?;
    Ok(Json(json!({ "stored": true })))
}

async fn put_log(State(app): State<Arc<App>>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> ApiResult {
    let st = station(&app, &h).await?;
    valid_id(&id)?;
    app.db.check_log_owner(&st, &id).await?;
    let claimed = h.get("x-sha256").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let actual = db::sha256_hex(&body);
    if claimed != actual {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "flight log damaged in transit (SHA-256 mismatch)".into()));
    }
    if let Some((held, _)) = app.db.log(&id).await? {
        if held == actual {
            return Ok(Json(json!({ "stored": false })));
        }
        return Err(ApiError(StatusCode::CONFLICT, format!("record {id} already has a different flight log")));
    }
    let dir = app.cfg.data_dir.join("logs").join(&st);
    let path = dir.join(format!("{id}.tlog"));
    let part = dir.join(format!("{id}.tlog.part"));
    let write = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(&part, &body).await?;
        tokio::fs::rename(&part, &path).await
    };
    write.await.map_err(|e| {
        tracing::error!(error = %e, path = %path.display(), "cannot store flight log");
        ApiError(StatusCode::SERVICE_UNAVAILABLE, "cannot store the flight log now".into())
    })?;
    app.db.put_log(&id, &actual, body.len() as u64, &path.to_string_lossy()).await?;
    tracing::info!(station = %st, record = %id, bytes = body.len(), "flight log received");
    Ok(Json(json!({ "stored": true })))
}

#[derive(Deserialize)]
struct AnalysesQuery {
    ids: String,
}

/// Final FlightLens analyses (from the bridge or the station itself) of this station's records.
async fn analyses(State(app): State<Arc<App>>, h: HeaderMap, Query(q): Query<AnalysesQuery>) -> ApiResult {
    let st = station(&app, &h).await?;
    let ids: Vec<String> = q.ids.split(',').filter(|s| !s.is_empty()).take(200).map(String::from).collect();
    for id in &ids {
        valid_id(id)?;
    }
    Ok(Json(Value::Array(app.db.final_analyses(&st, &ids).await?)))
}

// ---- Operations centre ------------------------------------------------------------------------

/// Whether the server sends logs to FlightLens, and how many wait.
async fn flightlens_status(State(app): State<Arc<App>>, h: HeaderMap) -> ApiResult {
    user(&app, &h)?;
    let mut s = app.db.bridge_status().await?;
    s["configured"] = json!(app.cfg.flightlens.is_some());
    Ok(Json(s))
}

#[derive(Deserialize)]
struct Login {
    username: String,
    password: String,
}

/// Live state of every station that has sent any (read-only).
async fn live_list(State(app): State<Arc<App>>, h: HeaderMap) -> ApiResult {
    user(&app, &h)?;
    Ok(Json(app.live.list()))
}

#[derive(Deserialize)]
struct VideoOffer {
    sdp: String,
}

/// Watch a station's payload video over WebRTC, relayed by the server.
async fn live_video(State(app): State<Arc<App>>, h: HeaderMap, Path((station, aircraft)): Path<(String, u8)>, Json(o): Json<VideoOffer>) -> ApiResult {
    user(&app, &h)?;
    match app.live.offer(&station, aircraft, &o.sdp).await {
        Ok(sdp) => Ok(Json(json!({ "sdp": sdp }))),
        Err((code, msg)) => {
            let status = match code {
                "not_live" => StatusCode::NOT_FOUND,
                "busy" | "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::BAD_REQUEST,
            };
            Err(ApiError(status, msg))
        }
    }
}

async fn login(State(app): State<Arc<App>>, Json(l): Json<Login>) -> ApiResult {
    let Some(u) = app.users.verify(&l.username, &l.password) else {
        tracing::warn!(user = %l.username, "operations sign-in refused");
        return Err(ApiError(StatusCode::UNAUTHORIZED, "username and password don't match".into()));
    };
    let s = app.sessions.lock().unwrap().create(u, "ops-server");
    tracing::info!(user = %s.username, "operations sign-in");
    Ok(Json(json!({ "token": s.token, "user": s.info() })))
}

async fn stations(State(app): State<Arc<App>>, h: HeaderMap) -> ApiResult {
    user(&app, &h)?;
    Ok(Json(app.db.stations().await?))
}

#[derive(Deserialize)]
struct RecordQuery {
    station: Option<String>,
    aircraft: Option<String>,
    limit: Option<i64>,
}

async fn records(State(app): State<Arc<App>>, h: HeaderMap, Query(q): Query<RecordQuery>) -> ApiResult {
    user(&app, &h)?;
    let limit = q.limit.unwrap_or(200).clamp(1, 2000);
    Ok(Json(Value::Array(app.db.records(q.station.as_deref(), q.aircraft.as_deref(), limit).await?)))
}

async fn record(State(app): State<Arc<App>>, h: HeaderMap, Path(id): Path<String>) -> ApiResult {
    user(&app, &h)?;
    Ok(Json(app.db.record(&id).await?))
}

async fn record_log(State(app): State<Arc<App>>, h: HeaderMap, Path(id): Path<String>) -> Result<Response, ApiError> {
    user(&app, &h)?;
    let (_, path) = app.db.log(&id).await?.ok_or(ApiError(StatusCode::NOT_FOUND, format!("no flight log for {id}")))?;
    let bytes = tokio::fs::read(&path).await.map_err(|_| ApiError(StatusCode::NOT_FOUND, format!("flight log for {id} missing on disk")))?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (axum::http::header::CONTENT_DISPOSITION, format!("attachment; filename=\"{id}.tlog\"")),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Deserialize)]
struct AuditQuery {
    from: Option<u64>,
    limit: Option<i64>,
}

async fn audit(State(app): State<Arc<App>>, h: HeaderMap, Path(st): Path<String>, Query(q): Query<AuditQuery>) -> ApiResult {
    user(&app, &h)?;
    let limit = q.limit.unwrap_or(500).clamp(1, 5000);
    Ok(Json(Value::Array(app.db.audit(&st, q.from.unwrap_or(0), limit).await?)))
}

/// The fleet across all stations, with the same rules and states as a station's fleet view.
/// The server sees closed flights only, so it never reports an aircraft as flying.
async fn fleet(State(app): State<Arc<App>>, h: HeaderMap) -> ApiResult {
    user(&app, &h)?;
    let flights = app.db.flights().await?;
    let history = app.db.maintenance_history().await?;
    let stations = app.db.aircraft_stations().await?;
    let (aircraft, batteries) = skywin_records::fleet::derive(&flights, &history, &[], &app.rules, &HashSet::new());
    let aircraft: Vec<Value> = aircraft
        .into_iter()
        .map(|a| {
            let mut v = serde_json::to_value(&a).expect("serialisable");
            v["stations"] = json!(stations.get(&a.name).cloned().unwrap_or_default());
            v
        })
        .collect();
    Ok(Json(json!({ "aircraft": aircraft, "batteries": batteries, "server_version": skywin_proto::CORE_VERSION })))
}
