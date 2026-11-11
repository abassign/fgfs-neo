//! `ab-camera`: the aircraft's own camera automation, in Rust.
//!
//! The G91 (and other models by the same author) move the viewpoint as part of
//! their procedures: a "go to this cockpit area, then that one" script written in
//! Nasal (`Nasal/AB-camera/ab-camera.nas`) that the engine-start sequence walks
//! through. It is **a few functions**, and running them through the Nasal timer
//! chain costs a property protocol (`to/set-position` strings, `to/status`,
//! `steady-clock-sec` listeners) for something the renderer owns anyway: the
//! camera.
//!
//! This is a port of that script, same properties, same semantics:
//!
//! - `to/set-position` = `flag,view,fov,heading,pitch,x,y,z,waitBefore,travel,waitAfter`;
//! - `to/status` = 0 idle, 1 initial wait, 2 travel, 3 final wait, 9 end;
//! - `to/command` = 1 start, 3 stop, 11 save the view, 12 restore it;
//! - the view itself is moved in `/sim/current-view/{view-number,field-of-view,
//!   heading-offset-deg,pitch-offset-deg,x,y,z-offset-m}`, which is exactly what
//!   the renderer's camera obeys ([`fg_assets::views::view_adjust`]).
//!
//! Differences, both deliberate: it is driven by the renderer's own clock (no
//! `steady-clock-sec` listener), and holding a mouse button *pauses* the waits of
//! the script's "look around while it waits" (`offsetFromMouseSensor`).

use fg_props::Tree;

/// One requested camera pose (`ViewCamDataClass` in the script).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    pub view: i32,
    pub fov: f32,
    pub heading_deg: f32,
    pub pitch_deg: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub wait_before: f32,
    pub travel: f32,
    pub wait_after: f32,
}

/// `strToViewCamData`: 11 comma-separated numbers; missing fields stay 0.
pub fn parse_request(text: &str) -> Option<(i32, Pose)> {
    let mut values = [0.0_f32; 11];
    let mut count = 0;
    for (slot, field) in values.iter_mut().zip(text.split(',')) {
        // FG's own `set` takes the string in quotes (`set p "1,2,3"`), and the
        // control socket passes it through: via i doppi apici dai campi.
        *slot = field.trim().trim_matches('"').trim().parse().unwrap_or(0.0);
        count += 1;
    }
    let flag = values[0] as i32;
    if flag <= 0 || count < 2 {
        return None;
    }
    Some((
        flag,
        Pose {
            view: values[1] as i32,
            fov: values[2],
            heading_deg: values[3],
            pitch_deg: values[4],
            x: values[5],
            y: values[6],
            z: values[7],
            wait_before: values[8].max(0.0),
            travel: values[9].max(0.0),
            wait_after: values[10].max(0.0),
        },
    ))
}

/// Shorter angular path (`difDegNorm` of the script): FG views turn by at most
/// 180°, so 350° → 10° travels 20° forward, not 340° back.
fn shortest(from: f32, to: f32) -> f32 {
    let mut delta = (to - from) % 360.0;
    if delta > 180.0 {
        delta -= 360.0;
    } else if delta < -180.0 {
        delta += 360.0;
    }
    delta
}

/// The automation: status machine + the current/target pose.
#[derive(Clone, Debug, Default)]
pub struct AbCamera {
    status: i32,
    current: Pose,
    target: Pose,
    saved: Option<Pose>,
    /// Seconds since the current phase started.
    elapsed: f32,
    /// Time the waits are extended by while the mouse is held (the script's
    /// `offsetFromMouseSensor`).
    hold: f32,
    /// Last `to/set-position` text handled, to react to writes only.
    last_request: String,
}

impl AbCamera {
    #[cfg(test)]
    fn status(&self) -> i32 {
        self.status
    }

    /// The phase of the last frame (for the log: `1` wait, `2` travel, `3` wait).
    pub fn phase(&self) -> i32 {
        self.status
    }

    /// Reads the current camera pose from the tree.
    fn read_pose(tree: &Tree) -> Pose {
        let num = |name: &str| tree.get_number(&format!("/sim/current-view/{name}"), 0.0) as f32;
        Pose {
            view: num("view-number") as i32,
            fov: num("field-of-view"),
            heading_deg: num("heading-offset-deg"),
            pitch_deg: num("pitch-offset-deg"),
            x: num("x-offset-m"),
            y: num("y-offset-m"),
            z: num("z-offset-m"),
            ..Pose::default()
        }
    }

