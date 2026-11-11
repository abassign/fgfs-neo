//! FGNetFDM packets: the wire format JSBSim uses to feed a visual front-end.
//!
//! JSBSim's `FGOutputFG` (`<output type="FLIGHTGEAR" port="…" protocol="udp"/>`)
//! sends the struct of `input_output/net_fdm.hxx` — **408 bytes, big endian** —
//! about once per frame. FlightGear's own `net_fdm` input reads the same
//! layout, so this is a stable, documented interface rather than a private one.
//!
//! We decode it into the same property names the XML animations read
//! (`/gear/gear/position-norm`, `/surface-positions/*`, `/engines/engine[n]/*`),
//! so F2 works the same whether the state comes from FlightGear or from a
//! stand-alone JSBSim process (C73).

use fg_scene::props::{PropMap, PropValue};

use crate::SimState;

/// `FG_NET_FDM_VERSION` of the layout implemented here.
pub const VERSION: u32 = 24;
/// `sizeof(FGNetFDM)` as sent by JSBSim (no padding at the end).
pub const PACKET_LEN: usize = 408;

const MAX_ENGINES: usize = 4;
const MAX_WHEELS: usize = 3;

/// The subset of `FGNetFDM` the renderer uses.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetFdm {
    pub version: u32,
    /// Geodetic, radians.
    pub latitude_rad: f64,
    pub longitude_rad: f64,
    /// Above sea level, metres.
    pub altitude_m: f64,
    pub agl_m: f32,
    /// Roll, pitch, yaw (true heading), radians.
    pub phi_rad: f32,
    pub theta_rad: f32,
    pub psi_rad: f32,
    pub alpha_rad: f32,
    pub beta_rad: f32,
    /// Calibrated airspeed, knots.
    pub vcas_kt: f32,
    /// Climb rate, feet per second.
    pub climb_rate_fps: f32,
    pub v_north_fps: f32,
    pub v_east_fps: f32,
    pub v_down_fps: f32,
    /// Pilot accelerations in the body frame, ft/s² (`A_X/Y/Z_pilot`).
    pub a_x_pilot_fps2: f32,
    pub a_y_pilot_fps2: f32,
    pub a_z_pilot_fps2: f32,
    pub num_engines: u32,
    /// 0 off, 1 cranking, 2 running.
    pub eng_state: [u32; MAX_ENGINES],
    pub rpm: [f32; MAX_ENGINES],
    pub fuel_flow_gph: [f32; MAX_ENGINES],
    pub eng_egt_degf: [f32; MAX_ENGINES],
    pub num_wheels: u32,
    /// Weight on wheels.
    pub wow: [u32; MAX_WHEELS],
    /// 1 = down (FCS convention).
    pub gear_pos: [f32; MAX_WHEELS],
    pub gear_steer: [f32; MAX_WHEELS],
    pub gear_compression: [f32; MAX_WHEELS],
    /// Normalised control surface positions.
    pub elevator: f32,
    pub elevator_trim_tab: f32,
    pub left_flap: f32,
    pub right_flap: f32,
    pub left_aileron: f32,
    pub right_aileron: f32,
    pub rudder: f32,
    pub nose_wheel: f32,
    pub speedbrake: f32,
    pub spoilers: f32,
}

impl NetFdm {
    /// The renderer's state: same angles in degrees, metres, and the gear/flap
    /// normalised values the animations expect (`SimState`).
    pub fn state(&self) -> SimState {
        let gear = self.gear_norm();
        SimState {
            lat_deg: self.latitude_rad.to_degrees(),
            lon_deg: self.longitude_rad.to_degrees(),
            alt_m: self.altitude_m,
            agl_m: f64::from(self.agl_m),
            heading_deg: f64::from(self.psi_rad.to_degrees()).rem_euclid(360.0),
            pitch_deg: f64::from(self.theta_rad.to_degrees()),
            roll_deg: f64::from(self.phi_rad.to_degrees()),
            gear_norm: f64::from(gear),
            flap_norm: f64::from((self.left_flap + self.right_flap) * 0.5),
            vcas_kt: f64::from(self.vcas_kt),
            climb_rate_fps: f64::from(self.climb_rate_fps),
        }
    }

