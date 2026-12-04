//! The station's live feed to the operations server (plan section 9, "Operations center and
//! remote viewing"): its snapshot once a second and, while someone on the server watches, its
//! payload's video, so remote viewers need not reach the station. See `skywin_proto::live`.
//!
//! Flying never depends on it: when the server is away the feed retries with backoff, and
//! when the uplink cannot keep up, video frames are dropped up to the next key frame rather
//! than queued (a late picture is worth less than a current one).

use crate::App;
use skywin_proto::live::{encode, LiveFrame};
use skywin_sync::ops::LiveLink;
use skywin_video::ingest::Event;
use skywin_video::ts::VideoCodec;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{broadcast, mpsc};

const SNAPSHOT_EVERY: Duration = Duration::from_secs(1);
/// How often the station asks whether anyone watches its video.
const WANTED_EVERY: Duration = Duration::from_secs(2);
/// Frames waiting for the uplink; beyond this, video is dropped up to the next key frame.
const QUEUE: usize = 64;
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);

pub fn spawn(app: Arc<App>, link: LiveLink) {
    let want = Arc::new(AtomicBool::new(false));
    if let Some(v) = app.video.as_ref() {
        let (link, want, aircraft) = (link.clone(), want.clone(), v.cfg.aircraft);
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(WANTED_EVERY);
            loop {
                iv.tick().await;
                let on = link.wanted().await.map(|a| a.contains(&aircraft)).unwrap_or(false);
                if want.swap(on, Ordering::Relaxed) != on {
                    tracing::info!(aircraft, watched = on, "video to the operations server");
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

async fn next_video(v: &mut Option<(u8, broadcast::Receiver<Event>)>) -> (u8, Result<Event, RecvError>) {
    match v {
        Some((a, rx)) => (*a, rx.recv().await),
        None => std::future::pending().await,
    }
}

/// Feed one upload until the server stops taking frames.
async fn feed(app: Arc<App>, tx: mpsc::Sender<Vec<u8>>, want: Arc<AtomicBool>) {
    let mut video = app.video.as_ref().map(|v| (v.cfg.aircraft, v.ingest.subscribe()));
    let mut snaps = app.snapshot.subscribe();
    let mut tick = tokio::time::interval(SNAPSHOT_EVERY);
    // A viewer can only start at a key frame, and so can the stream after a gap.
    let mut skip_to_key = true;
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
            (aircraft, ev) = next_video(&mut video) => match ev {
                Ok(Event::Video { codec: VideoCodec::H264, pts, key, data }) => {
                    if !want.load(Ordering::Relaxed) {
                        skip_to_key = true;
                        continue;
                    }
                    if skip_to_key && !key {
                        continue;
                    }
                    match tx.try_send(encode(&LiveFrame::Video { aircraft, key, pts, data: data.to_vec() })) {
                        Ok(()) => skip_to_key = false,
                        Err(TrySendError::Full(_)) => skip_to_key = true,
                        Err(TrySendError::Closed(_)) => return,
                    }
                }
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => skip_to_key = true,
                Err(RecvError::Closed) => video = None,
            },
        }
    }
}
