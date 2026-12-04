//! Permission matrix (section 2) and confirmation tiers (UI-03), both enforced here in the core.

use serde::Deserialize;
use skywin_proto::api::{AuthorityAction, FlightCommand, Role, SigningAction};
use std::collections::HashMap;
use std::path::Path;

/// What a request needs permission for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Fly,
    Dangerous,
    ClaimOrRelease,
    /// Plan missions, run procedures (pilot drafts, commander approves via sign-off steps).
    Plan,
    /// Camera and gimbal control, and payload authority.
    Payload,
    TakeOver,
    AckAlert,
    /// MAVLink signing keys: generate, rotate, load onto aircraft (SE-03).
    ManageKeys,
}

/// Permission matrix. Roles add up; admins and observers never fly.
pub fn allowed(roles: &[Role], action: Action) -> bool {
    roles.iter().any(|r| match action {
        Action::Fly | Action::Dangerous | Action::ClaimOrRelease | Action::Plan => matches!(r, Role::Pilot | Role::Commander),
        Action::TakeOver => *r == Role::Commander,
        Action::Payload => matches!(r, Role::Payload | Role::Commander),
        Action::AckAlert => matches!(r, Role::Pilot | Role::Payload | Role::Commander),
        Action::ManageKeys => *r == Role::Admin,
    })
}

pub fn action_for(cmd: &FlightCommand) -> Action {
    if cmd.is_dangerous() { Action::Dangerous } else { Action::Fly }
}

/// Tier table, loaded from config/tiers.yaml and reviewed by the operations team.
#[derive(Debug, Clone)]
pub struct Tiers {
    commands: HashMap<String, u8>,
    authority: HashMap<String, u8>,
    signing: HashMap<String, u8>,
    pub confirm_timeout_ms: u64,
    pub hold_ms: u64,
}

#[derive(Debug, Deserialize)]
struct TiersFile {
    commands: HashMap<String, u8>,
    authority: HashMap<String, u8>,
    #[serde(default)]
    signing: HashMap<String, u8>,
    #[serde(default = "default_timeout")]
    confirm_timeout_ms: u64,
    #[serde(default = "default_hold")]
    tier3_hold_ms: u64,
}

fn default_timeout() -> u64 { 20_000 }
fn default_hold() -> u64 { 2_000 }

pub const COMMAND_NAMES: &[&str] = &[
    "arm", "disarm", "takeoff", "land", "return_to_launch", "hold", "start_mission", "set_mode",
    "force_disarm", "flight_termination",
];
pub const AUTHORITY_NAMES: &[&str] = &["claim", "release", "take_over", "request", "offer", "accept", "decline", "claim_payload", "release_payload"];
pub const SIGNING_NAMES: &[&str] = &["load_key", "confirm_key_loaded"];
/// These can never be configured below tier 3. A wrong signing key locks every station
/// without it out of the aircraft, so key actions are dangerous too.
const ALWAYS_TIER3: &[&str] = &["force_disarm", "flight_termination", "take_over", "load_key", "confirm_key_loaded"];

pub fn authority_name(a: &AuthorityAction) -> &'static str {
    match a {
        AuthorityAction::Claim => "claim",
        AuthorityAction::Release => "release",
        AuthorityAction::TakeOver => "take_over",
        AuthorityAction::Request => "request",
        AuthorityAction::Offer { .. } => "offer",
        AuthorityAction::Accept => "accept",
        AuthorityAction::Decline => "decline",
        AuthorityAction::ClaimPayload => "claim_payload",
        AuthorityAction::ReleasePayload => "release_payload",
    }
}

