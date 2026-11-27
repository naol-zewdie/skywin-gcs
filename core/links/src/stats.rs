//! Per-link statistics: packet loss from MAVLink sequence gaps, round-trip time from TIMESYNC,
//! RSSI from RADIO_STATUS.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Loss is measured over this window of one-second buckets.
const WINDOW_SECS: usize = 10;

#[derive(Debug, Default, Clone, Copy)]
struct Bucket {
    second: u64,
    received: u32,
    lost: u32,
}

#[derive(Debug)]
pub struct Stats {
    started: Instant,
    last_seq: HashMap<(u8, u8), u8>,
    buckets: VecDeque<Bucket>,
    pub rx_packets: u64,
    pub rx_bytes: u64,
    pub last_rx: Option<Instant>,
    pub rtt_ms: Option<f32>,
    pub rssi: Option<u8>,
    pub error: Option<String>,
    pub blocked: u64,
}

impl Default for Stats {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl Stats {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            last_seq: HashMap::new(),
            buckets: VecDeque::new(),
            rx_packets: 0,
            rx_bytes: 0,
            last_rx: None,
            rtt_ms: None,
            rssi: None,
            error: None,
            blocked: 0,
        }
    }

    fn bucket(&mut self, now: Instant) -> &mut Bucket {
        let second = now.duration_since(self.started).as_secs();
        if self.buckets.back().map(|b| b.second) != Some(second) {
            self.buckets.push_back(Bucket { second, ..Default::default() });
            while self.buckets.len() > WINDOW_SECS {
                self.buckets.pop_front();
            }
        }
        self.buckets.back_mut().expect("just pushed")
    }

    /// Record one received frame.
    pub fn on_frame(&mut self, now: Instant, system_id: u8, component_id: u8, seq: u8, bytes: usize) {
        self.rx_packets += 1;
        self.rx_bytes += bytes as u64;
        self.last_rx = Some(now);
        self.error = None;
        let lost = match self.last_seq.insert((system_id, component_id), seq) {
            Some(prev) => {
                let gap = seq.wrapping_sub(prev).wrapping_sub(1);
                // A large "gap" is a reordering or a sender reboot, not 200 lost packets.
                if gap < 128 { gap as u32 } else { 0 }
            }
            None => 0,
        };
        let b = self.bucket(now);
        b.received += 1;
        b.lost += lost;
    }

    /// Loss over the last few seconds, `None` before anything was received in the window.
    pub fn loss_pct(&self, now: Instant) -> Option<f32> {
        let current = now.duration_since(self.started).as_secs();
        let (recv, lost) = self
            .buckets
            .iter()
            .filter(|b| current.saturating_sub(b.second) < WINDOW_SECS as u64)
            .fold((0u32, 0u32), |(r, l), b| (r + b.received, l + b.lost));
        if recv + lost == 0 { None } else { Some(100.0 * lost as f32 / (recv + lost) as f32) }
    }

    /// Smoothed round-trip time.
    pub fn on_rtt(&mut self, rtt: Duration) {
        let ms = rtt.as_secs_f32() * 1000.0;
        self.rtt_ms = Some(match self.rtt_ms {
            Some(prev) => prev * 0.7 + ms * 0.3,
            None => ms,
        });
    }

    pub fn last_rx_age(&self, now: Instant) -> Option<Duration> {
        self.last_rx.map(|t| now.saturating_duration_since(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_sequence_gaps_as_loss() {
        let t0 = Instant::now();
        let mut s = Stats::new(t0);
        for seq in [0u8, 1, 2, 5, 6] {
            s.on_frame(t0, 1, 1, seq, 20);
        }
        // 5 received, 2 lost (3 and 4).
        let loss = s.loss_pct(t0).unwrap();
        assert!((loss - 100.0 * 2.0 / 7.0).abs() < 0.01, "{loss}");
    }

    #[test]
    fn sequence_wrap_is_not_loss_and_components_are_separate() {
        let t0 = Instant::now();
        let mut s = Stats::new(t0);
        s.on_frame(t0, 1, 1, 254, 20);
        s.on_frame(t0, 1, 1, 255, 20);
        s.on_frame(t0, 1, 1, 0, 20);
        s.on_frame(t0, 1, 2, 100, 20); // other component starts elsewhere
        s.on_frame(t0, 1, 1, 1, 20);
        assert_eq!(s.loss_pct(t0), Some(0.0));
    }

    #[test]
    fn old_buckets_leave_the_window() {
        let t0 = Instant::now();
        let mut s = Stats::new(t0);
        s.on_frame(t0, 1, 1, 0, 20);
        s.on_frame(t0, 1, 1, 50, 20); // 49 lost
        assert!(s.loss_pct(t0).unwrap() > 90.0);
        let later = t0 + Duration::from_secs(15);
        s.on_frame(later, 1, 1, 51, 20);
        assert_eq!(s.loss_pct(later), Some(0.0));
    }

    #[test]
    fn rtt_is_smoothed() {
        let mut s = Stats::default();
        s.on_rtt(Duration::from_millis(100));
        s.on_rtt(Duration::from_millis(200));
        assert!((s.rtt_ms.unwrap() - 130.0).abs() < 0.5);
    }
}
