//! UDP ingest: a stream sent as a payload would send it is recorded byte for byte, indexed,
//! and passed on to subscribers.

mod common;
use common::*;
use serde_json::Value;
use skywin_video::ingest::{Event, Ingest};
use skywin_video::tsmux::KlvForm;
use std::time::Duration;

fn fake_frames() -> Vec<Vec<u8>> {
    // Key frame (SPS + IDR) every 25 frames, others non-IDR slices.
    (0..50)
        .map(|i| {
            let mut f = vec![0, 0, 0, 1, 0x09, 0xf0];
            if i % 25 == 0 {
                f.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0, 0x1e, 0, 0, 0, 1, 0x65]);
            } else {
                f.extend_from_slice(&[0, 0, 0, 1, 0x41]);
            }
            f.extend((0..2000 + i * 37).map(|x| (x % 200) as u8 + 1));
            f
        })
        .collect()
}

#[tokio::test]
async fn stream_is_recorded_indexed_and_published() {
    let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    let ingest = Ingest::new(&addr.to_string());
    let mut rx = ingest.subscribe();
    tokio::spawn(ingest.clone().run(sock));

    let dir = temp_dir("ingest");
    ingest.start_recording(&dir.join("R1-video")).unwrap();
    let stream = mux(&fake_frames(), KlvForm::Sync);
    let tx = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for (n, chunk) in stream.chunks(7 * 188).enumerate() {
        tx.send_to(chunk, addr).await.unwrap();
        if n % 8 == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    // The last frame is handed out when the next PES starts, so 49 of 50 frames are out
    // until more data comes.
    let (mut frames, mut keys, mut klv) = (0, 0, 0);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while (frames < 49 || klv < 49) && tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Ok(Event::Video { key, .. })) => {
                frames += 1;
                keys += key as u32;
            }
            Ok(Ok(Event::Klv { klv: k, .. })) => {
                assert!(k.sensor_lat.is_some());
                klv += 1;
            }
            _ => {}
        }
    }
    assert!(frames >= 49 && klv >= 49, "frames {frames}, klv {klv}");
    assert_eq!(keys, 2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rec = ingest.stop_recording().unwrap();
    assert_eq!(std::fs::read(&rec.ts_path).unwrap(), stream, "recorded exactly as received");
    assert_eq!(rec.bytes, stream.len() as u64);

    let index = std::fs::read_to_string(&rec.index_path).unwrap();
    let lines: Vec<Value> = index.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let klv_lines: Vec<&Value> = lines.iter().filter(|l| l["t"] == "klv").collect();
    assert!(klv_lines.len() >= 49);
    assert_eq!(klv_lines[0]["pts"], 90_000);
    assert_eq!(klv_lines[0]["klv"]["timestamp_us"], 1_764_000_000_000_000u64);
    assert!(lines.iter().any(|l| l["t"] == "clock" && l["pts"].is_u64() && l["utc_ms"].is_u64()));

    let st = ingest.status.lock().unwrap().clone();
    assert_eq!(st.codec, Some(skywin_video::ts::VideoCodec::H264));
    assert!(st.klv_stream && st.recording.is_none());
    assert_eq!((st.cc_errors, st.klv_errors), (0, 0));
    assert!(st.latest_klv.is_some());
}
