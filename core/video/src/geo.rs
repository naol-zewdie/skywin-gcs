//! Camera geometry (plan section 9): rays from the camera through image points, their
//! intersection with the terrain, the footprint, and click-to-geolocate with an accuracy
//! estimate (VI-02, VI-03).
//!
//! Positions go through Earth-centred coordinates (WGS84 ECEF), so long slant ranges include
//! the Earth's curvature. Camera and terrain heights must use the same datum; Skywin uses
//! metres above mean sea level for both.

use serde::Serialize;

/// Rotation matrix, row-major.
pub type Mat3 = [[f64; 3]; 3];
pub type Vec3 = [f64; 3];

const A: f64 = 6_378_137.0;
const F: f64 = 1.0 / 298.257_223_563;
const E2: f64 = F * (2.0 - F);

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Lla {
    pub lat: f64,
    pub lon: f64,
    pub alt_m: f64,
}

pub fn to_ecef(p: Lla) -> Vec3 {
    let (sl, cl) = p.lat.to_radians().sin_cos();
    let (so, co) = p.lon.to_radians().sin_cos();
    let n = A / (1.0 - E2 * sl * sl).sqrt();
    [(n + p.alt_m) * cl * co, (n + p.alt_m) * cl * so, (n * (1.0 - E2) + p.alt_m) * sl]
}

pub fn from_ecef(v: Vec3) -> Lla {
    let [x, y, z] = v;
    let lon = y.atan2(x);
    let p = (x * x + y * y).sqrt();
    let mut lat = z.atan2(p * (1.0 - E2));
    let mut alt = 0.0;
    for _ in 0..6 {
        let s = lat.sin();
        let n = A / (1.0 - E2 * s * s).sqrt();
        alt = p / lat.cos() - n;
        lat = z.atan2(p * (1.0 - E2 * n / (n + alt)));
    }
    Lla { lat: lat.to_degrees(), lon: lon.to_degrees(), alt_m: alt }
}

/// Columns: north, east and down at `p`, in ECEF.
fn ned_axes(p: Lla) -> [Vec3; 3] {
    let (sl, cl) = p.lat.to_radians().sin_cos();
    let (so, co) = p.lon.to_radians().sin_cos();
    [[-sl * co, -sl * so, cl], [-so, co, 0.0], [-cl * co, -cl * so, -sl]]
}

/// Rotation for yaw, pitch, roll in degrees (Z-Y-X): maps a vector in the rotated frame
/// (x forward, y right, z down) into the parent frame. Used for body to NED, and for camera to
/// body.
pub fn rotation(yaw_deg: f64, pitch_deg: f64, roll_deg: f64) -> Mat3 {
    let (sy, cy) = yaw_deg.to_radians().sin_cos();
    let (sp, cp) = pitch_deg.to_radians().sin_cos();
    let (sr, cr) = roll_deg.to_radians().sin_cos();
    [
        [cy * cp, cy * sp * sr - sy * cr, cy * sp * cr + sy * sr],
        [sy * cp, sy * sp * sr + cy * cr, sy * sp * cr - cy * sr],
        [-sp, cp * sr, cp * cr],
    ]
}

/// Yaw, pitch and roll in degrees of a rotation built as [`rotation`] builds it.
pub fn euler(m: &Mat3) -> (f64, f64, f64) {
    let pitch = (-m[2][0]).clamp(-1.0, 1.0).asin();
    let yaw = m[1][0].atan2(m[0][0]);
    let roll = m[2][1].atan2(m[2][2]);
    (yaw.to_degrees(), pitch.to_degrees(), roll.to_degrees())
}

/// The transpose, which is the inverse of a rotation.
pub fn transpose(m: &Mat3) -> Mat3 {
    [0, 1, 2].map(|i| [0, 1, 2].map(|j| m[j][i]))
}

pub fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, c) in row.iter_mut().enumerate() {
            *c = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    m
}

fn apply(m: &Mat3, v: Vec3) -> Vec3 {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

fn norm(v: Vec3) -> Vec3 {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|c| c / l)
}

// ---- terrain --------------------------------------------------------------------------------

/// Ground height in metres above mean sea level. `None` where the model has no data.
pub trait Terrain {
    fn elevation_m(&self, lat: f64, lon: f64) -> Option<f64>;
    /// One standard deviation of the model's height error, metres.
    fn sigma_m(&self) -> f64;
}

