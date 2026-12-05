//! Mission service (MD-01): templates, generation, validation, upload with read-back.

pub mod generate;
pub mod progress;
pub mod protocol;
pub mod validate;

use serde::Deserialize;
use skywin_proto::api::{
    Home, MissionPlan, MissionRequest, MissionStatus, MissionType, ParamSpec, TemplateInfo, ValidationReport,
};
use std::collections::HashMap;
use std::path::Path;
pub use validate::Limits;

#[derive(Debug, Clone, Deserialize)]
pub struct TemplateDef {
    pub id: String,
    pub name: String,
    pub mission_type: MissionType,
    pub version: u32,
    pub description: String,
    pub draw: String,
    pub min_points: u32,
    pub params: Vec<ParamSpec>,
}

impl TemplateDef {
    pub fn info(&self) -> TemplateInfo {
        TemplateInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            mission_type: self.mission_type,
            version: self.version,
            description: self.description.clone(),
            draw: self.draw.clone(),
            min_points: self.min_points,
            params: self.params.clone(),
        }
    }
}

/// Load every `*.yaml` template in a folder.
pub fn load_templates(dir: &Path) -> Result<Vec<TemplateDef>, String> {
    let mut out = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read templates in {}: {e}", dir.display()))?;
    let mut paths: Vec<_> = entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "yaml")).collect();
    paths.sort();
    for p in paths {
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let t: TemplateDef = serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
        for spec in &t.params {
            if !(spec.min <= spec.default && spec.default <= spec.max) {
                return Err(format!("{}: default for {} is outside its limits", p.display(), spec.key));
            }
        }
        out.push(t);
    }
    Ok(out)
}

fn new_id() -> String {
    let mut b = [0u8; 3];
    getrandom::getrandom(&mut b).expect("OS random source");
    format!("M-{}-{}", skywin_proto::time::utc_ms() / 1000, hex::encode(b))
}

/// Planned missions and what each aircraft currently holds.
pub struct Missions {
    pub templates: Vec<TemplateDef>,
    pub limits: Limits,
    plans: HashMap<String, MissionPlan>,
    status: HashMap<u8, MissionStatus>,
    /// The installed offline maps, for coverage and terrain checks.
    ground: Box<dyn validate::Ground + Send + Sync>,
}

impl Missions {
    pub fn new(templates: Vec<TemplateDef>, limits: Limits) -> Self {
        Self { templates, limits, plans: HashMap::new(), status: HashMap::new(), ground: Box::new(validate::NoGround) }
    }

    /// Validate against the station's installed offline maps.
    pub fn with_ground(mut self, ground: Box<dyn validate::Ground + Send + Sync>) -> Self {
        self.ground = ground;
        self
    }

    /// Generate and validate. Parameters are clamped to the template's limits; missing ones
    /// take the template default.
    pub fn plan(
        &mut self,
        aircraft: u8,
        req: &MissionRequest,
        created_by: &str,
        home: Option<&Home>,
        battery_pct: Option<f32>,
    ) -> Result<(MissionPlan, ValidationReport), String> {
        let t = self.templates.iter().find(|t| t.id == req.template).ok_or_else(|| format!("unknown template {}", req.template))?;
        let home = home.ok_or("the aircraft has no home position yet; wait for GPS before planning")?;
        if (req.points.len() as u32) < t.min_points {
            return Err(format!("{} needs at least {} points on the map", t.name, t.min_points));
        }
        let params = t
            .params
            .iter()
            .map(|s| {
                let v = req.params.get(&s.key).copied().filter(|v| v.is_finite()).unwrap_or(s.default);
                (s.key.clone(), v.clamp(s.min, s.max))
            })
            .collect();
        let g = generate::generate(t.mission_type, &req.points, &params, home)?;
        let plan = MissionPlan {
            id: new_id(),
            aircraft,
            template: t.id.clone(),
            template_name: t.name.clone(),
            template_version: t.version,
            mission_type: t.mission_type,
            points: req.points.clone(),
            params,
            items: g.items,
            length_m: g.length_m as f32,
            duration_s: g.duration_s as f32,
            created_utc_ms: skywin_proto::time::utc_ms(),
            created_by: created_by.into(),
        };
        let report = validate::validate(&plan, Some(home), battery_pct, &self.limits, &*self.ground);
        self.plans.insert(plan.id.clone(), plan.clone());
        self.status.insert(
            aircraft,
            MissionStatus {
                plan_id: plan.id.clone(),
                name: format!("{} ({:.1} km)", t.name, plan.length_m / 1000.0),
                items: plan.items.clone(),
                validation_ok: report.ok,
                uploaded: false,
                verified: false,
                uploaded_utc_ms: None,
                current_seq: None,
                detail: Some("planned, not uploaded".into()),
                progress: None,
                swath_m: plan.params.get("line_spacing_m").map(|v| *v as f32),
            },
        );
        Ok((plan, report))
    }

