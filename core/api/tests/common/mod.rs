//! Shared end-to-end test helpers: core + px4sim + a raw WebSocket client.
#![allow(dead_code)]

pub mod viewer;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use skywin_auth::{User, UserStore};
use skywin_core::config::Config;
use skywin_links::{LinkConfig, LinkKind, LinkTimings};
use skywin_proto::api::{LinkRole, Role};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

pub const PW: &str = "test-password-1";

pub fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn tmp_dir(name: &str) -> PathBuf {
    // A counter as well as the time: parallel tests may read the same microsecond.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("skywin-e2e-{name}-{}-{n}-{}", std::process::id(), skywin_proto::time::utc_us()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn users() -> UserStore {
    let hash = skywin_auth::hash_password(PW);
    let u = |name: &str, roles: Vec<Role>| User {
        username: name.into(),
        display_name: name.into(),
        roles,
        password_hash: hash.clone(),
        disabled: false,
    };
    UserStore::in_memory(vec![
        u("pilot", vec![Role::Pilot]),
        u("pilot2", vec![Role::Pilot]),
        u("cmdr", vec![Role::Commander]),
        u("obs", vec![Role::Observer]),
        u("payload", vec![Role::Payload]),
        u("lead", vec![Role::Pilot, Role::Payload, Role::Commander]),
        u("admin", vec![Role::Admin]),
    ])
}

pub fn config(name: &str, links: Vec<(&str, LinkRole, u16)>) -> Config {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    Config {
        station_name: "test-station".into(),
        listen: "127.0.0.1:0".into(),
        tls: None,
        data_dir: tmp_dir(name),
        users_file: None,
        tiers_file: repo.join("config/tiers.yaml"),
        templates_dir: repo.join("config/templates"),
        procedures_dir: repo.join("config/procedures"),
        mission_limits: Default::default(),
        px4_params_dir: repo.join("config/px4-params"),
        maintenance_file: repo.join("config/maintenance.yaml"),
        flightlens: None,
        ops_server: None,
        video: vec![],
        alerts: Default::default(),
        static_dir: None,
        authority_grace_s: 2,
        maintenance_mode: false,
        record_sessions: true,
        aircraft_names: HashMap::from([(1, "SW-01".into())]),
        links: links
            .into_iter()
            .map(|(n, role, port)| LinkConfig {
                name: n.into(),
                role,
                kind: LinkKind::UdpListen { bind: format!("127.0.0.1:{port}") },
            })
            .collect(),
        link_timings: LinkTimings::default(),
        stale_after: Default::default(),
        signing: None,
        release_keys_dir: repo.join("config/release-keys"),
        maps_dir: None,
        map_keys_dir: None,
        signing_passphrase: None,
    }
}

pub struct Client {
    pub ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pub next: u32,
    pub snapshot: Value,
    pub alerts: Value,
    pub notices: Vec<String>,
}

impl Client {
    pub async fn connect(addr: std::net::SocketAddr) -> Self {
        let (ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
        let mut c = Self { ws, next: 1, snapshot: Value::Null, alerts: Value::Null, notices: vec![] };
        let hello = c.recv().await;
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["schema_version"], 1);
        c
    }

    pub async fn login(addr: std::net::SocketAddr, user: &str, station: &str) -> Self {
        let mut c = Self::connect(addr).await;
        let r = c.request(json!({"type": "login", "username": user, "password": PW, "station": station})).await;
        assert_eq!(r["status"], "logged_in", "{r}");
        c
    }

    pub async fn recv(&mut self) -> Value {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(15), self.ws.next()).await.expect("no message").unwrap().unwrap();
            if let Message::Text(t) = m {
                let v: Value = serde_json::from_str(&t).unwrap();
                match v["type"].as_str() {
                    Some("snapshot") => self.snapshot = v["snapshot"].clone(),
                    Some("alerts") => self.alerts = v.clone(),
                    Some("notice") => self.notices.push(v["text"].as_str().unwrap_or_default().to_string()),
                    _ => {}
                }
                return v;
            }
        }
    }

    /// Send a request and return its reply body.
    pub async fn request(&mut self, mut body: Value) -> Value {
        let id = self.next;
        self.next += 1;
        body["req_id"] = json!(id);
        self.ws.send(Message::Text(body.to_string().into())).await.unwrap();
        loop {
            let v = self.recv().await;
            if v["type"] == "reply" && v["req_id"] == id {
                return v["reply"].clone();
            }
        }
    }

    pub async fn command(&mut self, cmd: Value) -> Value {
        self.request(json!({"type": "command", "aircraft": 1, "command": cmd})).await
    }

    /// Request + confirm (with an optional reason). Returns the final reply.
    pub async fn confirmed(&mut self, cmd: Value, reason: Option<&str>) -> Value {
        let r = self.command(cmd).await;
        assert_eq!(r["status"], "confirm_required", "{r}");
        let token = r["confirm"]["token"].as_str().unwrap().to_string();
        self.request(json!({"type": "confirm", "token": token, "reason": reason})).await
    }

    pub async fn authority(&mut self, action: &str) -> Value {
        self.request(json!({"type": "authority", "aircraft": 1, "action": {"kind": action}})).await
    }

    pub fn aircraft(&self) -> Value {
        self.snapshot["aircraft"].as_array().and_then(|a| a.first().cloned()).unwrap_or(Value::Null)
    }

    pub async fn wait_for(&mut self, what: &str, secs: u64, pred: impl Fn(&Client) -> bool) {
        let end = Instant::now() + Duration::from_secs(secs);
        while !pred(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}; aircraft = {}", self.aircraft());
            self.recv().await;
        }
    }

    pub async fn wait_connected(&mut self) {
        self.wait_for("aircraft connected", 15, |c| c.aircraft()["connected"] == true && c.aircraft()["home"].is_object()).await;
    }
}

pub fn outcome(r: &Value) -> &str {
    r["outcome"].as_str().unwrap_or_else(|| r["status"].as_str().unwrap_or("?"))
}

pub fn audit_lines(core: &skywin_core::Core) -> Vec<Value> {
    let p = core.app.cfg.audit_path();
    std::fs::read_to_string(p)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad audit line {l:?}: {e}")))
        .collect()
}

pub async fn single_link() -> (skywin_core::Core, skywin_px4sim::SimHandle) {
    let port = free_udp_port();
    let core = skywin_core::start(config("single", vec![("radio", LinkRole::Primary, port)]), users())
        .await
        .unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig { links: vec![format!("127.0.0.1:{port}")], ..Default::default() })
        .await
        .unwrap();
    (core, sim)
}
