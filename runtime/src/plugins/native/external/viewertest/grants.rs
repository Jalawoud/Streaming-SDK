//! Exercise one reviewed viewer grant at a time, through the production
//! loader, request handler, completion path and actual plugin callbacks.
use super::*;
use crate::video::{Mode, Profile};
use serde_json::{Value, json};

const PEER: &str = "core.session-hooks.probe";

struct Probe {
    hook: Hook,
    now: u64,
    receipt: u32,
    _deployment: tempfile::TempDir,
}

impl Probe {
    fn open(
        viewer: &Arc<Viewer>,
        path: &Path,
        id: &str,
        grants: &[&str],
        surface: Option<&str>,
        sandbox: bool,
    ) -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("core-plugins");
        fs::create_dir(&dir)?;
        let alias = id.strip_prefix("core.session-hooks.").unwrap();
        let library = format!("{id}.{}", std::env::consts::DLL_EXTENSION);
        let image = path.join(&library);
        if !image.exists() {
            let status = crate::fixture_compiler()?
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fPIC",
                    "-shared",
                    "-I../client/include",
                ])
                .arg(format!("-DPEER_ID=\"{id}\""))
                .args(["native/tests/viewer_requests.c", "-o"])
                .arg(&image)
                .status()?;
            assert!(status.success());
        }
        fs::copy(image, dir.join(library))?;
        for slot in ["session-hooks", "client-protocol"] {
            fs::write(
                dir.join(format!("{slot}.{alias}.json")),
                serde_json::to_vec(&json!({
                    "id":format!("core.{slot}.{alias}"),"version":"1.0.0","name":"Viewer probe","contract":format!("{slot}/1"),
                }))?,
            )?;
        }
        let mut plan = json!({"poll_ms":50,"viewer":grants});
        if let Some(surface) = surface {
            plan["viewer_surface"] = json!(surface);
        }
        fs::write(
            dir.join(format!("core.client-protocol.{alias}.json")),
            serde_json::to_vec(&json!({"extensions":{"transport":plan}}))?,
        )?;
        let paths = Paths {
            private_data: Some(tmp.path().into()),
            bundled_plugins: Some(dir),
        };
        let manager = Arc::new(Manager::new("test.viewer", "1.0.0", paths)?);
        let hook = Hook::open(&manager, viewer, id, sandbox)?;
        Ok(Self {
            hook,
            now: 0,
            receipt: 0,
            _deployment: tmp,
        })
    }

    // The synthetic payload is staged by the fixture's connected callback.
    // Only poll() can dispatch a proposal. A result must reach the same
    // plugin before it can produce the expected tag for the next request.
    fn ask(&mut self, request: Value, approve: bool) -> Option<Value> {
        let body = serde_json::to_vec(&request).unwrap();
        self.now += 50_000;
        let (tx, _rx) = std::sync::mpsc::sync_channel(1);
        let mut received = false;
        let mut response = None;
        let hook = &mut self.hook;
        hook.active.connected(&body);
        hook.active.poll(
            self.now,
            &mut [0; 2048],
            &tx,
            |_, _| panic!("unexpected network output"),
            |_| panic!("unexpected request"),
            |tag, bytes| {
                assert_eq!(bytes, body);
                assert_eq!(tag, self.receipt, "lost previous result before {request}");
                received = true;
                response = hook.scope.request(&hook.stop, tag, bytes)?;
                Ok(response.clone())
            },
        );
        assert!(received, "missing request {request}");
        if hook.scope.waiting() {
            hook.ticket += 1;
            hook.scope.answer(&format!(
                "{} {}",
                hook.ticket,
                if approve { "allow" } else { "deny" }
            ));
            let done = hook
                .scope
                .complete(&hook.stop)
                .or_else(|| {
                    hook.scope.answer(&format!("{} applied", hook.ticket));
                    hook.scope.complete(&hook.stop)
                })
                .expect("fixture review");
            assert_eq!(done.0, self.receipt);
            response = done.1;
            hook.active.result(
                done.0,
                response.is_some(),
                response.as_deref().unwrap_or_default(),
            );
        }
        self.receipt = self
            .receipt
            .wrapping_mul(33)
            .wrapping_add(if response.is_some() { 1 } else { 2 });
        for byte in response.iter().flatten() {
            self.receipt = self.receipt.wrapping_mul(33).wrapping_add(u32::from(*byte));
        }
        response.map(|bytes| serde_json::from_slice(&bytes).unwrap())
    }
    fn ok(&mut self, msg: Value) -> Value {
        self.ask(msg.clone(), true)
            .unwrap_or_else(|| panic!("rejected {msg}"))
    }
    fn deny(&mut self, msg: Value) {
        assert!(self.ask(msg.clone(), false).is_none(), "accepted {msg}");
    }
    fn snapshot(&mut self) -> Value {
        self.ok(json!({"op":"snapshot"}))
    }
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_separate_frame_grants() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mode = Mode::parse("513x259x60").unwrap();
    let profile = Profile::H264;
    let source = vec![57; profile.size(mode)];
    for sandbox in [false, true] {
        for kind in ["read", "write", "transform", "generate"] {
            let viewer = Arc::new(Viewer::default());
            let mut peer = Probe::open(
                &viewer,
                root.path(),
                PEER,
                &[&format!("video.frame.{kind}")],
                None,
                sandbox,
            )?;
            peer.snapshot();
            assert!(viewer.picture_download_required());
            viewer.observe_picture(mode, profile, &source);
            let meta = peer.ok(json!({"op":"frameinfo"}));
            assert_eq!(meta["size"], source.len());
            assert!(meta.get("data").is_none());
            let seq = meta["sequence"].as_u64().unwrap();
            let read = json!({"op":"frameread","sequence":seq,"offset":1,"length":3});
            if matches!(kind, "read" | "transform") {
                assert_eq!(peer.ok(read.clone())["data"], json!([57, 57, 57]));
            } else {
                peer.deny(read.clone());
            }
            peer.deny(json!({"op":"frameread","sequence":seq,"offset":source.len(),"length":1}));
            let write = |operation: &str, sequence: u64, n: usize| json!({"op":"framewrite","sequence":sequence,"kind":operation,"offset":0,"data":[77],"repeat":n,"commit":true});
            for op in ["write", "transform", "generate"] {
                peer.deny(write(op, seq + 1, source.len()));
                peer.deny(write(op, seq, source.len() - 1));
                if op != kind {
                    peer.deny(write(op, seq, source.len()));
                }
            }
            if kind != "read" {
                let request = write(kind, seq, source.len());
                peer.ok(request.clone());
                peer.deny(request);
            }
            let mut frame = source.clone();
            viewer.apply_picture_plan(mode, profile, &mut frame);
            let expected = if matches!(kind, "write" | "transform") {
                77
            } else {
                57
            };
            assert!(frame.iter().all(|v| *v == expected));
            if kind == "generate" {
                assert_eq!(
                    viewer.take_generated(mode, profile).unwrap(),
                    vec![77; source.len()]
                );
            }
            assert!(viewer.take_generated(mode, profile).is_none());
            peer.hook.scope.answer("revoke");
            peer.deny(read);
            assert!(!viewer.picture_download_required());
            println!(
                "PASS frame {kind} sandbox={sandbox} scoped access, rejection, one publication, revoke"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_named_surfaces() -> Result<()> {
    let root = tempfile::tempdir()?;
    for sandbox in [false, true] {
        let viewer = Arc::new(Viewer::default());
        let readers = ["ui.surface.read", "ui.surface.activate"];
        let mut tool = Probe::open(
            &viewer,
            root.path(),
            PEER,
            &["ui.surface.action", "ui.surface.contribute"],
            Some("tools"),
            sandbox,
        )?;
        let mut own = Probe::open(
            &viewer,
            root.path(),
            "core.session-hooks.reader",
            &readers,
            Some("tools"),
            sandbox,
        )?;
        let mut other = Probe::open(
            &viewer,
            root.path(),
            "core.session-hooks.other",
            &readers,
            Some("stats"),
            sandbox,
        )?;
        if sandbox {
            assert!(!Arc::ptr_eq(
                &surface::channel(&tool.hook),
                &surface::channel(&own.hook)
            ));
        }
        tool.snapshot();
        own.snapshot();
        other.snapshot();
        tool.ok(json!({"op":"contribute","id":"dot","label":"Toggle dot"}));
        let first = own.snapshot();
        let row = &first["surfaces"]["tools"][0];
        assert_eq!(row["label"], "Toggle dot");
        let id = row["revision"].as_str().unwrap();
        let select = json!({"op":"activate","revision":id});
        let hidden = other.snapshot();
        assert!(hidden["surfaces"].get("tools").is_none());
        other.deny(select.clone());
        own.ok(select.clone());
        assert_eq!(tool.snapshot()["surface_action"], "dot");
        assert!(tool.snapshot().get("surface_action").is_none());
        tool.ok(json!({"op":"withdraw"}));
        assert_eq!(own.snapshot()["surfaces"]["tools"], json!([]));
        own.deny(select);
        assert!(
            own.snapshot()["surfaces"]["tools"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        println!(
            "PASS named surfaces sandbox={sandbox} isolated reader, foreign alias rejection, one activation, withdrawal"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_stream_controls() -> Result<()> {
    use crate::viewer::limits::Horizon;
    let root = tempfile::tempdir()?;
    for sandbox in [false, true] {
        let viewer = Arc::new(Viewer::default());
        viewer.profile(40_000, true, None);
        viewer.install_rate(15_000, 30_000, 5000)?;
        let horizon = Arc::new(Horizon::new(2_000, 20_000, Some(8_000)).unwrap());
        viewer.install_horizon(horizon.clone())?;
        let open = |grants: &[&str]| Probe::open(&viewer, root.path(), PEER, grants, None, sandbox);
        let range = json!({"op":"horizon","horizon_us":12000});
        let rate = json!({"op":"rate","kbps":20000});
        let stats = json!({"op":"settings","patch":{"video":{"stats":true}}});
        let mut denied = open(&["stream.settings"])?;
        denied.deny(range.clone());
        denied.deny(rate.clone());
        denied.deny(stats.clone());
        assert!(!viewer.visible());
        assert_eq!(horizon.preferred(), Some(8000));
        drop(denied);
        let mut timing = open(&["stream.horizon"])?;
        timing.deny(json!({"op":"horizon","horizon_us":21000}));
        assert_eq!(timing.ok(range)["accepted"], true);
        assert_eq!(horizon.preferred(), Some(12000));
        timing.deny(stats.clone());
        drop(timing);
        assert_eq!(horizon.preferred(), Some(8000));
        let mut update = open(&["stream.settings"])?;
        update.ok(stats);
        assert!(viewer.visible());
        update.deny(rate.clone());
        drop(update);
        let mut limited = open(&["stream.settings", "stream.reconnect"])?;
        for bad in [10000, 15500, 35000, 40000] {
            limited.deny(json!({"op":"rate","kbps":bad}));
        }
        limited.ok(rate);
        limited.deny(json!({"op":"end"}));
        println!(
            "PASS stream controls sandbox={sandbox} settings denial and approval, rate step and limits, horizon restored on close"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_cooperative_input() -> Result<()> {
    use crate::viewer::{controller, navigation};
    let root = tempfile::tempdir()?;
    for sandbox in [false, true] {
        let viewer = Arc::new(Viewer::default());
        let mut input = Probe::open(
            &viewer,
            root.path(),
            PEER,
            &["controller.deadzone", "feedback.attenuate"],
            None,
            sandbox,
        )?;
        let mut pad = controller::Cursor::default();
        input.ok(json!({"op":"controller","deadzone":20,"rumble":40}));
        pad.refresh(&viewer.controllers);
        let (mut x, mut y, mut u, mut v) = (4_096, -2_048, i16::MIN, i16::MIN);
        pad.sticks(&mut x, &mut y, &mut u, &mut v);
        assert_eq!([x, y, u, v], [0, 0, i16::MIN, i16::MIN]);
        assert_eq!(pad.motors([0, u16::MAX]), [0, 26214]);
        input.hook.scope.answer("revoke");
        pad.refresh(&viewer.controllers);
        assert_eq!(pad.motors([0, u16::MAX]), [0, u16::MAX]);
        drop(input);
        let mut nav = Probe::open(
            &viewer,
            root.path(),
            PEER,
            &[
                "navigation.menu",
                "navigation.buttons",
                "navigation.capture",
            ],
            None,
            sandbox,
        )?;
        nav.snapshot();
        let mut cursor = navigation::Cursor::default();
        let panel = crate::desktop::Panel {
            name: ".probe".into(),
            image: super::super::image_digest(nav.hook.active.module()),
            focus: true,
            ..Default::default()
        };
        for mask in [0, 0x1000, 0x1100, 0] {
            assert_eq!(cursor.route(&viewer.navigation, true, None, Some(mask)), 0);
            assert!(!cursor.capture_pad);
        }
        let snapshot = nav.snapshot();
        let buttons = snapshot["menu_buttons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item[1].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(buttons, [0, 0x1000, 0x1100, 0]);
        assert_eq!(
            cursor.route(&viewer.navigation, true, Some(&panel), Some(0x4200)),
            0x4200
        );
        assert!(cursor.capture_pad);
        let wrong = crate::desktop::Panel {
            image: Some([1; 32]),
            ..panel.clone()
        };
        cursor.route(&viewer.navigation, true, Some(&wrong), Some(0));
        assert!(!cursor.capture_pad);
        assert!(nav.snapshot().get("menu_buttons").is_none());
        cursor.route(&viewer.navigation, true, Some(&panel), Some(0));
        assert!(cursor.capture_pad);
        cursor.route(&viewer.navigation, false, Some(&panel), Some(0));
        assert!(!cursor.capture_pad);
        nav.hook.scope.answer("revoke");
        assert_eq!(
            cursor.route(&viewer.navigation, true, Some(&panel), Some(0x4000)),
            0
        );
        assert!(!cursor.capture_pad);
        println!(
            "PASS controller and navigation sandbox={sandbox} scoped sticks and motors, edges, exact panel capture, focus loss and revoke"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_monochrome() -> Result<()> {
    let root = tempfile::tempdir()?;
    for sandbox in [false, true] {
        let viewer = Arc::new(Viewer::default());
        let mut peer = Probe::open(
            &viewer,
            root.path(),
            PEER,
            &["video.monochrome"],
            None,
            sandbox,
        )?;
        peer.snapshot();
        peer.ok(json!({"op":"monochrome","enabled":true}));
        let mode = Mode::parse("513x259x60").unwrap();
        for name in ["h264", "hevc-444", "hevc10", "av110-444-hdr"] {
            let profile = Profile::parse(name).unwrap();
            let mut frame = vec![17; profile.size(mode)];
            viewer.observe_picture(mode, profile, &frame);
            peer.deny(json!({"op":"frameinfo"}));
            assert!(peer.snapshot().get("picture").is_none());
            viewer.apply_picture_plan(mode, profile, &mut frame);
            let n = 513 * 259 * if profile.ten() { 2 } else { 1 };
            assert!(frame[..n].iter().all(|v| *v == 17));
            if profile.ten() {
                assert!(
                    frame[n..]
                        .chunks_exact(2)
                        .all(|v| v == 512u16.to_le_bytes())
                );
            } else {
                assert!(frame[n..].iter().all(|v| *v == 128));
            }
        }
        peer.hook.scope.answer("revoke");
        assert!(!viewer.picture_download_required());
        println!(
            "PASS monochrome sandbox={sandbox} 8-bit and 10-bit chroma, luma preserved, readback denied, revoke"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_navigation_pair() -> Result<()> {
    use crate::viewer::navigation;
    let root = tempfile::tempdir()?;
    let viewer = Arc::new(Viewer::default());
    let mut a = Probe::open(
        &viewer,
        root.path(),
        PEER,
        &[
            "navigation.menu",
            "navigation.buttons",
            "navigation.capture",
        ],
        None,
        true,
    )?;
    let mut b = Probe::open(
        &viewer,
        root.path(),
        "core.session-hooks.reader",
        &["navigation.menu", "navigation.buttons"],
        None,
        true,
    )?;
    assert!(!Arc::ptr_eq(
        &surface::channel(&a.hook),
        &surface::channel(&b.hook)
    ));
    assert_eq!(a.snapshot()["navigation"], json!([]));
    let second = b.snapshot();
    assert_eq!(
        second["navigation"],
        json!([]),
        "approved second hook lost its route: {second}"
    );
    let mut cursor = navigation::Cursor::default();
    for mask in [0, 0x1000, 0] {
        assert_eq!(cursor.route(&viewer.navigation, true, None, Some(mask)), 0);
    }
    for peer in [&mut a, &mut b] {
        let changes = peer.snapshot()["menu_buttons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item[1].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(changes, [0, 0x1000, 0]);
    }
    let panel = crate::desktop::Panel {
        name: ".probe".into(),
        image: super::super::image_digest(a.hook.active.module()),
        focus: true,
        ..Default::default()
    };
    cursor.route(&viewer.navigation, true, Some(&panel), Some(0));
    assert!(cursor.capture_pad);
    assert_eq!(
        cursor.route(&viewer.navigation, true, Some(&panel), Some(0x1100)),
        0x1100
    );
    assert_eq!(a.snapshot()["navigation"], json!(["select"]));
    let hidden = b.snapshot();
    assert!(hidden.get("menu_buttons").is_none());
    assert_eq!(hidden["navigation"], json!([]));
    a.hook.scope.answer("revoke");
    assert_eq!(
        cursor.route(&viewer.navigation, true, None, Some(0x1100)),
        0x1100
    );
    assert!(!cursor.capture_pad);
    cursor.route(&viewer.navigation, true, None, Some(0));
    assert_eq!(
        cursor.route(&viewer.navigation, true, None, Some(0x8010)),
        0x8010
    );
    assert_eq!(b.snapshot()["navigation"], json!(["open"]));
    println!(
        "PASS two independent navigation workers, focused delivery, held release, revoked owner and remaining chord"
    );
    Ok(())
}