    /// Mean of the wheels we know about (FG uses `/gear/gear/position-norm` for
    /// the whole system). One wheel down counts as "in transit", not "down".
    pub fn gear_norm(&self) -> f32 {
        let n = (self.num_wheels as usize).clamp(1, MAX_WHEELS);
        let sum: f32 = self.gear_pos[..n].iter().sum();
        sum / n as f32
    }

    /// Pilot accelerations in **g**, as FG's `/accelerations/pilot-g`
    /// (`YASim.cxx`: `-A_Z/g`). The body Z axis points down, hence the sign.
    pub fn pilot_g(&self) -> f32 {
        -self.a_z_pilot_fps2 / 9.8
    }

    /// Properties to overlay on the animation tree, using FG's own names.
    pub fn props(&self) -> PropMap {
        let mut map = PropMap::new();
        fn put(map: &mut PropMap, path: &str, value: f64) {
            map.insert(path.to_string(), PropValue::Number(value));
        }
        // Accelerations: FG's own names (`native_structs.cxx` maps
        // `accelerations/pilot/x-accel-fps_sec` to `A_X_pilot`) plus the "g" the
        // cockpit gauges read.
        put(
            &mut map,
            "/accelerations/pilot/x-accel-fps_sec",
            f64::from(self.a_x_pilot_fps2),
        );
        put(
            &mut map,
            "/accelerations/pilot/y-accel-fps_sec",
            f64::from(self.a_y_pilot_fps2),
        );
        put(
            &mut map,
            "/accelerations/pilot/z-accel-fps_sec",
            f64::from(self.a_z_pilot_fps2),
        );
        put(
            &mut map,
            "/accelerations/pilot-g",
            f64::from(self.pilot_g()),
        );
        put(
            &mut map,
            "/position/latitude-deg",
            self.latitude_rad.to_degrees(),
        );
        put(
            &mut map,
            "/position/longitude-deg",
            self.longitude_rad.to_degrees(),
        );
        put(&mut map, "/position/altitude-ft", self.altitude_m / 0.3048);
        put(
            &mut map,
            "/position/altitude-agl-ft",
            f64::from(self.agl_m) / 0.3048,
        );
        put(
            &mut map,
            "/orientation/heading-deg",
            f64::from(self.psi_rad.to_degrees()),
        );
        put(
            &mut map,
            "/orientation/pitch-deg",
            f64::from(self.theta_rad.to_degrees()),
        );
        put(
            &mut map,
            "/orientation/roll-deg",
            f64::from(self.phi_rad.to_degrees()),
        );
        put(&mut map, "/velocities/vc-kts", f64::from(self.vcas_kt));
        put(
            &mut map,
            "/velocities/climb-fps",
            f64::from(self.climb_rate_fps),
        );
        put(
            &mut map,
            "/velocities/speed-north-fps",
            f64::from(self.v_north_fps),
        );
        put(
            &mut map,
            "/velocities/speed-east-fps",
            f64::from(self.v_east_fps),
        );
        put(
            &mut map,
            "/velocities/speed-down-fps",
            f64::from(self.v_down_fps),
        );
        put(
            &mut map,
            "/orientation/alpha-deg",
            f64::from(self.alpha_rad.to_degrees()),
        );
        put(
            &mut map,
            "/orientation/beta-deg",
            f64::from(self.beta_rad.to_degrees()),
        );

        put(
            &mut map,
            "/gear/gear/position-norm",
            f64::from(self.gear_norm()),
        );
        for i in 0..(self.num_wheels as usize).min(MAX_WHEELS) {
            put(
                &mut map,
                &format!("/gear/gear[{i}]/position-norm"),
                f64::from(self.gear_pos[i]),
            );
            put(
                &mut map,
                &format!("/gear/gear[{i}]/compression-norm"),
                f64::from(self.gear_compression[i]),
            );
            put(
                &mut map,
                &format!("/gear/gear[{i}]/steer-norm"),
                f64::from(self.gear_steer[i]),
            );
            map.insert(
                format!("/gear/gear[{i}]/wow"),
                PropValue::Bool(self.wow[i] != 0),
            );
        }

        put(
            &mut map,
            "/surface-positions/elevator-pos-norm",
            f64::from(self.elevator),
        );
        put(
            &mut map,
            "/surface-positions/elevator-trim-pos-norm",
            f64::from(self.elevator_trim_tab),
        );
        put(
            &mut map,
            "/surface-positions/left-aileron-pos-norm",
            f64::from(self.left_aileron),
        );
        put(
            &mut map,
            "/surface-positions/right-aileron-pos-norm",
            f64::from(self.right_aileron),
        );
        put(
            &mut map,
            "/surface-positions/rudder-pos-norm",
            f64::from(self.rudder),
        );
        put(
            &mut map,
            "/surface-positions/flap-pos-norm",
            f64::from((self.left_flap + self.right_flap) * 0.5),
        );
        put(
            &mut map,
            "/surface-positions/speedbrake-pos-norm",
            f64::from(self.speedbrake),
        );
        put(
            &mut map,
            "/surface-positions/spoilers-pos-norm",
            f64::from(self.spoilers),
        );

        for i in 0..(self.num_engines as usize).min(MAX_ENGINES) {
            put(
                &mut map,
                &format!("/engines/engine[{i}]/rpm"),
                f64::from(self.rpm[i]),
            );
            put(
                &mut map,
                &format!("/engines/engine[{i}]/fuel-flow-gph"),
                f64::from(self.fuel_flow_gph[i]),
            );
            put(
                &mut map,
                &format!("/engines/engine[{i}]/egt-degF"),
                f64::from(self.eng_egt_degf[i]),
            );
            map.insert(
                format!("/engines/engine[{i}]/running"),
                PropValue::Bool(self.eng_state[i] == 2),
            );
        }
        map
    }

