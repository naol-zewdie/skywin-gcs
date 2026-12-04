//! A minimal WebRTC viewer (str0m) for the video tests.

use std::time::{Duration, Instant};
use str0m::change::SdpAnswer;
use str0m::media::{Direction, MediaKind};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};

pub struct Viewer {
    pub rtc: Rtc,
    sock: tokio::net::UdpSocket,
    pub frames: Vec<Vec<u8>>,
    pub connected: bool,
    /// Drop every third packet that arrives, as a lossy link would.
    pub lossy: bool,
    received: u64,
}

impl Viewer {
    pub async fn offer() -> (Self, String, str0m::change::SdpPendingOffer) {
        str0m::crypto::from_feature_flags().install_process_default();
        let mut rtc = Rtc::builder().clear_codecs().enable_h264(true).build(Instant::now());
        let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        rtc.add_local_candidate(Candidate::host(sock.local_addr().unwrap(), "udp").unwrap());
        let mut api = rtc.sdp_api();
        api.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending) = api.apply().unwrap();
        (Self { rtc, sock, frames: vec![], connected: false, lossy: false, received: 0 }, offer.to_sdp_string(), pending)
    }

    pub fn accept(&mut self, pending: str0m::change::SdpPendingOffer, answer: &str) {
        self.rtc.sdp_api().accept_answer(pending, SdpAnswer::from_sdp_string(answer).unwrap()).unwrap();
    }

    /// Run until `n` frames are in or the time is up.
    pub async fn collect(&mut self, n: usize, within: Duration) {
        let end = Instant::now() + within;
        let mut buf = vec![0u8; 2000];
        while self.frames.len() < n && Instant::now() < end {
            let timeout = loop {
                match self.rtc.poll_output().unwrap() {
                    Output::Timeout(t) => break t,
                    Output::Transmit(t) => {
                        let _ = self.sock.send_to(&t.contents, t.destination).await;
                    }
                    Output::Event(Event::Connected) => self.connected = true,
                    Output::Event(Event::MediaData(d)) => self.frames.push(d.data.to_vec()),
                    Output::Event(_) => {}
                }
            };
            let wait = timeout.saturating_duration_since(Instant::now()).min(Duration::from_millis(100));
            match tokio::time::timeout(wait, self.sock.recv_from(&mut buf)).await {
                Ok(Ok((len, from))) => {
                    self.received += 1;
                    if self.lossy && self.received.is_multiple_of(3) {
                        continue;
                    }
                    let input = Input::Receive(
                        Instant::now(),
                        Receive { proto: Protocol::Udp, source: from, destination: self.sock.local_addr().unwrap(), contents: buf[..len].try_into().unwrap() },
                    );
                    self.rtc.handle_input(input).unwrap();
                }
                _ => self.rtc.handle_input(Input::Timeout(Instant::now())).unwrap(),
            }
        }
    }
}
