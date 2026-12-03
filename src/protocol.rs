//! gsp-lora/v1 wire codec: decode, validate, classify, downlink commands.
//!
//! Pure functions + data. No actor, no MQTT, no DB. Unit-tested here.

use serde::{Deserialize, Serialize};

use crate::config::SensorConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GspState { Candidate, Probable, Confirmed, UnlocatedCandidate }

// Decoded + validated event, ready to log/store (and later forward to
// odin_server / GSP estimator). Kept as separate message so you can inject
// already-decoded events in tests without going through the bit decoder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LightningEvent {
    pub event_id: String, // server-assigned `{sensor_id}-{t_v}` (LoRa omits it)
    pub sensor_id: u16,   // from DevEUI registry map, NOT on air (DAT-002 / FUN-F3-001)
    pub t_v: i64,         // optical trigger Unix secs (UTC) — gateway T_rx, NOT on air
    pub t_a: Option<i64>, // acoustic onset Unix secs (UTC) — Some iff thunder variant (9B)
    pub delta_ms: Option<u32>, // (T_a - T_v) in ms, Some iff thunder variant; 0 < dt <= 60_000
    pub pixel_col: u16,   // strike column for azimuth (FUN-F5-002)
    pub confidence: u8,   // 0-100 edge confidence from sensor
    pub flags: u8,        // gsp-lora/v1 flags byte verbatim: bit0 Flash, bit1 Line, bit2 Thunder, bits3-7 reserved=0
    pub state: GspState, // classified display state (set at decode time via classify)
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    // sensor geometry from lora.ron (copied at decode time so the browser can
    // draw the FoV cone without a second lookup)
    pub bearing_deg: f32,
    pub fov_h_deg: f32,
    pub fov_v_deg: f32,
    pub nominal_range_m: u32,
    // Server-computed acoustic geolocation: range from `delta_ms` (speed of
    // sound), bearing from `pixel_col` + `image_cols`. Populated by ingest
    // before broadcast/persist; `None` unless this is a valid Confirmed strike.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike_lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike_range_m: Option<f64>,
}

// --- Status lane (Flash=0) ---
// Status wire layout (gsp-lora/v1, 5 bytes) — TEAM TODO: confirm bytes 1-3 with firmware.
// [0] flags (bit0 Flash=0, bit1 low_power, bit2 battery_low, bits3-7 reserved=0)
// [1] battery_pct (0-100, 0xFF = unknown)
// [2..4] reserved (send 0x0000 until assigned)
// [4] checksum (xor 0..4)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorStatus {
    pub sensor_id: u16,   // from DevEUI registry map, NOT on air
    pub t_rx: i64,        // gateway receive time, NOT on air
    pub battery_pct: Option<u8>, // None if 0xFF unknown
    pub low_power: bool,  // flags bit1
    pub battery_low: bool, // flags bit2 (low power due to battery)
    pub flags: u8,        // flags byte verbatim
}

impl SensorStatus {
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.flags & 0x01 != 0 {
            anyhow::bail!("not a status packet (Flash=1)");
        }
        if self.flags & 0xF8 != 0 {
            anyhow::bail!("reserved flag bits set: {:#04x}", self.flags);
        }
        Ok(())
    }
}

/// Decode a Flash=0 status packet. sensor_id/t_rx come from the DevEUI
/// registry + gateway timestamp, same as decode_lora.
pub fn decode_status(bytes: &[u8], sensor_id: u16, t_rx: i64) -> anyhow::Result<SensorStatus> {
    if bytes.len() != 5 {
        anyhow::bail!("status packet must be 5 bytes, got {}", bytes.len());
    }
    let flags = bytes[0];
    if flags & 0x01 != 0 {
        anyhow::bail!("not a status packet (Flash=1) — route to decode_lora");
    }
    if flags & 0xF8 != 0 {
        anyhow::bail!("reserved flag bits set: {:#04x}", flags);
    }
    let calc: u8 = bytes[..4].iter().fold(0u8, |a, b| a ^ b);
    if bytes[4] != calc {
        anyhow::bail!("checksum mismatch: got {:02x} want {:02x}", bytes[4], calc);
    }
    // TEAM TODO: update if firmware assigns bytes 2-3 (currently reserved, ignored).
    let battery_pct = match bytes[1] {
        0xFF => None,
        v => Some(v),
    };
    Ok(SensorStatus {
        sensor_id,
        t_rx,
        battery_pct,
        low_power: flags & 0x02 != 0,
        battery_low: flags & 0x04 != 0,
        flags,
    })
}