/// Level ground at one height: for tests, and as an explicit operator choice where no
/// elevation model is installed.
pub struct Flat {
    pub elevation_m: f64,
    pub sigma_m: f64,
}

impl Terrain for Flat {
    fn elevation_m(&self, _: f64, _: f64) -> Option<f64> {
        Some(self.elevation_m)
    }
    fn sigma_m(&self) -> f64 {
        self.sigma_m
    }
}

/// A regular latitude/longitude grid of heights (for example an SRTM or Copernicus tile),
/// interpolated bilinearly. Row 0 is the northern edge. NaN marks a void.
pub struct Grid {
    pub north: f64,
    pub west: f64,
    /// Degrees between samples.
    pub step_deg: f64,
    pub rows: usize,
    pub cols: usize,
    pub heights: Vec<f32>,
    pub sigma_m: f64,
}

impl Terrain for Grid {
    fn elevation_m(&self, lat: f64, lon: f64) -> Option<f64> {
        let r = (self.north - lat) / self.step_deg;
        let c = (lon - self.west) / self.step_deg;
        if !(0.0..=(self.rows - 1) as f64).contains(&r) || !(0.0..=(self.cols - 1) as f64).contains(&c) {
            return None;
        }
        let (r0, c0) = ((r.floor() as usize).min(self.rows - 2), (c.floor() as usize).min(self.cols - 2));
        let (fr, fc) = (r - r0 as f64, c - c0 as f64);
        let h = |r: usize, c: usize| self.heights[r * self.cols + c] as f64;
        let v = h(r0, c0) * (1.0 - fr) * (1.0 - fc) + h(r0, c0 + 1) * (1.0 - fr) * fc + h(r0 + 1, c0) * fr * (1.0 - fc) + h(r0 + 1, c0 + 1) * fr * fc;
        v.is_finite().then_some(v)
    }
    fn sigma_m(&self) -> f64 {
        self.sigma_m
    }
}

// ---- rays -----------------------------------------------------------------------------------

/// Where the camera is and where it points, with how far each input can be trusted.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Camera {
    pub pos: Lla,
    /// Camera frame (x along the boresight, y to the image right, z to the image bottom)
    /// to NED at the camera.
    pub to_ned: Mat3,
    pub hfov_deg: f64,
    pub vfov_deg: f64,
    pub sigma: Uncertainty,
}

/// One standard deviation of each input's error.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Uncertainty {
    /// Pointing error of the boresight, each axis, degrees.
    pub angle_deg: f64,
    /// Camera position, horizontal, metres.
    pub horizontal_m: f64,
    /// Camera height, metres.
    pub vertical_m: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error, Serialize)]
pub enum GeoError {
    #[error("the ray points too close to the horizon to give a useful point")]
    NearHorizon,
    #[error("the ray does not reach the ground within range")]
    NoIntersection,
    #[error("no terrain data along the ray")]
    TerrainUnknown,
    #[error("the point would be too uncertain to use")]
    TooUncertain,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GroundPoint {
    pub lat: f64,
    pub lon: f64,
    pub alt_m: f64,
    pub slant_range_m: f64,
    /// Radius around the point that holds the true position with 95% probability, metres.
    pub accuracy_m: f64,
}

/// Rays steeper than this below the horizon are refused: small angle errors there become
/// very large ground errors.
pub const MIN_DEPRESSION_DEG: f64 = 2.0;
/// Rays are followed this far.
pub const MAX_RANGE_M: f64 = 30_000.0;
/// Points less certain than this are refused rather than shown.
pub const MAX_ACCURACY_M: f64 = 2_000.0;

impl Camera {
    /// Direction (NED, unit) through an image point given as fractions of the frame:
    /// `u` from the left edge, `v` from the top edge, both 0..1.
    pub fn ray_ned(&self, u: f64, v: f64) -> Vec3 {
        let x = (2.0 * u - 1.0) * (self.hfov_deg.to_radians() / 2.0).tan();
        let y = (2.0 * v - 1.0) * (self.vfov_deg.to_radians() / 2.0).tan();
        norm(apply(&self.to_ned, [1.0, x, y]))
    }

