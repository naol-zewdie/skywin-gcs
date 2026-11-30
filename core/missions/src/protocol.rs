//! MAVLink mission protocol (mission microservice) against PX4.
//!
//! Upload:   GCS MISSION_COUNT -> aircraft MISSION_REQUEST_INT(seq) -> GCS MISSION_ITEM_INT ... -> MISSION_ACK
//! Download: GCS MISSION_REQUEST_LIST -> MISSION_COUNT -> GCS MISSION_REQUEST_INT(seq) -> MISSION_ITEM_INT ... -> GCS MISSION_ACK
//! Every wait has a timeout and limited retries; failures are reported, never retried forever.

#![allow(deprecated)] // PX4 may still answer with MISSION_REQUEST.

use skywin_links::LinkManager;
use skywin_proto::api::{ItemKind, MissionItem};
use skywin_proto::mavlink::dialects::common::*;
use skywin_proto::MavMessage;
use std::time::Duration;
use tokio::sync::broadcast;

pub const STEP_TIMEOUT: Duration = Duration::from_millis(1500);
pub const RETRIES: u32 = 4;

/// Mission-protocol messages from one aircraft, published by the core's frame loop.
pub type MissionRx = broadcast::Receiver<(u8, MavMessage)>;

pub fn to_mavlink(target: u8, seq: u16, it: &MissionItem) -> MISSION_ITEM_INT_DATA {
    let pos = (it.lat * 1e7).round() as i32;
    let lon = (it.lon * 1e7).round() as i32;
    let (command, frame, p, x, y, z) = match it.kind {
        ItemKind::Takeoff => (MavCmd::MAV_CMD_NAV_TAKEOFF, MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT, [0.0, 0.0, 0.0, f32::NAN], pos, lon, it.alt_rel_m),
        ItemKind::Waypoint => (MavCmd::MAV_CMD_NAV_WAYPOINT, MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT, [0.0, 0.0, 0.0, f32::NAN], pos, lon, it.alt_rel_m),
        ItemKind::Land => (MavCmd::MAV_CMD_NAV_LAND, MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT, [0.0, 0.0, 0.0, f32::NAN], pos, lon, 0.0),
        ItemKind::ReturnToLaunch => (MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH, MavFrame::MAV_FRAME_MISSION, [0.0; 4], 0, 0, 0.0),
        ItemKind::ChangeSpeed => (MavCmd::MAV_CMD_DO_CHANGE_SPEED, MavFrame::MAV_FRAME_MISSION, [1.0, it.param, -1.0, 0.0], 0, 0, 0.0),
        ItemKind::CameraTriggerDistance => (MavCmd::MAV_CMD_DO_SET_CAM_TRIGG_DIST, MavFrame::MAV_FRAME_MISSION, [it.param, 0.0, 1.0, 0.0], 0, 0, 0.0),
    };
    MISSION_ITEM_INT_DATA {
        param1: p[0],
        param2: p[1],
        param3: p[2],
        param4: p[3],
        x,
        y,
        z,
        seq,
        command,
        target_system: target,
        target_component: 1,
        frame,
        current: u8::from(seq == 0),
        autocontinue: 1,
    }
}

pub fn from_mavlink(m: &MISSION_ITEM_INT_DATA) -> Option<MissionItem> {
    let (kind, param) = match m.command {
        MavCmd::MAV_CMD_NAV_TAKEOFF => (ItemKind::Takeoff, 0.0),
        MavCmd::MAV_CMD_NAV_WAYPOINT => (ItemKind::Waypoint, 0.0),
        MavCmd::MAV_CMD_NAV_LAND => (ItemKind::Land, 0.0),
        MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH => (ItemKind::ReturnToLaunch, 0.0),
        MavCmd::MAV_CMD_DO_CHANGE_SPEED => (ItemKind::ChangeSpeed, m.param2),
        MavCmd::MAV_CMD_DO_SET_CAM_TRIGG_DIST => (ItemKind::CameraTriggerDistance, m.param1),
        _ => return None,
    };
    let nav = matches!(kind, ItemKind::Takeoff | ItemKind::Waypoint | ItemKind::Land);
    Some(MissionItem {
        kind,
        lat: if nav { m.x as f64 / 1e7 } else { 0.0 },
        lon: if nav { m.y as f64 / 1e7 } else { 0.0 },
        alt_rel_m: if nav && kind != ItemKind::Land { m.z } else { 0.0 },
        param,
    })
}

/// Same mission, compared at the precision the protocol carries.
pub fn same(a: &MissionItem, b: &MissionItem) -> bool {
    a.kind == b.kind
        && (a.lat * 1e7).round() == (b.lat * 1e7).round()
        && (a.lon * 1e7).round() == (b.lon * 1e7).round()
        && (a.alt_rel_m - b.alt_rel_m).abs() < 0.05
        && (a.param - b.param).abs() < 0.01
}