    pub fn get(&self, id: &str) -> Option<&MissionPlan> {
        self.plans.get(id)
    }

    pub fn status(&self, aircraft: u8) -> Option<&MissionStatus> {
        self.status.get(&aircraft)
    }

    pub fn set_result(&mut self, aircraft: u8, plan_id: &str, uploaded: bool, verified: bool, detail: String) {
        if let Some(s) = self.status.get_mut(&aircraft).filter(|s| s.plan_id == plan_id) {
            s.uploaded = uploaded;
            s.verified = verified;
            s.detail = Some(detail);
            if uploaded {
                s.uploaded_utc_ms = Some(skywin_proto::time::utc_ms());
            }
        }
    }

    /// Mission status with live progress, for the snapshot.
    pub fn status_with_progress(&self, a: &skywin_proto::api::AircraftState) -> Option<MissionStatus> {
        let mut st = self.status.get(&a.system_id)?.clone();
        let plan = self.plans.get(&st.plan_id)?;
        // Progress only for the verified mission, while it is being flown.
        let flying_it = a.mode == Some(skywin_proto::api::FlightMode::Mission) || (st.current_seq.is_some_and(|s| s > 0) && a.armed == Some(true));
        if st.verified && flying_it {
            st.progress = progress::progress(&progress::Inputs {
                items: &st.items,
                survey: plan.mission_type == MissionType::Survey,
                current_seq: st.current_seq,
                position: a.lat.zip(a.lon).map(|(la, lo)| [la, lo]),
                home: a.home.as_ref().map(|h| [h.lat, h.lon]),
                battery_pct: a.battery_pct.filter(|_| !a.battery.stale),
                battery_rate_pct_min: a.battery_rate_pct_min,
                photos: a.camera_triggers,
            });
        }
        Some(st)
    }

    pub fn set_current(&mut self, aircraft: u8, seq: u16) {
        if let Some(s) = self.status.get_mut(&aircraft) {
            s.current_seq = Some(seq);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_templates_load() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/templates");
        let t = load_templates(&dir).unwrap();
        let ids: Vec<&str> = t.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["corridor", "patrol", "survey"]);
    }

    #[test]
    fn plan_clamps_params_and_validates() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/templates");
        let mut m = Missions::new(load_templates(&dir).unwrap(), Limits::default());
        let home = Home { lat: 8.98, lon: 38.75, alt_amsl_m: 2355.0 };
        let req = MissionRequest {
            template: "corridor".into(),
            points: vec![[8.981, 38.751], [8.983, 38.752]],
            params: [("altitude_m".to_string(), 999.0)].into_iter().collect(),
        };
        let (plan, report) = m.plan(1, &req, "pilot", Some(&home), Some(90.0)).unwrap();
        assert_eq!(plan.params["altitude_m"], 120.0, "clamped to the template max");
        assert!(report.ok, "{report:?}");
        let terrain = report.checks.iter().find(|c| c.name == "Terrain clearance").unwrap();
        assert_eq!(terrain.status, skywin_proto::api::CheckStatus::Unknown);
        assert!(!m.status(1).unwrap().uploaded);

        // Low battery fails the margin check.
        let (_, low) = m.plan(1, &req, "pilot", Some(&home), Some(26.0)).unwrap();
        assert!(!low.ok);
        // No home: refuse to plan.
        assert!(m.plan(1, &req, "pilot", None, Some(90.0)).is_err());
    }
}
