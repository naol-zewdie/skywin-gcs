//! The station's live feed to the operations server (plan section 9, "Operations center and
//! remote viewing"): its snapshot once a second and, while someone on the server watches, its
//! payloads' video (each aircraft's only while someone watches it), so remote viewers need not
//! reach the station. See `skywin_proto::live`.
//!
//! Flying never depends on it: when the server is away the feed retries with backoff, and
//! when the uplink cannot keep up, video frames are dropped up to the next key frame rather
//! than queued (a late picture is worth less than a current one).

use crate::App;
use futures_util::StreamExt;
use skywin_proto::live::{encode, LiveFrame};
use skywin_sync::ops::LiveLink;
use skywin_video::ingest::Event;
use skywin_video::ts::VideoCodec;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

/// The aircraft whose video someone at the operations centre watches.
type Wanted = Arc<Mutex<HashSet<u8>>>;

const SNAPSHOT_EVERY: Duration = Duration::from_secs(1);
/// How often the station asks whether anyone watches its video.
const WANTED_EVERY: Duration = Duration::from_secs(2);
/// Frames waiting for the uplink; beyond this, video is dropped up to the next key frame.
const QUEUE: usize = 64;
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);

pub fn spawn(app: Arc<App>, link: LiveLink) {
    let want: Wanted = Arc::default();
    if !app.video.is_empty() {
        let ours: HashSet<u8> = app.video.iter().map(|v| v.cfg.aircraft).collect();
        let (link, want) = (link.clone(), want.clone());
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(WANTED_EVERY);
            loop {
                iv.tick().await;
                // Unreachable server: nobody is watching.
                let now: HashSet<u8> = link.wanted().await.map(|a| a.into_iter().filter(|x| ours.contains(x)).collect()).unwrap_or_default();
                let before = std::mem::replace(&mut *want.lock().unwrap(), now.clone());
                for &aircraft in now.symmetric_difference(&before) {
                    tracing::info!(aircraft, watched = now.contains(&aircraft), "video to the operations server");
                }
            }
        });
    }
    tokio::spawn(async move {
        let mut wait = RETRY_FIRST;
        // Warn once per distinct failure, not on every retry.
        let mut last_error: Option<String> = None;
        loop {
            let started = Instant::now();
            let (tx, rx) = mpsc::channel(QUEUE);
            let feeder = tokio::spawn(feed(app.clone(), tx, want.clone()));
            let result = link.stream(rx).await;
            feeder.abort();
            match result {
                Ok(()) => {
                    tracing::info!("live feed closed by the operations server");
                    last_error = None;
                }
                Err(e) if last_error.as_ref() != Some(&e) => {
                    tracing::warn!(error = %e, "live feed to the operations server interrupted; retrying");
                    last_error = Some(e);
                }
                Err(e) => tracing::debug!(error = %e, "live feed to the operations server still down"),
            }
            if started.elapsed() > Duration::from_secs(60) {
                wait = RETRY_FIRST;
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(RETRY_MAX);
        }
    });
}

/// Feed one upload until the server stops taking frames.
async fn feed(app: Arc<App>, tx: mpsc::Sender<Vec<u8>>, want: Wanted) {
    // Every payload's frames, tagged with its aircraft; a payload whose ingest ends drops out.
    let mut video = futures_util::stream::select_all(app.video.iter().map(|v| {
        let aircraft = v.cfg.aircraft;
        Box::pin(futures_util::stream::unfold(v.ingest.subscribe(), move |mut rx| async move {
            match rx.recv().await {
                Err(RecvError::Closed) => None,
                ev => Some(((aircraft, ev), rx)),
            }
        }))
    }));
    let mut snaps = app.snapshot.subscribe();
    let mut tick = tokio::time::interval(SNAPSHOT_EVERY);
    // A viewer can only start at a key frame, and so can each aircraft's stream after a gap.
    let mut skip_to_key: HashMap<u8, bool> = HashMap::new();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let s = snaps.borrow_and_update().clone();
                if s.is_empty() {
                    continue;
                }
                // Full: the uplink is slow; the next snapshot comes in a second.
                if let Err(TrySendError::Closed(_)) = tx.try_send(encode(&LiveFrame::Snapshot(s.as_bytes().to_vec()))) {
                    return;
                }
            }
            Some((aircraft, ev)) = video.next() => {
                let skip = skip_to_key.entry(aircraft).or_insert(true);
                match ev {
                    Ok(Event::Video { codec: VideoCodec::H264, pts, key, data }) => {
                        if !want.lock().unwrap().contains(&aircraft) {
                            *skip = true;
                            continue;
                        }
                        if *skip && !key {
                            continue;
                        }
                        match tx.try_send(encode(&LiveFrame::Video { aircraft, key, pts, data: data.to_vec() })) {
                            Ok(()) => *skip = false,
                            Err(TrySendError::Full(_)) => *skip = true,
                            Err(TrySendError::Closed(_)) => return,
                        }
                    }
                    Ok(_) => {}
                    Err(_) => *skip = true,
                }
            }
        }
    }
}