async fn next(rx: &mut MissionRx, sys: u8) -> Option<MavMessage> {
    // A timeout and a closed channel both mean "nothing arrived".
    tokio::time::timeout(STEP_TIMEOUT, async {
        loop {
            match rx.recv().await {
                Ok((s, m)) if s == sys => return Some(m),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .await
    .unwrap_or_default()
}

fn send(links: &LinkManager, sys: u8, m: MavMessage) -> Result<(), String> {
    links.send_to(sys, &m).map(|_| ()).ok_or_else(|| "no link currently reaches the aircraft".to_string())
}

pub async fn upload(links: &LinkManager, mut rx: MissionRx, sys: u8, items: &[MissionItem]) -> Result<(), String> {
    let count = MavMessage::MISSION_COUNT(MISSION_COUNT_DATA { count: items.len() as u16, target_system: sys, target_component: 1 });
    send(links, sys, count.clone())?;
    let mut last: MavMessage = count;
    let mut misses = 0;
    let mut highest_sent: Option<u16> = None;
    loop {
        let requested = match next(&mut rx, sys).await {
            Some(MavMessage::MISSION_REQUEST_INT(r)) => Some(r.seq),
            Some(MavMessage::MISSION_REQUEST(r)) => Some(r.seq),
            Some(MavMessage::MISSION_ACK(a)) => {
                return if a.mavtype == MavMissionResult::MAV_MISSION_ACCEPTED && highest_sent == Some(items.len() as u16 - 1) {
                    Ok(())
                } else if a.mavtype == MavMissionResult::MAV_MISSION_ACCEPTED {
                    Err("the aircraft accepted before receiving every item".into())
                } else {
                    Err(format!("the aircraft refused the mission ({:?})", a.mavtype))
                };
            }
            Some(_) => continue,
            None => None,
        };
        match requested {
            Some(seq) if (seq as usize) < items.len() => {
                misses = 0;
                let m = MavMessage::MISSION_ITEM_INT(to_mavlink(sys, seq, &items[seq as usize]));
                send(links, sys, m.clone())?;
                last = m;
                highest_sent = Some(highest_sent.map_or(seq, |h| h.max(seq)));
            }
            Some(seq) => return Err(format!("the aircraft asked for item {seq} of {}", items.len())),
            None => {
                misses += 1;
                if misses > RETRIES {
                    return Err("no answer from the aircraft during upload".into());
                }
                send(links, sys, last.clone())?;
            }
        }
    }
}

pub async fn download(links: &LinkManager, mut rx: MissionRx, sys: u8) -> Result<Vec<MissionItem>, String> {
    let list = MavMessage::MISSION_REQUEST_LIST(MISSION_REQUEST_LIST_DATA { target_system: sys, target_component: 1 });
    let mut count = None;
    for _ in 0..=RETRIES {
        send(links, sys, list.clone())?;
        while let Some(m) = next(&mut rx, sys).await {
            if let MavMessage::MISSION_COUNT(c) = m {
                count = Some(c.count);
                break;
            }
        }
        if count.is_some() {
            break;
        }
    }
    let count = count.ok_or("no mission count from the aircraft")?;
    let mut out = Vec::with_capacity(count as usize);
    for seq in 0..count {
        let req = MavMessage::MISSION_REQUEST_INT(MISSION_REQUEST_INT_DATA { seq, target_system: sys, target_component: 1 });
        let mut got = None;
        'retry: for _ in 0..=RETRIES {
            send(links, sys, req.clone())?;
            while let Some(m) = next(&mut rx, sys).await {
                if let MavMessage::MISSION_ITEM_INT(i) = m
                    && i.seq == seq {
                        got = Some(i);
                        break 'retry;
                    }
            }
        }
        let i = got.ok_or_else(|| format!("item {seq} was not received"))?;
        out.push(from_mavlink(&i).ok_or_else(|| format!("item {seq} has a command this station does not plan ({:?})", i.command))?);
    }
    send(
        links,
        sys,
        MavMessage::MISSION_ACK(MISSION_ACK_DATA { target_system: sys, target_component: 1, mavtype: MavMissionResult::MAV_MISSION_ACCEPTED }),
    )?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_round_trips_through_mavlink() {
        let items = [
            MissionItem { kind: ItemKind::Takeoff, lat: 8.9806123, lon: 38.7578456, alt_rel_m: 60.0, param: 0.0 },
            MissionItem { kind: ItemKind::ChangeSpeed, lat: 0.0, lon: 0.0, alt_rel_m: 0.0, param: 10.0 },
            MissionItem { kind: ItemKind::CameraTriggerDistance, lat: 0.0, lon: 0.0, alt_rel_m: 0.0, param: 25.0 },
            MissionItem { kind: ItemKind::Waypoint, lat: 8.981, lon: 38.759, alt_rel_m: 60.0, param: 0.0 },
            MissionItem { kind: ItemKind::Land, lat: 8.98, lon: 38.75, alt_rel_m: 0.0, param: 0.0 },
            MissionItem { kind: ItemKind::ReturnToLaunch, lat: 0.0, lon: 0.0, alt_rel_m: 0.0, param: 0.0 },
        ];
        for (i, it) in items.iter().enumerate() {
            let m = to_mavlink(1, i as u16, it);
            let back = from_mavlink(&m).unwrap();
            assert!(same(it, &back), "{it:?} -> {back:?}");
        }
        assert_eq!(to_mavlink(1, 0, &items[0]).current, 1);
        assert_eq!(to_mavlink(1, 0, &items[0]).frame, MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT);
    }

    #[test]
    fn differences_are_detected() {
        let a = MissionItem { kind: ItemKind::Waypoint, lat: 8.981, lon: 38.759, alt_rel_m: 60.0, param: 0.0 };
        let mut b = a.clone();
        b.alt_rel_m = 61.0;
        assert!(!same(&a, &b));
        let mut c = a.clone();
        c.lat += 2e-7;
        assert!(!same(&a, &c));
    }
}