    fn write_pose(tree: &mut Tree, pose: &Pose) {
        for (name, value) in [
            ("view-number", pose.view as f64),
            ("field-of-view", f64::from(pose.fov)),
            ("heading-offset-deg", f64::from(pose.heading_deg)),
            ("pitch-offset-deg", f64::from(pose.pitch_deg)),
            ("x-offset-m", f64::from(pose.x)),
            ("y-offset-m", f64::from(pose.y)),
            ("z-offset-m", f64::from(pose.z)),
        ] {
            tree.set(
                &format!("/sim/current-view/{name}"),
                fg_props::PropValue::Float(value),
            );
        }
    }

    fn set_status(tree: &mut Tree, status: i32) {
        tree.set(
            "/sim/current-view/ab-camera/to/status",
            fg_props::PropValue::Int(i64::from(status)),
        );
    }

    /// Creates the properties the Nasal script used to declare with
    /// `props.globals.initNode(...)`. **Not optional**: the aircraft's other
    /// scripts read them (`engine_starter.nas` asks
    /// `sim/current-view/ab-camera/to/status` and gets `nil` otherwise, which
    /// silently stops the engine-start procedure).
    pub fn init(&mut self, tree: &mut Tree) {
        let defaults: [(&str, fg_props::PropValue); 8] = [
            (
                "/sim/current-view/ab-camera/to/set-position",
                fg_props::PropValue::String(std::rc::Rc::from("0,0,0,0,0,0,0,0,0,0,0")),
            ),
            (
                "/sim/current-view/ab-camera/to/status",
                fg_props::PropValue::Int(0),
            ),
            (
                "/sim/current-view/ab-camera/to/status-time",
                fg_props::PropValue::Float(0.0),
            ),
            (
                "/sim/current-view/ab-camera/to/status-time-remain-msg",
                fg_props::PropValue::String(std::rc::Rc::from("")),
            ),
            (
                "/sim/current-view/ab-camera/to/command",
                fg_props::PropValue::Int(0),
            ),
            (
                "/sim/current-view/ab-camera/set-view/set",
                fg_props::PropValue::String(std::rc::Rc::from("0,0")),
            ),
            (
                "/sim/current-view/ab-camera/set-view/zoom",
                fg_props::PropValue::Float(60.0),
            ),
            (
                "/sim/current-view/ab-camera/set-view/time-travel",
                fg_props::PropValue::Float(1.0),
            ),
        ];
        for (path, value) in defaults {
            if tree.get(path).is_none() {
                tree.set(path, value);
            }
        }
    }