    /// The ground point under an image point, without an accuracy estimate.
    pub fn intersect(&self, u: f64, v: f64, terrain: &dyn Terrain) -> Result<GroundPoint, GeoError> {
        cast(self.pos, self.ray_ned(u, v), terrain)
    }

    /// Click-to-geolocate (VI-03): the ground point under an image point and the radius that
    /// holds the true position with 95% probability.
    ///
    /// The estimate perturbs each input by one standard deviation (pointing in two axes,
    /// camera height combined with the terrain's height error) and measures how far the ground
    /// point moves. The horizontal covariance of those moves, plus the camera's horizontal
    /// error, gives the radius from its larger axis (chi-square, two degrees of freedom).
    pub fn geolocate(&self, u: f64, v: f64, terrain: &dyn Terrain) -> Result<GroundPoint, GeoError> {
        let d = self.ray_ned(u, v);
        let mut p = cast(self.pos, d, terrain)?;
        let s = self.sigma;
        let mut moves = Vec::with_capacity(3);
        // Pointing: tilt the ray about two axes perpendicular to it.
        let side = norm(cross(d, if d[2].abs() > 0.99 { [1.0, 0.0, 0.0] } else { [0.0, 0.0, 1.0] }));
        let up = cross(side, d);
        let t = s.angle_deg.to_radians().tan();
        for axis in [side, up] {
            let q = cast(self.pos, norm([0, 1, 2].map(|i| d[i] + t * axis[i])), terrain)?;
            moves.push(offset_m(&p, &q));
        }
        // Roll about the boresight, of the same size: it leaves the frame centre in place but
        // swings points towards the image edges around it.
        if u != 0.5 || v != 0.5 {
            let rolled = Camera { to_ned: mul(&self.to_ned, &rotation(0.0, 0.0, s.angle_deg)), ..self.clone() };
            let q = cast(self.pos, rolled.ray_ned(u, v), terrain)?;
            moves.push(offset_m(&p, &q));
        }
        // Height: camera height error and terrain height error act the same way.
        let dz = (s.vertical_m.powi(2) + terrain.sigma_m().powi(2)).sqrt();
        let raised = Lla { alt_m: self.pos.alt_m + dz, ..self.pos };
        let q = cast(raised, d, terrain)?;
        moves.push(offset_m(&p, &q));

        let h2 = s.horizontal_m.powi(2);
        let (mut cnn, mut cee, mut cne) = (h2, h2, 0.0);
        for [n, e] in moves {
            cnn += n * n;
            cee += e * e;
            cne += n * e;
        }
        let tr = cnn + cee;
        let det = cnn * cee - cne * cne;
        let lmax = tr / 2.0 + ((tr * tr / 4.0 - det).max(0.0)).sqrt();
        p.accuracy_m = (5.991 * lmax).sqrt();
        if p.accuracy_m > MAX_ACCURACY_M {
            return Err(GeoError::TooUncertain);
        }
        Ok(p)
    }