// --- Downlink (server → sensor, IF-002) ---
// Command set the server can issue. Most commands are 2 bytes: [opcode, arg].
// `SetWeather` is 4 bytes so it can carry a temperature and humidity value.
// Opcodes are provisional — confirm with firmware before field use.
#[derive(Debug, Clone, Copy)]
pub enum SensorCommandKind {
    Sleep,        // opcode 0x01: enter low-power mode; arg = minutes (0 = until ARM)
    Arm,          // opcode 0x02: enter ARMED scan; arg = sensitivity profile id
    Disarm,       // opcode 0x03: enter IDLE; arg reserved (0)
    SetWindow,    // opcode 0x04: acoustic window secs (1-30); arg = secs
    SetWeather {  // opcode 0x05: local weather for speed-of-sound correction
        temperature_c: f32,        // -50.0 ..= 60.0 C, encoded as i16 hundredths
        relative_humidity_pct: u8, // 0 ..= 100 %
    },
}

#[derive(Debug, Clone)]
pub struct SendCommand {
    pub sensor_id: u16,
    pub cmd: SensorCommandKind,
    pub arg: u8,
}

#[derive(Debug, Clone)]
pub struct ReceiveCommand {
    pub sensor_id: u16,
    pub cmd: SensorCommandKind,
    pub arg: u8
}

impl SendCommand {
    pub fn encode(&self) -> anyhow::Result<Vec<u8>> {
        match self.cmd {
            SensorCommandKind::Sleep => Ok(vec![0x01, self.arg]),
            SensorCommandKind::Arm => Ok(vec![0x02, self.arg]),
            SensorCommandKind::Disarm => Ok(vec![0x03, self.arg]),
            SensorCommandKind::SetWindow => {
                if !(1..=30).contains(&self.arg) {
                    anyhow::bail!("window must be 1-30s, got {}", self.arg);
                }
                Ok(vec![0x04, self.arg])
            }
            SensorCommandKind::SetWeather { temperature_c, relative_humidity_pct } => {
                if !temperature_c.is_finite() || !(-50.0..=60.0).contains(&temperature_c) {
                    anyhow::bail!("temperature must be -50..=60 C, got {}", temperature_c);
                }
                if relative_humidity_pct > 100 {
                    anyhow::bail!("humidity must be 0-100 %, got {}", relative_humidity_pct);
                }
                // [opcode, temp_lo, temp_hi, humidity_pct]; temp is i16 hundredths C.
                let t = (temperature_c * 100.0).round() as i16;
                let [lo, hi] = t.to_le_bytes();
                Ok(vec![0x05, lo, hi, relative_humidity_pct])
            }
        }
    }
}

