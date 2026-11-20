//! # Mechanism: the headless FDM check (`--fdm-seconds`)
//!
//! Runs the **real** link and the real loop without a window: brakes released,
//! full throttle, one state line per second. It is the gate that proves the
//! whole chain (JSBSim child, CSV streams, control socket, `FGNetFDM`, the
//! port's loop) end to end, and it is cheap enough to run before a session.
//!
//! Contract: it never touches the window or the scene; it returns an error when
//! no state arrives (`JSBSim did not produce packets`), because a silent probe
//! is a broken chain, not a slow one.
//!
//! Verified by: a run whose log has `FDM t=…` lines with the altitude moving.

/// Sample the properties the process can read, **before** the packet loop.
///
/// One synchronous `get` costs a JSBSim tick: 48 of them inside the loop starve
/// the UDP stream and the sim looks frozen (6 packets in 12 s). The stream
/// carries them all at run time, so the probe only needs to know whether the
/// model knows the names.
fn sample_properties(fdm: &mut fg_sim::jsbsim::Jsbsim, fdm_paths: &[String]) {
    let sample: Vec<&String> = fdm_paths.iter().take(48).collect();
    let readable = sample
        .iter()
        .filter(|path| matches!(fdm.get(path), Ok(Some(_))))
        .count();
    if !sample.is_empty() {
        log::info!(
            "FDM: {readable}/{} sampled properties readable from the process (probe, of {})",
            sample.len(),
            fdm_paths.len()
        );
    }
}

/// Headless check of the FDM: run the physics, log the state once per second.
///
/// The schedule is the simplest thing that proves the chain end to end: brakes
/// released, full throttle. A parked aircraft must start rolling and, from the
/// runway, fly — if the numbers do not move, either the model did not load or
/// the control socket is not reaching the FCS.
///
/// It runs the **real** link and the real loop (only the window is missing), so
/// it exercises the same code path the viewer uses.
pub fn run(
    mut fdm: fg_sim::jsbsim::Jsbsim,
    seconds: f64,
    watch: Vec<String>,
) -> anyhow::Result<()> {
    sample_properties(&mut fdm, &watch);
    let link = fg_sim::live::JsbsimLink::new(fdm);
    let (tx, rx) = std::sync::mpsc::channel();
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    fg_sim::live::spawn(
        Box::new(link),
        fg_sim::live::Options {
            rate_hz: 128,
            watch,
            classes_path: None,
        },
        tx,
        cmd_rx,
    );
    for (path, value) in [
        ("fcs/left-brake-cmd-norm", 0.0),
        ("fcs/right-brake-cmd-norm", 0.0),
        ("fcs/throttle-cmd-norm", 1.0),
        ("propulsion/engine[0]/set-running", 1.0),
    ] {
        let _ = cmd_tx.send(fg_sim::live::Command::Set(path.to_string(), value));
    }

    let start = std::time::Instant::now();
    let mut last = start;
    let mut snapshots = 0u32;
    let mut final_state: Option<fg_sim::SimState> = None;
    let timeout = std::time::Duration::from_millis(100);
    while start.elapsed().as_secs_f64() < seconds {
        match rx.recv_timeout(timeout) {
            Ok(snapshot) => {
                snapshots += 1;
                let st = snapshot.state;
                final_state = Some(st.clone());
                if last.elapsed().as_secs_f64() >= 1.0 {
                    last = std::time::Instant::now();
                    log::info!(
                        "FDM t={:4.1}s lat={:.6} lon={:.6} alt={:7.1} m agl={:5.1} m vcas={:6.1} kt hdg={:6.1} deg pitch={:5.1} deg gear={:.2} thr=1.0",
                        start.elapsed().as_secs_f64(),
                        st.lat_deg,
                        st.lon_deg,
                        st.alt_m,
                        st.agl_m,
                        st.vcas_kt,
                        st.heading_deg,
                        st.pitch_deg,
                        st.gear_norm
                    );
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("il link FDM è terminato (vedi il log di JSBSim)")
            }
        }
    }
    let Some(st) = final_state else {
        anyhow::bail!("nessuno stato in {seconds}s: JSBSim non ha prodotto pacchetti FGNetFDM");
    };
    log::info!(
        "FDM: {snapshots} snapshot, stato finale alt={:.1} m vcas={:.1} kt",
        st.alt_m,
        st.vcas_kt
    );
    Ok(())
}