    /// One coherent snapshot for the live bridge.
    pub fn snapshot(&self) -> crate::Snapshot {
        crate::Snapshot {
            state: self.state(),
            props: self.props(),
        }
    }
}

/// Decode one `FGNetFDM` packet (big endian, as `FGOutputFG` sends it).
///
/// Offsets are the layout of `input_output/net_fdm.hxx` (version 24); every
/// field is read where the C struct puts it, not by walking a cursor, so a
/// mistake in one place cannot shift everything after it.
pub fn decode(buf: &[u8]) -> anyhow::Result<NetFdm> {
    let version = read_u32(buf, 0)?;
    if version != VERSION {
        anyhow::bail!("FGNetFDM versione {version}, attesa {VERSION}");
    }
    if buf.len() < PACKET_LEN {
        anyhow::bail!(
            "pacchetto FGNetFDM troncato: {} byte (attesi {PACKET_LEN})",
            buf.len()
        );
    }
    let arr4 = |at: usize| -> anyhow::Result<[f32; MAX_ENGINES]> {
        let mut out = [0f32; MAX_ENGINES];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = read_f32(buf, at + i * 4)?;
        }
        Ok(out)
    };
    let arr3 = |at: usize| -> anyhow::Result<[f32; MAX_WHEELS]> {
        let mut out = [0f32; MAX_WHEELS];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = read_f32(buf, at + i * 4)?;
        }
        Ok(out)
    };
    let mut wow = [0u32; MAX_WHEELS];
    for (i, slot) in wow.iter_mut().enumerate() {
        *slot = read_u32(buf, 308 + i * 4)?;
    }
    let mut eng_state = [0u32; MAX_ENGINES];
    for (i, slot) in eng_state.iter_mut().enumerate() {
        *slot = read_u32(buf, 124 + i * 4)?;
    }

    Ok(NetFdm {
        version,
        longitude_rad: read_f64(buf, 8)?,
        latitude_rad: read_f64(buf, 16)?,
        altitude_m: read_f64(buf, 24)?,
        agl_m: read_f32(buf, 32)?,
        phi_rad: read_f32(buf, 36)?,
        theta_rad: read_f32(buf, 40)?,
        psi_rad: read_f32(buf, 44)?,
        alpha_rad: read_f32(buf, 48)?,
        beta_rad: read_f32(buf, 52)?,
        vcas_kt: read_f32(buf, 68)?,
        climb_rate_fps: read_f32(buf, 72)?,
        v_north_fps: read_f32(buf, 76)?,
        v_east_fps: read_f32(buf, 80)?,
        v_down_fps: read_f32(buf, 84)?,
        a_x_pilot_fps2: read_f32(buf, 88)?,
        a_y_pilot_fps2: read_f32(buf, 92)?,
        a_z_pilot_fps2: read_f32(buf, 96)?,
        num_engines: read_u32(buf, 120)?,
        eng_state,
        rpm: arr4(140)?,
        fuel_flow_gph: arr4(156)?,
        eng_egt_degf: arr4(188)?,
        num_wheels: read_u32(buf, 304)?,
        wow,
        gear_pos: arr3(320)?,
        gear_steer: arr3(332)?,
        gear_compression: arr3(344)?,
        elevator: read_f32(buf, 368)?,
        elevator_trim_tab: read_f32(buf, 372)?,
        left_flap: read_f32(buf, 376)?,
        right_flap: read_f32(buf, 380)?,
        left_aileron: read_f32(buf, 384)?,
        right_aileron: read_f32(buf, 388)?,
        rudder: read_f32(buf, 392)?,
        nose_wheel: read_f32(buf, 396)?,
        speedbrake: read_f32(buf, 400)?,
        spoilers: read_f32(buf, 404)?,
    })
}