    /// The camera footprint (VI-02): the ground under the four image corners, top-left,
    /// top-right, bottom-right, bottom-left, and the frame centre with its accuracy. A corner
    /// whose ray misses the ground (above or near the horizon) is `None`.
    pub fn footprint(&self, terrain: &dyn Terrain) -> Footprint {
        let corner = |u, v| self.intersect(u, v, terrain).ok().map(|p| (p.lat, p.lon));
        Footprint {
            corners: [corner(0.0, 0.0), corner(1.0, 0.0), corner(1.0, 1.0), corner(0.0, 1.0)],
            center: self.geolocate(0.5, 0.5, terrain).ok(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Footprint {
    pub corners: [Option<(f64, f64)>; 4],
    pub center: Option<GroundPoint>,
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// North and east metres from `a` to `b` (short distances).
fn offset_m(a: &GroundPoint, b: &GroundPoint) -> [f64; 2] {
    let s = a.lat.to_radians().sin();
    let w = (1.0 - E2 * s * s).sqrt();
    let m = A * (1.0 - E2) / (w * w * w);
    let n = A / w;
    [(b.lat - a.lat).to_radians() * m, (b.lon - a.lon).to_radians() * n * a.lat.to_radians().cos()]
}

/// Follow a ray (NED at `from`) until it meets the terrain.
fn cast(from: Lla, d_ned: Vec3, terrain: &dyn Terrain) -> Result<GroundPoint, GeoError> {
    // Depression below the local horizontal; down is positive.
    if d_ned[2].asin().to_degrees() < MIN_DEPRESSION_DEG {
        return Err(GeoError::NearHorizon);
    }
    let o = to_ecef(from);
    let ax = ned_axes(from);
    let d: Vec3 = [0, 1, 2].map(|i| ax[0][i] * d_ned[0] + ax[1][i] * d_ned[1] + ax[2][i] * d_ned[2]);
    let at = |t: f64| from_ecef([o[0] + t * d[0], o[1] + t * d[1], o[2] + t * d[2]]);
    let above = |p: &Lla| terrain.elevation_m(p.lat, p.lon).map(|h| p.alt_m - h);
    let mut last_t = 0.0;
    let mut seen_terrain = false;
    let mut t = 0.0;
    while t < MAX_RANGE_M {
        // Big steps high above the ground, small ones near it (never under 2 m).
        let p = at(t);
        match above(&p) {
            Some(h) if h <= 0.0 => {
                if t == 0.0 {
                    // The camera itself is at or below the ground: no meaningful point.
                    return Err(GeoError::NoIntersection);
                }
                let (mut lo, mut hi) = (last_t, t);
                for _ in 0..40 {
                    let mid = (lo + hi) / 2.0;
                    match above(&at(mid)) {
                        Some(h) if h > 0.0 => lo = mid,
                        _ => hi = mid,
                    }
                }
                let g = at(hi);
                return Ok(GroundPoint { lat: g.lat, lon: g.lon, alt_m: g.alt_m, slant_range_m: hi, accuracy_m: 0.0 });
            }
            Some(h) => {
                seen_terrain = true;
                last_t = t;
                t += (h * 0.5).clamp(2.0, 50.0);
            }
            None => {
                last_t = t;
                t += 25.0;
            }
        }
    }
    Err(if seen_terrain { GeoError::NoIntersection } else { GeoError::TerrainUnknown })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KLV_SIGMA: Uncertainty = Uncertainty { angle_deg: 0.5, horizontal_m: 3.0, vertical_m: 5.0 };

    fn cam(alt: f64, yaw: f64, pitch: f64, roll: f64) -> Camera {
        Camera { pos: Lla { lat: 8.98, lon: 38.75, alt_m: alt }, to_ned: rotation(yaw, pitch, roll), hfov_deg: 40.0, vfov_deg: 30.0, sigma: KLV_SIGMA }
    }

    fn ground() -> Flat {
        Flat { elevation_m: 2000.0, sigma_m: 0.0 }
    }

    fn dist_m(a: (f64, f64), b: (f64, f64)) -> f64 {
        let p = GroundPoint { lat: a.0, lon: a.1, alt_m: 0.0, slant_range_m: 0.0, accuracy_m: 0.0 };
        let q = GroundPoint { lat: b.0, lon: b.1, ..p };
        let [n, e] = offset_m(&p, &q);
        (n * n + e * e).sqrt()
    }

    #[test]
    fn euler_angles_come_back() {
        for (y, p, r) in [(30.0, -45.0, 5.0), (-170.0, 10.0, -20.0), (90.0, -89.0, 0.0)] {
            let (y2, p2, r2) = euler(&rotation(y, p, r));
            assert!((y - y2).abs() < 1e-9 && (p - p2).abs() < 1e-9 && (r - r2).abs() < 1e-9, "{y} {p} {r} -> {y2} {p2} {r2}");
        }
        let m = rotation(10.0, 20.0, 30.0);
        let i = mul(&m, &transpose(&m));
        assert!((0..3).all(|a| (0..3).all(|b| (i[a][b] - if a == b { 1.0 } else { 0.0 }).abs() < 1e-12)));
    }

    #[test]
    fn ecef_round_trip() {
        for p in [Lla { lat: 8.98, lon: 38.75, alt_m: 2400.0 }, Lla { lat: -60.0, lon: -170.0, alt_m: -50.0 }, Lla { lat: 89.0, lon: 0.0, alt_m: 9000.0 }] {
            let q = from_ecef(to_ecef(p));
            assert!((q.lat - p.lat).abs() < 1e-9 && (q.lon - p.lon).abs() < 1e-9 && (q.alt_m - p.alt_m).abs() < 1e-4, "{p:?} {q:?}");
        }
    }

    #[test]
    fn straight_down_lands_under_the_camera() {
        let c = cam(2500.0, 0.0, -90.0, 0.0);
        let p = c.geolocate(0.5, 0.5, &ground()).unwrap();
        assert!(dist_m((p.lat, p.lon), (8.98, 38.75)) < 0.01, "{p:?}");
        assert!((p.slant_range_m - 500.0).abs() < 0.01);
        assert!((p.alt_m - 2000.0).abs() < 0.01);
        // 500 m below: 0.5° is 4.4 m, plus 3 m horizontal and no height effect straight down.
        assert!((5.0..20.0).contains(&p.accuracy_m), "{}", p.accuracy_m);
    }

    #[test]
    fn oblique_ray_lands_where_trigonometry_says() {
        // 45° down, looking east, 500 m above flat ground: 500 m east.
        let c = cam(2500.0, 90.0, -45.0, 0.0);
        let p = c.geolocate(0.5, 0.5, &ground()).unwrap();
        let [n, e] = offset_m(&GroundPoint { lat: 8.98, lon: 38.75, alt_m: 0.0, slant_range_m: 0.0, accuracy_m: 0.0 }, &p);
        assert!(n.abs() < 0.5 && (e - 500.0).abs() < 0.5, "n {n} e {e}");
        assert!((p.slant_range_m - 500.0 * 2f64.sqrt()).abs() < 0.5);
    }

    #[test]
    fn image_right_and_bottom_go_the_right_way() {
        // Looking north, 45° down: the image's right edge is east, its bottom is nearer.
        let c = cam(2500.0, 0.0, -45.0, 0.0);
        let g = ground();
        let center = c.intersect(0.5, 0.5, &g).unwrap();
        let right = c.intersect(1.0, 0.5, &g).unwrap();
        let bottom = c.intersect(0.5, 1.0, &g).unwrap();
        assert!(right.lon > center.lon + 1e-4);
        assert!(bottom.lat < center.lat && bottom.slant_range_m < center.slant_range_m);
    }

    #[test]
    fn footprint_is_a_trapezoid_and_drops_corners_above_the_horizon() {
        let g = ground();
        let f = cam(2500.0, 0.0, -60.0, 0.0).footprint(&g);
        let [tl, tr, br, bl] = f.corners.map(Option::unwrap);
        // The far (top) edge is wider than the near (bottom) edge.
        assert!(dist_m(tl, tr) > dist_m(bl, br));
        assert!(f.center.is_some());
        // Looking 10° down with a 30° vertical field: the top edge is 5° above the horizon.
        let f = cam(2500.0, 0.0, -10.0, 0.0).footprint(&g);
        assert!(f.corners[0].is_none() && f.corners[1].is_none());
        assert!(f.corners[2].is_some() && f.corners[3].is_some());
    }

    #[test]
    fn near_horizon_and_sky_are_refused() {
        let g = ground();
        assert_eq!(cam(2500.0, 0.0, -1.0, 0.0).geolocate(0.5, 0.5, &g), Err(GeoError::NearHorizon));
        assert_eq!(cam(2500.0, 0.0, 20.0, 0.0).geolocate(0.5, 0.5, &g), Err(GeoError::NearHorizon));
        // Shallow but allowed: the accuracy grows with range.
        let shallow = cam(2500.0, 0.0, -5.0, 0.0).geolocate(0.5, 0.5, &g).unwrap();
        let steep = cam(2500.0, 0.0, -60.0, 0.0).geolocate(0.5, 0.5, &g).unwrap();
        assert!(shallow.accuracy_m > 10.0 * steep.accuracy_m, "{} vs {}", shallow.accuracy_m, steep.accuracy_m);
    }

    #[test]
    fn unknown_terrain_gives_no_point() {
        let none = Grid { north: 0.0, west: 0.0, step_deg: 0.01, rows: 2, cols: 2, heights: vec![0.0; 4], sigma_m: 5.0 };
        assert_eq!(cam(2500.0, 0.0, -60.0, 0.0).geolocate(0.5, 0.5, &none), Err(GeoError::TerrainUnknown));
    }

    #[test]
    fn grid_terrain_interpolates_and_a_hill_shortens_the_ray() {
        // 3x3 grid 0.01° apart around the camera, a 300 m hill in the middle.
        let mut h = vec![2000.0f32; 9];
        h[4] = 2300.0;
        let grid = Grid { north: 8.99, west: 38.74, step_deg: 0.01, rows: 3, cols: 3, heights: h, sigma_m: 5.0 };
        assert!((grid.elevation_m(8.98, 38.75).unwrap() - 2300.0).abs() < 1e-6);
        assert!((grid.elevation_m(8.985, 38.75).unwrap() - 2150.0).abs() < 1e-6);
        assert_eq!(grid.elevation_m(9.5, 38.75), None);
        let c = cam(2500.0, 0.0, -90.0, 0.0);
        let p = c.geolocate(0.5, 0.5, &grid).unwrap();
        assert!((p.slant_range_m - 200.0).abs() < 0.01, "{}", p.slant_range_m);
    }

    /// Plan acceptance for VI-03: the true point lies within the shown accuracy in at least
    /// 95% of tests. The measured pose carries random errors of the stated size; the true
    /// point comes from the true pose.
    #[test]
    fn true_point_is_inside_the_shown_accuracy_95_percent_of_the_time() {
        coverage(KLV_SIGMA, "KLV");
        coverage(crate::pose::TELEMETRY_SIGMA, "telemetry");
    }

    /// Pointing errors include roll about the boresight (the accuracy estimate covers it).
    fn coverage(s: Uncertainty, name: &str) {
        let mut rng = Rng(0x5eed_1234_abcd_0001);
        let g = Flat { elevation_m: 2000.0, sigma_m: 3.0 };
        let (mut inside, mut total) = (0, 0);
        for _ in 0..2000 {
            let alt = 2150.0 + 800.0 * rng.uniform();
            let (yaw, pitch, roll) = (360.0 * rng.uniform(), -20.0 - 65.0 * rng.uniform(), 10.0 * rng.normal());
            let (u, v) = (rng.uniform(), rng.uniform());
            let truth = Camera { pos: Lla { lat: 8.98, lon: 38.75, alt_m: alt }, to_ned: rotation(yaw, pitch, roll), hfov_deg: 40.0, vfov_deg: 30.0, sigma: s };
            // Measured: every input off by a random error of its stated size.
            let m_per_deg = 111_000.0;
            let measured = Camera {
                pos: Lla {
                    lat: 8.98 + s.horizontal_m * rng.normal() / m_per_deg,
                    lon: 38.75 + s.horizontal_m * rng.normal() / m_per_deg,
                    alt_m: alt + s.vertical_m * rng.normal(),
                },
                to_ned: mul(
                    &rotation(yaw, pitch, roll),
                    &rotation(s.angle_deg * rng.normal(), s.angle_deg * rng.normal(), s.angle_deg * rng.normal()),
                ),
                ..truth.clone()
            };
            // The real ground differs from the model by the model's own error.
            let g_true = Flat { elevation_m: 2000.0 + 3.0 * rng.normal(), sigma_m: 0.0 };
            let Ok(t) = truth.intersect(u, v, &g_true) else { continue };
            let Ok(m) = measured.geolocate(u, v, &g) else { continue };
            total += 1;
            if dist_m((m.lat, m.lon), (t.lat, t.lon)) <= m.accuracy_m {
                inside += 1;
            }
        }
        let share = inside as f64 / total as f64;
        eprintln!("{name}: true point inside the shown accuracy in {:.1}% of {total} trials", 100.0 * share);
        assert!(total > 1500, "{name}: only {total} usable trials");
        assert!(share >= 0.95, "{name}: true point inside the shown accuracy in {:.1}% of {total} trials", 100.0 * share);
    }

    /// xorshift64* with Box-Muller: deterministic, no dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn uniform(&mut self) -> f64 {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64
        }
        fn normal(&mut self) -> f64 {
            let (a, b) = (self.uniform().max(1e-12), self.uniform());
            (-2.0 * a.ln()).sqrt() * (2.0 * std::f64::consts::PI * b).cos()
        }
    }
}