    /// One frame: acts on a new request/command, then walks the phases.
    pub fn update(&mut self, tree: &mut Tree, dt: f32, mouse_held: bool) {
        self.init(tree);
        // 1. a new request?
        let request = tree
            .get_text("/sim/current-view/ab-camera/to/set-position")
            .map(|t| t.trim().to_string())
            .unwrap_or_default();
        if request != self.last_request {
            // A riga di log (poche per procedura): sono i tempi che l'aereo
            // chiede, e servono a capire perché una fase non si chiude.
            log::info!("ab-camera: richiesta «{request}»");
            self.last_request = request.clone();
            if let Some((flag, pose)) = parse_request(&request) {
                if flag == 2 {
                    self.saved = Some(Self::read_pose(tree));
                }
                self.current = Self::read_pose(tree);
                self.target = pose;
                self.elapsed = 0.0;
                self.hold = 0.0;
                self.status = 1;
                Self::set_status(tree, 1);
                // The script clears the request so the same string can be sent
                // again; the tree keeps a neutral value until the next one.
                tree.set(
                    "/sim/current-view/ab-camera/to/set-position",
                    fg_props::PropValue::String(std::rc::Rc::from("0,0,0,0,0,0,0,0,0,0,0")),
                );
            }
        }

        // 2. a command?
        let command = tree.get_number("/sim/current-view/ab-camera/to/command", 0.0) as i32;
        if command != 0 {
            match command {
                1 if self.status == 0 => {
                    self.current = Self::read_pose(tree);
                    self.elapsed = 0.0;
                    self.status = 1;
                    Self::set_status(tree, 1);
                }
                3 => {
                    self.status = 0;
                    Self::set_status(tree, 0);
                }
                11 => self.saved = Some(Self::read_pose(tree)),
                12 => {
                    if let Some(saved) = self.saved {
                        Self::write_pose(tree, &saved);
                    }
                    self.status = 0;
                    Self::set_status(tree, 0);
                }
                _ => {}
            }
            tree.set(
                "/sim/current-view/ab-camera/to/command",
                fg_props::PropValue::Int(0),
            );
        }

        if self.status == 0 || dt <= 0.0 {
            return;
        }

        // 3. the script's "hold the mouse to stay here": the waits grow while a
        // button is pressed and shrink back afterwards.
        if mouse_held {
            self.hold += 1.2 * dt;
        } else {
            self.hold = (self.hold - 2.0 * dt).max(0.0);
        }
        self.elapsed += dt;

        match self.status {
            1 => {
                if self.elapsed >= self.target.wait_before + self.hold {
                    self.status = 2;
                    self.elapsed = 0.0;
                    Self::set_status(tree, 2);
                }
            }
            2 => {
                let duration = self.target.travel + self.hold;
                if duration <= 0.0 || self.elapsed >= duration {
                    Self::write_pose(tree, &self.target);
                    self.current = self.target;
                    self.status = 3;
                    self.elapsed = 0.0;
                    Self::set_status(tree, 3);
                } else {
                    // Linear in time, angles along the short way (the script's
                    // `goViewTo` with `stepRemain`).
                    let t = (self.elapsed / duration).clamp(0.0, 1.0);
                    let from = self.current;
                    let to = self.target;
                    let mut next = Pose {
                        view: to.view,
                        fov: from.fov + (to.fov - from.fov) * t,
                        heading_deg: from.heading_deg
                            + shortest(from.heading_deg, to.heading_deg) * t,
                        pitch_deg: from.pitch_deg + shortest(from.pitch_deg, to.pitch_deg) * t,
                        x: from.x + (to.x - from.x) * t,
                        y: from.y + (to.y - from.y) * t,
                        z: from.z + (to.z - from.z) * t,
                        ..Pose::default()
                    };
                    if next.fov <= 0.0 {
                        next.fov = from.fov;
                    }
                    Self::write_pose(tree, &next);
                }
            }
            3 if self.elapsed >= self.target.wait_after + self.hold => {
                // Fine processo: lo script scrive 9 e poi `removeListeners()` lo
                // riporta a **0** (le fasi successive dell'aereo aspettano 0 per
                // chiedere la prossima inquadratura). Entrambe le scritture, come
                // in FG: la 9 la vede chi legge, la 0 fa ripartire la regia.
                self.status = 0;
                Self::set_status(tree, 9);
                Self::set_status(tree, 0);
                tree.set(
                    "/sim/current-view/ab-camera/to/command",
                    fg_props::PropValue::Int(0),
                );
            }
            _ => {}
        }

        // The script publishes both its clock and the time left (the cockpit
        // shows the latter during the walk).
        tree.set(
            "/sim/current-view/ab-camera/to/status-time",
            fg_props::PropValue::Float(f64::from((self.elapsed * 10.0).floor() / 10.0)),
        );
        let remaining = match self.status {
            1 => self.target.wait_before + self.hold - self.elapsed,
            2 => self.target.travel + self.hold - self.elapsed,
            3 => self.target.wait_after + self.hold - self.elapsed,
            _ => 0.0,
        };
        tree.set(
            "/sim/current-view/ab-camera/to/status-time-remain-msg",
            fg_props::PropValue::String(std::rc::Rc::from(
                format!("Time remain (s): {remaining:4.1}").as_str(),
            )),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Tree {
        let mut tree = Tree::new();
        // A view that is inside the cockpit, looking forward.
        for (name, value) in [
            ("view-number", 0.0),
            ("field-of-view", 55.0),
            ("heading-offset-deg", 0.0),
            ("pitch-offset-deg", 0.0),
            ("x-offset-m", 0.0),
            ("y-offset-m", 0.0),
            ("z-offset-m", 0.0),
        ] {
            tree.set(
                &format!("/sim/current-view/{name}"),
                fg_props::PropValue::Float(value),
            );
        }
        tree
    }

    #[test]
    fn the_request_string_is_read_like_the_script() {
        // "1,0,82,45,-12,0.1,0.9,-2.6,0.5,2.0,1.0"
        let (flag, pose) =
            parse_request("1,0,82,45,-12,0.1,0.9,-2.6,0.5,2.0,1.0").expect("richiesta");
        assert_eq!(flag, 1);
        assert_eq!(pose.view, 0);
        assert_eq!(pose.fov, 82.0);
        assert_eq!(pose.heading_deg, 45.0);
        assert_eq!(pose.pitch_deg, -12.0);
        assert_eq!(pose.wait_before, 0.5);
        assert_eq!(pose.travel, 2.0);
        assert_eq!(pose.wait_after, 1.0);
        // A neutral string is not a request.
        assert!(parse_request("0,0,0,0,0,0,0,0,0,0,0").is_none());
    }

    #[test]
    fn the_camera_walks_wait_travel_wait_then_ends() {
        let mut tree = tree();
        let mut camera = AbCamera::default();
        tree.set(
            "/sim/current-view/ab-camera/to/set-position",
            fg_props::PropValue::String(std::rc::Rc::from("1,0,80,30,-10,0,0,-2,0.2,1.0,0.1")),
        );
        // Primo giro: legge la richiesta e va in attesa iniziale.
        camera.update(&mut tree, 0.0, false);
        assert_eq!(camera.status(), 1);
        // Attesa iniziale 0.2 s.
        for _ in 0..3 {
            camera.update(&mut tree, 0.1, false);
        }
        assert_eq!(camera.status(), 2, "in viaggio dopo l'attesa");
        // A metà strada: fra i due estremi (interpolazione lineare).
        camera.update(&mut tree, 0.3, false);
        let fov = tree.get_number("/sim/current-view/field-of-view", 0.0);
        assert!(fov > 55.0 && fov < 80.0, "fov interpolato: {fov}");
        let heading = tree.get_number("/sim/current-view/heading-offset-deg", 0.0);
        assert!(
            heading > 0.0 && heading < 30.0,
            "prua interpolata: {heading}"
        );
        // Fine del viaggio + attesa finale.
        for _ in 0..20 {
            camera.update(&mut tree, 0.1, false);
        }
        assert_eq!(camera.status(), 0, "sequenza finita");
        assert_eq!(
            tree.get_number("/sim/current-view/field-of-view", 0.0),
            80.0,
            "la camera è arrivata esattamente sul bersaglio"
        );
        assert_eq!(
            tree.get_number("/sim/current-view/pitch-offset-deg", 0.0),
            -10.0
        );
    }

    #[test]
    fn the_saved_view_comes_back() {
        let mut tree = tree();
        let mut camera = AbCamera::default();
        // Salva (comando 11), poi sposta con una richiesta e infine ripristina (12).
        tree.set(
            "/sim/current-view/ab-camera/to/command",
            fg_props::PropValue::Int(11),
        );
        camera.update(&mut tree, 0.0, false);
        tree.set(
            "/sim/current-view/ab-camera/to/set-position",
            fg_props::PropValue::String(std::rc::Rc::from("1,0,90,0,0,1,0,0,0,0,0")),
        );
        // Le fasi a durata zero avanzano un passo per frame, come il timer del
        // script (attesa → viaggio → attesa finale).
        for _ in 0..4 {
            camera.update(&mut tree, 0.1, false);
        }
        assert_eq!(tree.get_number("/sim/current-view/x-offset-m", 0.0), 1.0);
        tree.set(
            "/sim/current-view/ab-camera/to/command",
            fg_props::PropValue::Int(12),
        );
        camera.update(&mut tree, 0.0, false);
        assert_eq!(
            tree.get_number("/sim/current-view/x-offset-m", 0.0),
            0.0,
            "vista salvata ripristinata"
        );
    }

    #[test]
    fn angles_go_the_short_way() {
        assert_eq!(shortest(350.0, 10.0), 20.0);
        assert_eq!(shortest(10.0, 350.0), -20.0);
        assert_eq!(shortest(0.0, 180.0), 180.0);
    }
}