fn read_u32(buf: &[u8], at: usize) -> anyhow::Result<u32> {
    let bytes: [u8; 4] = buf
        .get(at..at + 4)
        .ok_or_else(|| anyhow::anyhow!("pacchetto FGNetFDM troncato a {at}"))?
        .try_into()?;
    Ok(u32::from_be_bytes(bytes))
}

fn read_f32(buf: &[u8], at: usize) -> anyhow::Result<f32> {
    Ok(f32::from_bits(read_u32(buf, at)?))
}

fn read_f64(buf: &[u8], at: usize) -> anyhow::Result<f64> {
    let bytes: [u8; 8] = buf
        .get(at..at + 8)
        .ok_or_else(|| anyhow::anyhow!("pacchetto FGNetFDM troncato a {at}"))?
        .try_into()?;
    Ok(f64::from_bits(u64::from_be_bytes(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a packet the way `FGOutputFG::SocketDataFill` does (big endian).
    fn packet(lat_deg: f64, lon_deg: f64) -> Vec<u8> {
        let mut b = vec![0u8; PACKET_LEN];
        b[0..4].copy_from_slice(&VERSION.to_be_bytes());
        b[8..16].copy_from_slice(&(lon_deg.to_radians()).to_bits().to_be_bytes());
        b[16..24].copy_from_slice(&(lat_deg.to_radians()).to_bits().to_be_bytes());
        b[24..32].copy_from_slice(&(1917.0f64 * 0.3048).to_bits().to_be_bytes());
        // agl, phi, theta, psi at 32..48
        b[32..36].copy_from_slice(&0.0f32.to_be_bytes());
        b[36..40].copy_from_slice(&(3.0f32.to_radians()).to_bits().to_be_bytes());
        b[40..44].copy_from_slice(&(1.0f32.to_radians()).to_bits().to_be_bytes());
        b[44..48].copy_from_slice(&(80.0f32.to_radians()).to_bits().to_be_bytes());
        // vcas at 68..72, climb at 72..76
        b[68..72].copy_from_slice(&123.5f32.to_be_bytes());
        b[72..76].copy_from_slice(&(-4.5f32).to_be_bytes());
        // num_engines at 120
        b[120..124].copy_from_slice(&1u32.to_be_bytes());
        // eng_state[0] at 124, rpm[0] at 140
        b[124..128].copy_from_slice(&2u32.to_be_bytes());
        b[140..144].copy_from_slice(&98.5f32.to_be_bytes());
        // num_wheels at 304
        b[304..308].copy_from_slice(&3u32.to_be_bytes());
        // wow[0..3] at 308..320 (1 = on ground)
        b[308..312].copy_from_slice(&1u32.to_be_bytes());
        // gear_pos[3] at 320..332
        for (i, v) in [1.0f32, 1.0, 0.5].iter().enumerate() {
            b[320 + i * 4..324 + i * 4].copy_from_slice(&v.to_be_bytes());
        }
        // surfaces at 368..408
        let surfaces = [0.11f32, 0.0, 0.25, 0.25, -0.05, -0.05, 0.02, 0.0, 0.4, 0.0];
        for (i, v) in surfaces.iter().enumerate() {
            b[368 + i * 4..372 + i * 4].copy_from_slice(&v.to_be_bytes());
        }
        b
    }

    #[test]
    fn decodes_a_packet_and_maps_fg_property_names() {
        let buf = packet(47.25883477, 11.33097876);
        let fdm = decode(&buf).expect("pacchetto valido");
        assert_eq!(fdm.version, VERSION);
        assert!((fdm.latitude_rad.to_degrees() - 47.25883477).abs() < 1e-9);
        assert!((fdm.longitude_rad.to_degrees() - 11.33097876).abs() < 1e-9);
        assert!((fdm.altitude_m - 584.3016).abs() < 1e-3);
        assert!((fdm.vcas_kt - 123.5).abs() < 1e-6);

        let st = fdm.state();
        assert!((st.heading_deg - 80.0).abs() < 1e-4);
        assert!((st.pitch_deg - 1.0).abs() < 1e-4);
        assert!((st.roll_deg - 3.0).abs() < 1e-4);
        assert!((st.gear_norm - (1.0 + 1.0 + 0.5) / 3.0).abs() < 1e-6);
        assert!((st.flap_norm - 0.25).abs() < 1e-6);

        let props = fdm.props();
        let num = |p: &str| {
            props
                .get(p)
                .and_then(PropValue::as_number)
                .unwrap_or(f64::NAN)
        };
        assert!((num("/position/latitude-deg") - 47.25883477).abs() < 1e-9);
        assert!((num("/surface-positions/elevator-pos-norm") - 0.11).abs() < 1e-6);
        assert!((num("/surface-positions/speedbrake-pos-norm") - 0.4).abs() < 1e-6);
        assert!((num("/engines/engine[0]/rpm") - 98.5).abs() < 1e-6);
        assert!((num("/gear/gear[2]/position-norm") - 0.5).abs() < 1e-6);
        assert_eq!(
            props
                .get("/engines/engine[0]/running")
                .and_then(PropValue::as_bool),
            Some(true)
        );
        assert_eq!(
            props.get("/gear/gear[0]/wow").and_then(PropValue::as_bool),
            Some(true)
        );
    }

    #[test]
    fn rejects_other_versions_and_short_packets() {
        let mut buf = packet(47.0, 11.0);
        buf[0..4].copy_from_slice(&23u32.to_be_bytes());
        let err = decode(&buf).unwrap_err().to_string();
        assert!(err.contains("versione 23"), "errore: {err}");

        let short = &packet(47.0, 11.0)[..100].to_vec();
        let err = decode(short).unwrap_err().to_string();
        assert!(err.contains("troncato"), "errore: {err}");
    }
}
