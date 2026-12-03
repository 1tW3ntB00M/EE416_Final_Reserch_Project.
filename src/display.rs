//! Versioned display state: the shown record (DAT-003, FUN-F6-001, IF-004).
//!
//! Produced once by the server from the classified event + registry geometry,
//! persisted and published verbatim. The browser renders it without re-deriving
//! color/position.

use serde::{Deserialize, Serialize};

use crate::config::SensorConfig;
use crate::protocol::{GspState, LightningEvent};

/// Bitmap + state-rule version stamped on every shown record.
pub const METHOD_VERSION: &str = "gsp-lora/v1:state-v1";

/// Local surface weather used to derive the speed of sound for acoustic
/// ranging. Defaults (20 °C, 50 % RH) apply until the forecast poll delivers a
/// `SetWeather` command.
#[derive(Debug, Clone, Copy)]
pub struct Atmosphere {
  pub temperature_c: f64,
  pub relative_humidity_pct: f64,
}

impl Default for Atmosphere {
  fn default() -> Self {
    Self { temperature_c: 20.0, relative_humidity_pct: 50.0 }
  }
}

impl Atmosphere {
  /// Speed of sound in moist air (m/s). Linear approximation valid over the
  /// ranges accepted by `SetWeather`:
  ///   c = 331.3 + 0.606*T + 0.0124*RH   (T in °C, RH in %)
  /// At the 20 °C / 50 % default this is ~344 m/s.
  pub fn speed_of_sound_mps(&self) -> f64 {
    let t = self.temperature_c.clamp(-50.0, 60.0);
    let rh = self.relative_humidity_pct.clamp(0.0, 100.0);
    331.3 + 0.606 * t + 0.0124 * rh
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatLonAlt {
    pub lat: f64,
    pub lon: f64,
    pub alt: f64
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GspDisplayState {
  pub event_id: String,      // links to LightningEvent
  pub sensor_id: u16,
  pub state: GspState,
  pub wedge_color: String,   // e.g. "#FFFF00" — server decides, client renders
  pub dot: Option<LatLonAlt>,// Some iff Confirmed; acoustic strike point
  pub nominal_range_m: u32,  // sensor's configured cone/range limit
  pub t_v: i64,              // keep time on the shown record
  pub flags: u8,             // raw control bits {flash,edge,acoustic}
  pub confidence: u8,        // 0-100
  pub method_version: String,// e.g. "gsp-lora/v1:state-v1"
}

impl GspDisplayState {
  // Sole constructor — moves strikePos/wedge logic off gsp.js into Rust.
  // Takes classified evt + registry cfg, computes wedge_color + dot (None unless Confirmed+valid dt).
  pub fn from_event(evt: &LightningEvent, cfg: &SensorConfig, method_version: &str) -> Self {
    // Geolocation is computed once at ingest (`acoustic_strike`) and carried on
    // the event, so the shown record and the broadcast never disagree.
    let strike = match (evt.strike_lat, evt.strike_lon) {
      (Some(lat), Some(lon)) => Some((lat, lon)),
      _ => None,
    };
    // Downgrade a Confirmed event without a resolved position to wedge-only
    // (FUN-F5-005) rather than fabricating a dot.
    let state = if evt.state == GspState::Confirmed && strike.is_none() {
      GspState::UnlocatedCandidate
    } else {
      evt.state
    };
    let wedge_color = match state {
      GspState::Candidate => "#FFFF00".to_string(),
      GspState::Probable => "#FFA500".to_string(),
      GspState::Confirmed => "#FF0000".to_string(),
      GspState::UnlocatedCandidate => "#808080".to_string(),
    };
    let dot = strike.map(|(lat, lon)| LatLonAlt { lat, lon, alt: cfg.alt });
    Self {
      event_id: evt.event_id.clone(),
      sensor_id: evt.sensor_id,
      state,
      wedge_color,
      dot,
      nominal_range_m: cfg.nominal_range_m,
      t_v: evt.t_v,
      flags: evt.flags,
      confidence: evt.confidence,
      method_version: method_version.to_string(),
    }
  }

  // Enforces DAT-004/F5-005: Confirmed requires a dot; anything else forbids one.
  pub fn validate(&self) -> anyhow::Result<()> {
    if self.event_id.is_empty() {
      anyhow::bail!("empty event_id");
    }
    if self.method_version.is_empty() {
      anyhow::bail!("empty method_version");
    }
    match self.state {
      GspState::Confirmed => {
        if self.dot.is_none() {
          anyhow::bail!("Confirmed without dot");
        }
        Ok(())
      }
      _ => {
        if self.dot.is_some() {
          anyhow::bail!("{:?} must not carry a dot", self.state);
        }
        Ok(())
      }
    }
  }

  pub fn is_located(&self) -> bool {
    matches!(self.state, GspState::Confirmed) && self.dot.is_some()
  }
}

/// Server-side acoustic geolocation.
///
/// Returns `(lat, lon, range_m)` for a valid Confirmed strike:
/// - range from the thunder delay `delta_ms` at the local speed of sound
///   ([`Atmosphere::speed_of_sound_mps`]), clamped to `[1, nominal_range_m]` so
///   the dot stays inside the drawn FoV cone,
/// - bearing from `pixel_col` across `image_cols` and the horizontal FoV.
///
/// `None` for anything that is not a time-gated Confirmed event (Candidate /
/// Probable / invalid thunder fields), so callers never fabricate a position.
pub fn acoustic_strike(evt: &LightningEvent, cfg: &SensorConfig, atm: &Atmosphere) -> Option<(f64, f64, f64)> {
  if evt.state != GspState::Confirmed {
    return None;
  }
  let (t_a, delta_ms) = (evt.t_a?, evt.delta_ms?);
  if t_a <= evt.t_v || delta_ms == 0 || delta_ms > 60_000 {
    return None;
  }
  let max_range = (cfg.nominal_range_m as f64).max(1.0);
  let range_m = (delta_ms as f64 / 1000.0 * atm.speed_of_sound_mps()).clamp(1.0, max_range);
  let cols = cfg.image_cols.max(1) as f64;
  let pix = (evt.pixel_col as f64).clamp(0.0, cols); // mirrors gsp.js strikePos
  let fov = cfg.fov_h_deg as f64;
  let bearing = cfg.bearing_deg as f64 - fov / 2.0 + (pix / cols) * fov;
  let (lat, lon) = dest_point(cfg.lat, cfg.lon, bearing, range_m);
  Some((lat, lon, range_m))
}

// Great-circle destination: mirrors assets/gsp.js destPoint.
fn dest_point(lat_deg: f64, lon_deg: f64, bearing_deg: f64, dist_m: f64) -> (f64, f64) {
  const R: f64 = 6_371_000.0;
  let d = dist_m / R;
  let br = bearing_deg.to_radians();
  let la1 = lat_deg.to_radians();
  let lo1 = lon_deg.to_radians();
  let la2 = (la1.sin() * d.cos() + la1.cos() * d.sin() * br.cos()).asin();
  let lo2 = lo1 + (br.sin() * d.sin() * la1.cos()).atan2(d.cos() - la1.sin() * la2.sin());
  (la2.to_degrees(), lo2.to_degrees())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn test_cfg() -> SensorConfig {
    SensorConfig {
      dev_eui: "TEST".to_string(),
      lat: 37.0, lon: -122.0, alt: 10.0,
      bearing_deg: 270.0, fov_h_deg: 60.0, fov_v_deg: 40.0,
      image_cols: 640,
      nominal_range_m: 5000, armed: true, sensitivity: 1,
    }
  }

  fn test_evt(state: GspState) -> LightningEvent {
    LightningEvent {
      event_id: "1-1759090000".to_string(),
      sensor_id: 1,
      t_v: 1759090000,
      t_a: Some(1759090012),
      delta_ms: Some(12000),
      pixel_col: 320,
      confidence: 85,
      flags: 0b111,
      state,
      lat: Some(37.0),
      lon: Some(-122.0),
      bearing_deg: 270.0,
      fov_h_deg: 60.0,
      fov_v_deg: 40.0,
      nominal_range_m: 5000,
      strike_lat: None,
      strike_lon: None,
      strike_range_m: None,
    }
  }

  // Mirrors ingest::store: geolocate once and carry the result on the event.
  fn with_strike(mut evt: LightningEvent, cfg: &SensorConfig, atm: &Atmosphere) -> LightningEvent {
    if let Some((lat, lon, range_m)) = acoustic_strike(&evt, cfg, atm) {
      evt.strike_lat = Some(lat);
      evt.strike_lon = Some(lon);
      evt.strike_range_m = Some(range_m);
    }
    evt
  }

  #[test]
  fn atmosphere_speed_of_sound() {
    // 20 C / 50 % RH => 331.3 + 0.606*20 + 0.0124*50 = 344.04 m/s
    assert!((Atmosphere::default().speed_of_sound_mps() - 344.04).abs() < 0.01);
  }

  #[test]
  fn atmosphere_scales_range() {
    let cfg = test_cfg();
    let evt = test_evt(GspState::Confirmed); // 12 s
    let cold = Atmosphere { temperature_c: -10.0, relative_humidity_pct: 50.0 };
    let hot = Atmosphere { temperature_c: 30.0, relative_humidity_pct: 50.0 };
    let (_, _, r_cold) = acoustic_strike(&evt, &cfg, &cold).unwrap();
    let (_, _, r_hot) = acoustic_strike(&evt, &cfg, &hot).unwrap();
    assert!(r_cold < r_hot);
    assert!((r_hot - 12.0 * hot.speed_of_sound_mps()).abs() < 1e-6);
  }

  #[test]
  fn confirmed_valid_gets_dot() {
    let cfg = test_cfg();
    let atm = Atmosphere::default();
    let evt = with_strike(test_evt(GspState::Confirmed), &cfg, &atm);
    let st = GspDisplayState::from_event(&evt, &cfg, METHOD_VERSION);
    assert_eq!(st.state, GspState::Confirmed);
    assert_eq!(st.wedge_color, "#FF0000");
    assert!(st.dot.is_some());
    st.validate().unwrap();
    assert!(st.is_located());

    // The dot is the acoustic strike at the local speed of sound:
    // 12 s * 344.04 m/s = 4128.5 m at FoV-center (pixel 320 of 640 => bearing 270).
    let (lat, lon, range_m) = acoustic_strike(&evt, &cfg, &atm).unwrap();
    assert!((range_m - 12.0 * atm.speed_of_sound_mps()).abs() < 1e-6);
    let dot = st.dot.as_ref().unwrap();
    assert!((dot.lat - lat).abs() < 1e-9);
    assert!((dot.lon - lon).abs() < 1e-9);
  }

  #[test]
  fn acoustic_strike_uses_pixel_azimuth() {
    let cfg = test_cfg();
    let atm = Atmosphere::default();
    let mut evt = test_evt(GspState::Confirmed); // delta 12 s, pixel 320
    let range_m = 12.0 * atm.speed_of_sound_mps();

    // FoV center => configured bearing.
    let (lat, lon, _) = acoustic_strike(&evt, &cfg, &atm).unwrap();
    let (clat, clon) = dest_point(cfg.lat, cfg.lon, cfg.bearing_deg as f64, range_m);
    assert!((lat - clat).abs() < 1e-9 && (lon - clon).abs() < 1e-9);

    // Left / right image edges => bearing - FoV/2 and + FoV/2.
    evt.pixel_col = 0;
    let (llat, llon, _) = acoustic_strike(&evt, &cfg, &atm).unwrap();
    let (ellat, ellon) = dest_point(cfg.lat, cfg.lon, cfg.bearing_deg as f64 - cfg.fov_h_deg as f64 / 2.0, range_m);
    assert!((llat - ellat).abs() < 1e-9 && (llon - ellon).abs() < 1e-9);

    evt.pixel_col = cfg.image_cols;
    let (rlat, rlon, _) = acoustic_strike(&evt, &cfg, &atm).unwrap();
    let (erlat, erlon) = dest_point(cfg.lat, cfg.lon, cfg.bearing_deg as f64 + cfg.fov_h_deg as f64 / 2.0, range_m);
    assert!((rlat - erlat).abs() < 1e-9 && (rlon - erlon).abs() < 1e-9);
  }

  #[test]
  fn acoustic_strike_clamps_range_and_requires_confirmed() {
    let cfg = test_cfg();
    let atm = Atmosphere::default();
    let mut far = test_evt(GspState::Confirmed);
    far.delta_ms = Some(60_000); // ~20.6 km > nominal 5 km => clamp
    let (_, _, range_m) = acoustic_strike(&far, &cfg, &atm).unwrap();
    assert_eq!(range_m, cfg.nominal_range_m as f64);

    // Not Confirmed => never located, regardless of valid thunder fields.
    assert!(acoustic_strike(&test_evt(GspState::Candidate), &cfg, &atm).is_none());
    assert!(acoustic_strike(&test_evt(GspState::Probable), &cfg, &atm).is_none());
  }

  #[test]
  fn confirmed_bad_dt_downgrades() {
    let mut evt = test_evt(GspState::Confirmed);
    evt.t_a = None;
    evt.delta_ms = None; // time-gating fails => wedge-only
    let st = GspDisplayState::from_event(&evt, &test_cfg(), METHOD_VERSION);
    assert_eq!(st.state, GspState::UnlocatedCandidate);
    assert_eq!(st.wedge_color, "#808080");
    assert!(st.dot.is_none());
    st.validate().unwrap();
    assert!(!st.is_located());
  }

  #[test]
  fn candidate_has_no_dot() {
    let st = GspDisplayState::from_event(&test_evt(GspState::Candidate), &test_cfg(), METHOD_VERSION);
    assert_eq!(st.wedge_color, "#FFFF00");
    assert!(st.dot.is_none());
    st.validate().unwrap();
  }

  #[test]
  fn validate_rejects_mismatched_dot() {
    let mut st = GspDisplayState::from_event(&test_evt(GspState::Candidate), &test_cfg(), METHOD_VERSION);
    st.dot = Some(LatLonAlt { lat: 0.0, lon: 0.0, alt: 0.0 });
    assert!(st.validate().is_err()); // non-Confirmed must not carry a dot
    let cfg = test_cfg();
    let confirmed = with_strike(test_evt(GspState::Confirmed), &cfg, &Atmosphere::default());
    let mut st2 = GspDisplayState::from_event(&confirmed, &cfg, METHOD_VERSION);
    st2.dot = None;
    assert!(st2.validate().is_err()); // Confirmed requires a dot
  }
}