impl ReceiveCommand {
    /// inverse of `SendCommand::encode()`. Handles the 2-byte `[opcode, arg]`
    /// commands and the 4-byte `[0x05, temp_lo, temp_hi, humidity]` weather
    /// command. `sensor_id` is NOT on the wire, so the caller supplies it from
    /// the DevEUI registry (same split as decode_lora/decode_status).
    pub fn decode(bytes: &[u8], sensor_id: u16) -> anyhow::Result<Self> {
        // SetWeather is the one variable-length command (4 bytes).
        if bytes.len() == 4 && bytes[0] == 0x05 {
            let temperature_c = i16::from_le_bytes([bytes[1], bytes[2]]) as f32 / 100.0;
            let relative_humidity_pct = bytes[3];
            if !(-50.0..=60.0).contains(&temperature_c) {
                anyhow::bail!("temperature must be -50..=60 C, got {}", temperature_c);
            }
            if relative_humidity_pct > 100 {
                anyhow::bail!("humidity must be 0-100 %, got {}", relative_humidity_pct);
            }
            return Ok(ReceiveCommand {
                sensor_id,
                cmd: SensorCommandKind::SetWeather { temperature_c, relative_humidity_pct },
                arg: 0,
            });
        }
        if bytes.len() != 2 {
            anyhow::bail!("command packet must be 2 bytes (4 for SetWeather), got {}", bytes.len());
        }
        let (op, arg) = (bytes[0], bytes[1]);
        let cmd = match op {
            0x01 => SensorCommandKind::Sleep,
            0x02 => SensorCommandKind::Arm,
            0x03 => SensorCommandKind::Disarm,
            0x04 => {
                if !(1..=30).contains(&arg) {
                    anyhow::bail!("window must be 1-30s, got {}", arg);
                }
                SensorCommandKind::SetWindow
            }
            _ => anyhow::bail!("unknown command opcode {:#04x}", op),
        };
        Ok(ReceiveCommand { sensor_id, cmd, arg })
    }
}

impl LightningEvent {
    // FUN-F4-004: schema / time-order validation. Invalid => quarantine, never panic.
    // gsp-lora/v1: Flash=0 (status) never validates as lightning; reserved bits must be 0;
    // thunder variant (Some) enforces 0 < dt <= 60s (BR-F2-01), no-thunder (None) caps at PROBABLE.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.flags & 0x01 == 0 {
            anyhow::bail!("status packet (Flash=0), not a lightning event");
        }
        if self.flags & 0xF8 != 0 {
            anyhow::bail!("reserved flag bits set: {:#04x}", self.flags);
        }
        match (self.t_a, self.delta_ms) {
            (Some(t_a), Some(_)) => {
                if t_a <= self.t_v {
                    anyhow::bail!("T_a ({}) <= T_v ({})", t_a, self.t_v);
                }
                let dt = t_a - self.t_v;
                if dt > 60 {
                    anyhow::bail!("delta {}s > 60s (BR-F2-01)", dt);
                }
                Ok(())
            }
            (None, None) => Ok(()), // no-thunder 5B variant: no dt gating, at most PROBABLE
            _ => anyhow::bail!("inconsistent thunder fields: t_a={:?} delta_ms={:?}", self.t_a, self.delta_ms),
        }
    }
    pub fn classify(&self) -> GspState {
        let line = self.flags & 0x02 != 0;
        let thunder = (self.flags & 0x04 != 0) && self.delta_ms.is_some(); // 9B, time-gated
        match (line, thunder) {
            (true, true) => GspState::Confirmed, // edge + acoustic + time-gated
            (false, false) => GspState::Candidate, // flash-only
            _ => GspState::Probable, // partial
        }
    }
}

