//! The demuxer and muxer checked against ffmpeg, an independent implementation (ADR 0005).

mod common;
use common::*;
use serde_json::Value;
use skywin_video::klv;
use skywin_video::ts::{Demuxer, Unit, VideoCodec};
use skywin_video::tsmux::KlvForm;
use std::process::Command;

fn probe(ffprobe: &std::path::Path, file: &std::path::Path) -> Value {
    let o = Command::new(ffprobe)
        .args(["-v", "error", "-count_frames", "-count_packets", "-show_entries", "stream=codec_type,codec_name,nb_read_frames,nb_read_packets,width,height", "-of", "json"])
        .arg(file)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}

fn demux(bytes: &[u8]) -> (Vec<Unit>, Demuxer) {
    let mut d = Demuxer::new();
    let mut units = Vec::new();
    for c in bytes.chunks(1316) {
        units.extend(d.push(c));
    }
    units.extend(d.flush());
    (units, d)
}

/// Our muxer's output, with real H.264 and our KLV, is read by ffprobe: every frame decodes
/// and every KLV packet is seen, in both KLV forms.
#[test]
fn ffprobe_decodes_what_our_muxer_writes() {
    let Some((ffmpeg, ffprobe)) = ffmpeg() else { return };
    let dir = temp_dir("mux");
    let frames = h264_frames(&ffmpeg, &dir);
    assert_eq!(frames.len(), 50);
    for form in [KlvForm::Async, KlvForm::Sync] {
        let file = dir.join(format!("{form:?}.ts"));
        std::fs::write(&file, mux(&frames, form)).unwrap();
        let p = probe(&ffprobe, &file);
        let streams = p["streams"].as_array().unwrap();
        let video = streams.iter().find(|s| s["codec_type"] == "video").expect("video stream");
        assert_eq!(video["codec_name"], "h264");
        assert_eq!((video["width"].as_i64(), video["height"].as_i64()), (Some(320), Some(240)));
        assert_eq!(video["nb_read_frames"], "50", "{form:?}: every frame decodes");
        let data = streams.iter().find(|s| s["codec_type"] == "data").expect("KLV stream");
        assert_eq!(data["codec_name"], "klv", "{form:?}");
        assert_eq!(data["nb_read_packets"], "50", "{form:?}");
    }
}

/// ffmpeg's own MPEG-TS muxer (remuxing our stream with `-c copy`) is read by our demuxer:
/// frames, time stamps, and every KLV packet decoded with its values.
#[test]
fn our_demuxer_reads_what_ffmpeg_writes() {
    let Some((ffmpeg, _)) = ffmpeg() else { return };
    let dir = temp_dir("demux");
    let frames = h264_frames(&ffmpeg, &dir);
    let ours = dir.join("ours.ts");
    std::fs::write(&ours, mux(&frames, KlvForm::Async)).unwrap();
    let theirs = dir.join("ffmpeg.ts");
    let st = Command::new(&ffmpeg).args(["-v", "error", "-y", "-i"]).arg(&ours).args(["-map", "0", "-c", "copy", "-f", "mpegts"]).arg(&theirs).status().unwrap();
    assert!(st.success());
    let (units, d) = demux(&std::fs::read(&theirs).unwrap());
    assert_eq!(d.video_codec(), Some(VideoCodec::H264));
    assert!(d.has_klv(), "ffmpeg's KLV stream is recognised");
    assert_eq!(d.stats.cc_errors, 0);

    let video: Vec<(Option<u64>, &Vec<u8>)> = units.iter().filter_map(|u| if let Unit::Video { pts, data, .. } = u { Some((*pts, data)) } else { None }).collect();
    assert_eq!(video.len(), 50);
    // ffmpeg may add its own delimiters or parameter sets; the slices must be there unchanged.
    for ((_, got), want) in video.iter().zip(&frames) {
        let body = &want[6..]; // after our access unit delimiter
        assert!(got.windows(body.len()).any(|w| w == body), "frame payload changed");
    }
    let pts: Vec<u64> = video.iter().filter_map(|v| v.0).collect();
    assert_eq!(pts.len(), 50);
    assert!(pts.windows(2).all(|w| w[1] - w[0] == 3600), "25 fps time stamps");

    let klvs: Vec<klv::Klv> = units
        .iter()
        .filter_map(|u| if let Unit::Klv { data, .. } = u { Some(klv::decode(data).expect("KLV decodes").0) } else { None })
        .collect();
    assert_eq!(klvs.len(), 50);
    for (i, k) in klvs.iter().enumerate() {
        assert_eq!(k.timestamp_us, klv_for(i as u64).timestamp_us);
        assert!((k.sensor_lat.unwrap() - klv_for(i as u64).sensor_lat.unwrap()).abs() < 1e-7);
    }
}