impl Tiers {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let f: TiersFile = serde_yaml::from_str(text).map_err(|e| format!("tiers.yaml: {e}"))?;
        for (table, names) in [(&f.commands, COMMAND_NAMES), (&f.authority, AUTHORITY_NAMES), (&f.signing, SIGNING_NAMES)] {
            for n in names.iter() {
                match table.get(*n) {
                    None => return Err(format!("tiers.yaml: no tier for '{n}'")),
                    Some(t) if !(1..=3).contains(t) => return Err(format!("tiers.yaml: tier for '{n}' must be 1, 2 or 3")),
                    Some(t) if *t < 3 && ALWAYS_TIER3.contains(n) => {
                        return Err(format!("tiers.yaml: '{n}' is dangerous and must be tier 3"));
                    }
                    _ => {}
                }
            }
            if let Some(extra) = table.keys().find(|k| !names.contains(&k.as_str())) {
                return Err(format!("tiers.yaml: unknown entry '{extra}'"));
            }
        }
        Ok(Self {
            commands: f.commands,
            authority: f.authority,
            signing: f.signing,
            confirm_timeout_ms: f.confirm_timeout_ms,
            hold_ms: f.tier3_hold_ms,
        })
    }

    pub fn command(&self, cmd: &FlightCommand) -> u8 {
        *self.commands.get(cmd.name()).unwrap_or(&3)
    }

    pub fn authority(&self, a: &AuthorityAction) -> u8 {
        *self.authority.get(authority_name(a)).unwrap_or(&3)
    }

    pub fn signing(&self, a: &SigningAction) -> u8 {
        *self.signing.get(a.name()).unwrap_or(&3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub const DEFAULT: &str = include_str!("../../../config/tiers.yaml");

    #[test]
    fn shipped_tier_table_is_valid_and_matches_the_plan() {
        let t = Tiers::parse(DEFAULT).unwrap();
        assert_eq!(t.command(&FlightCommand::Arm), 2);
        assert_eq!(t.command(&FlightCommand::ReturnToLaunch), 2);
        assert_eq!(t.command(&FlightCommand::ForceDisarm), 3);
        assert_eq!(t.command(&FlightCommand::FlightTermination), 3);
        assert_eq!(t.authority(&AuthorityAction::Release), 1);
        assert_eq!(t.authority(&AuthorityAction::TakeOver), 3);
    }

    #[test]
    fn signing_actions_are_admin_only_and_tier_3() {
        let t = Tiers::parse(DEFAULT).unwrap();
        assert_eq!(t.signing(&SigningAction::LoadKey), 3);
        assert_eq!(t.signing(&SigningAction::ConfirmKeyLoaded), 3);
        let lowered = DEFAULT.replace("load_key: 3", "load_key: 2");
        assert!(Tiers::parse(&lowered).unwrap_err().contains("must be tier 3"));
        let missing = DEFAULT.replace("  confirm_key_loaded: 3
", "");
        assert!(Tiers::parse(&missing).unwrap_err().contains("no tier for 'confirm_key_loaded'"));
        for r in [Role::Pilot, Role::Payload, Role::Commander, Role::Observer] {
            assert!(!allowed(&[r], Action::ManageKeys), "{r:?}");
        }
        assert!(allowed(&[Role::Admin], Action::ManageKeys));
        assert!(!allowed(&[Role::Admin], Action::Fly), "admins still never fly");
    }

    #[test]
    fn dangerous_commands_cannot_be_lowered() {
        let lowered = DEFAULT.replace("flight_termination: 3", "flight_termination: 1");
        assert!(Tiers::parse(&lowered).unwrap_err().contains("must be tier 3"));
    }

    #[test]
    fn missing_or_unknown_entries_are_rejected() {
        assert!(Tiers::parse(&DEFAULT.replace("  land: 2\n", "")).unwrap_err().contains("'land'"));
        assert!(Tiers::parse(&DEFAULT.replace("  land: 2\n", "  land: 2\n  launch: 2\n")).unwrap_err().contains("unknown"));
    }

    #[test]
    fn permission_matrix() {
        use Role::*;
        assert!(allowed(&[Pilot], Action::Fly));
        assert!(allowed(&[Commander], Action::Dangerous));
        assert!(!allowed(&[Payload], Action::Fly));
        assert!(!allowed(&[Observer], Action::Fly));
        assert!(!allowed(&[Admin], Action::Fly));
        assert!(!allowed(&[Pilot], Action::TakeOver));
        assert!(allowed(&[Commander], Action::TakeOver));
        assert!(allowed(&[Payload], Action::AckAlert));
        assert!(!allowed(&[Observer], Action::AckAlert));
        assert!(allowed(&[Payload, Pilot], Action::Fly), "roles add up");
        assert!(allowed(&[Payload], Action::Payload) && allowed(&[Commander], Action::Payload));
        assert!(!allowed(&[Pilot], Action::Payload), "pilots do not fight the payload operator for the gimbal");
    }
}