// gsp-lora/v1 wire format (little-endian). Identity, time, position and geometry
// are NOT on air: sensor_id comes from the DevEUI registry map, t_v is gateway
// T_rx, and everything else comes from cfg — all passed in by the caller.
// 5-byte (no thunder): [0] flags | [1] confidence | [2..4] pixel_col u16 | [4] checksum (xor 0..4)
// 9-byte (thunder):    [0..4] same as above + [4..8] delta_ms u32 | [8] checksum (xor 0..8)
// flags: bit0 Flash (1=lightning, 0=status), bit1 Line, bit2 Thunder, bits3-7 reserved=0.
pub fn decode_lora(bytes: &[u8], sensor_id: u16, t_v: i64, cfg: &SensorConfig) -> anyhow::Result<LightningEvent> {
    if bytes.len() != 5 && bytes.len() != 9 {
        anyhow::bail!("LoRa packet must be 5 or 9 bytes, got {}", bytes.len());
    }
    let flags = bytes[0];
    let thunder_bit = flags & 0x04 != 0;
    if thunder_bit && bytes.len() != 9 {
        anyhow::bail!("thunder bit set but got {}-byte packet (want 9)", bytes.len());
    }
    if !thunder_bit && bytes.len() != 5 {
        anyhow::bail!("thunder bit clear but got {}-byte packet (want 5)", bytes.len());
    }
    if flags & 0x01 == 0 {
        anyhow::bail!("status packet (Flash=0): line/low-power thunder/battery — route to health log, not LightningEvent");
    }
    if flags & 0xF8 != 0 {
        anyhow::bail!("reserved flag bits set: {:#04x}", flags);
    }
    let confidence = bytes[1];
    let pixel_col = u16::from_le_bytes([bytes[2], bytes[3]]);
    let (cksum, covered) = (bytes[bytes.len() - 1], &bytes[..bytes.len() - 1]);
    let calc: u8 = covered.iter().fold(0u8, |a, b| a ^ b);
    if cksum != calc {
        anyhow::bail!("checksum mismatch: got {:02x} want {:02x}", cksum, calc);
    }
    let (t_a, delta_ms) = if bytes.len() == 9 {
        let delta = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        (Some(t_v + (delta as i64) / 1000), Some(delta))
    } else {
        (None, None)
    };
    let mut evt = LightningEvent {
        event_id: format!("{}-{}", sensor_id, t_v),
        sensor_id,
        t_v,
        t_a,
        delta_ms,
        pixel_col,
        confidence,
        flags,
        state: GspState::Candidate,
        lat: Some(cfg.lat),
        lon: Some(cfg.lon),
        bearing_deg: cfg.bearing_deg,
        fov_h_deg: cfg.fov_h_deg,
        fov_v_deg: cfg.fov_v_deg,
        nominal_range_m: cfg.nominal_range_m,
        strike_lat: None,
        strike_lon: None,
        strike_range_m: None,
    };
    evt.state = evt.classify();
    Ok(evt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt5(flags: u8, conf: u8, pix: u16) -> Vec<u8> {
        let b = vec![flags, conf, (pix & 0xFF) as u8, (pix >> 8) as u8];
        let c = b.iter().fold(0u8, |a, x| a ^ x);
        [b, vec![c]].concat()
    }

    fn test_cfg() -> SensorConfig {
        SensorConfig {
            dev_eui: "TEST".to_string(),
            lat: 37.0, lon: -122.0, alt: 10.0,
            bearing_deg: 270.0, fov_h_deg: 60.0, fov_v_deg: 40.0,
            image_cols: 640,
            nominal_range_m: 5000, armed: true, sensitivity: 1,
        }
    }

    #[test]
    fn decode_5b_no_thunder() {
        let raw = pkt5(0b011, 95, 288);
        let e = decode_lora(&raw, 1, 1759090120, &test_cfg()).unwrap();
        assert_eq!(e.pixel_col, 288);
        assert_eq!((e.t_a, e.delta_ms), (None, None));
        e.validate().unwrap();
        assert_eq!(e.state, GspState::Probable);
        assert_eq!((e.lat, e.lon), (Some(37.0), Some(-122.0)));
        assert_eq!(e.bearing_deg, 270.0);
    }

    #[test]
    fn decode_9b_thunder() {
        let mut raw = pkt5(0b111, 85, 320);
        raw.pop(); // drop 5B checksum, append delta + new checksum
        raw.extend(12000u32.to_le_bytes());
        let c = raw.iter().fold(0u8, |a, x| a ^ x);
        raw.push(c);
        let e = decode_lora(&raw, 1, 1759090000, &test_cfg()).unwrap();
        assert_eq!(e.delta_ms, Some(12000));
        assert_eq!(e.t_a, Some(1759090012));
        e.validate().unwrap();
        assert_eq!(e.state, GspState::Confirmed);
        // Geolocation is filled server-side at ingest, not in the wire decoder.
        assert!(e.strike_lat.is_none() && e.strike_lon.is_none() && e.strike_range_m.is_none());
    }

    #[test]
    fn decode_status_lane() {
        // flags=0b100 (Flash=0, battery_low), battery 42%
        let b = vec![0b100, 42, 0, 0];
        let c = b.iter().fold(0u8, |a, x| a ^ x);
        let raw = [b, vec![c]].concat();
        let st = decode_status(&raw, 7, 1759090000).unwrap();
        assert_eq!(st.battery_pct, Some(42));
        assert!(st.battery_low);
        st.validate().unwrap();
    }

    #[test]
    fn reserved_bits_rejected() {
        let raw = pkt5(0b011 | 0x08, 95, 288); // reserved bit3 set
        assert!(decode_lora(&raw, 1, 1, &test_cfg()).is_err());
    }

    #[test]
    fn command_encode_window_bounds() {
        let ok = SendCommand { sensor_id: 1, cmd: SensorCommandKind::SetWindow, arg: 12 };
        assert_eq!(ok.encode().unwrap(), vec![0x04, 12]);
        let bad = SendCommand { sensor_id: 1, cmd: SensorCommandKind::SetWindow, arg: 31 };
        assert!(bad.encode().is_err());
    }

    #[test]
    fn command_decode_roundtrip() {
        let sent = SendCommand { sensor_id: 7, cmd: SensorCommandKind::SetWindow, arg: 12 };
        let bytes = sent.encode().unwrap();
        let recv = ReceiveCommand::decode(&bytes, sent.sensor_id).unwrap();
        assert_eq!(recv.sensor_id, 7);
        assert!(matches!(recv.cmd, SensorCommandKind::SetWindow));
        assert_eq!(recv.arg, 12);

        assert!(ReceiveCommand::decode(&[0xFF, 0], 1).is_err()); // unknown opcode
        assert!(ReceiveCommand::decode(&[0x01], 1).is_err());    // wrong length
        assert!(ReceiveCommand::decode(&[0x04, 31], 1).is_err()); // window out of range
    }

    #[test]
    fn command_weather_roundtrip() {
        let sent = SendCommand {
            sensor_id: 3,
            cmd: SensorCommandKind::SetWeather { temperature_c: 21.5, relative_humidity_pct: 65 },
            arg: 0,
        };
        let bytes = sent.encode().unwrap();
        // 21.50 C => 2150 = 0x0866, little-endian.
        assert_eq!(bytes, vec![0x05, 0x66, 0x08, 65]);

        let recv = ReceiveCommand::decode(&bytes, 3).unwrap();
        assert_eq!(recv.sensor_id, 3);
        match recv.cmd {
            SensorCommandKind::SetWeather { temperature_c, relative_humidity_pct } => {
                assert!((temperature_c - 21.5).abs() < 0.005);
                assert_eq!(relative_humidity_pct, 65);
            }
            _ => panic!("expected SetWeather"),
        }

        // Negative temperatures use the two's-complement i16 encoding.
        let cold = SendCommand {
            sensor_id: 3,
            cmd: SensorCommandKind::SetWeather { temperature_c: -12.34, relative_humidity_pct: 90 },
            arg: 0,
        };
        let recv = ReceiveCommand::decode(&cold.encode().unwrap(), 3).unwrap();
        match recv.cmd {
            SensorCommandKind::SetWeather { temperature_c, relative_humidity_pct } => {
                assert!((temperature_c + 12.34).abs() < 0.005);
                assert_eq!(relative_humidity_pct, 90);
            }
            _ => panic!("expected SetWeather"),
        }
    }

    #[test]
    fn command_weather_bounds() {
        let hot = SendCommand {
            sensor_id: 1,
            cmd: SensorCommandKind::SetWeather { temperature_c: 61.0, relative_humidity_pct: 50 },
            arg: 0,
        };
        assert!(hot.encode().is_err());

        let wet = SendCommand {
            sensor_id: 1,
            cmd: SensorCommandKind::SetWeather { temperature_c: 20.0, relative_humidity_pct: 101 },
            arg: 0,
        };
        assert!(wet.encode().is_err());

        // Decoder rejects out-of-range values too.
        assert!(ReceiveCommand::decode(&[0x05, 0x66, 0x08, 101], 1).is_err());
        assert!(ReceiveCommand::decode(&[0x05, 0x00, 0x00], 1).is_err()); // short weather frame
    }
}
