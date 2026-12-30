use super::*;
use crate::viewer::{Cancellation, Grant, Scope, Viewer, launcher::Launcher};
use serde_json::{Value, json};
use std::time::Duration;

const READ: &[u8] = br#"{"op":"snapshot"}"#;
const LIMITS: &[u8] = br#"{"op":"controller","deadzone":10,"rumble":40}"#;

fn scope(viewer: &Arc<Viewer>, grants: &[Grant], active: &Arc<AtomicBool>) -> Scope {
    let live = active.clone();
    let mut scope = Scope::new(
        viewer.clone(),
        "core.session-hooks.trim".into(),
        Some([3; 32]),
        grants.iter().copied().collect(),
        Default::default(),
        Arc::new(move || live.load(Ordering::Acquire)),
    );
    scope.launcher = Some(Arc::new(Launcher::default()));
    scope.answer("hello 0123456789abcdef0123456789abcdef");
    scope
}

fn approve(scope: &mut Scope, request: &[u8], decision: &str) -> Option<Value> {
    approve_ticket(scope, request, decision, 1)
}

fn approve_ticket(scope: &mut Scope, request: &[u8], decision: &str, ticket: u64) -> Option<Value> {
    let stop = Cancellation::default();
    assert_eq!(scope.request(&stop, 12, request).unwrap(), None);
    scope.answer(&format!("{ticket} {decision}"));
    let (tag, body) = scope.complete(&stop).unwrap();
    assert_eq!(tag, 12);
    body.map(|bytes| serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn declaration_and_exact_user_approval_are_both_required() {
    let viewer = Arc::new(Viewer::default());
    let stop = Cancellation::default();
    let alive = Arc::new(AtomicBool::new(true));
    for grants in [
        vec![],
        vec![Grant::FeedbackAttenuate],
        vec![Grant::ControllerDeadzone],
        vec![Grant::ControllerActivity],
    ] {
        let mut hook = scope(&viewer, &grants, &alive);
        assert!(hook.request(&stop, 1, LIMITS).is_err());
        if grants.contains(&Grant::ControllerActivity) {
            assert_eq!(approve(&mut hook, READ, "deny"), None);
        } else {
            assert!(hook.request(&stop, 1, READ).is_err());
        }
        assert!(hook.controller.is_none());
    }
    let grants = [Grant::ControllerDeadzone, Grant::FeedbackAttenuate];
    let mut hook = scope(&viewer, &grants, &alive);
    assert_eq!(approve(&mut hook, LIMITS, "deny"), None);
    assert!(hook.controller.is_none());
    let mut pending = scope(&viewer, &grants, &alive);
    assert!(pending.request(&stop, 1, LIMITS).unwrap().is_none());
    pending.answer("1 allow");
    alive.store(false, Ordering::Release);
    assert!(pending.complete(&stop).unwrap().1.is_none());
    assert!(pending.controller.is_none());
}

#[test]
fn independent_limits_only_remove_motion_and_withdraw_on_retirement() {
    let viewer = Arc::new(Viewer::default());
    let mut cursor = Cursor::default();
    let first = Arc::new(AtomicBool::new(true));
    let second = Arc::new(AtomicBool::new(true));
    let grants = [Grant::ControllerDeadzone, Grant::FeedbackAttenuate];
    let mut a = scope(&viewer, &grants, &first);
    let mut b = scope(&viewer, &grants, &second);
    assert!(approve(&mut a, LIMITS, "allow").is_some());
    assert!(
        approve(
            &mut b,
            br#"{"op":"controller","deadzone":20,"rumble":70}"#,
            "allow"
        )
        .is_some()
    );
    cursor.refresh(&viewer.controllers);
    let apply = || {
        let [mut x, mut y, mut u, mut v] = [4096, -2048, i16::MIN, i16::MIN];
        cursor.sticks(&mut x, &mut y, &mut u, &mut v);
        assert_eq!([u, v], [i16::MIN; 2]);
        cursor.observe(Some([x, y, u, v]));
        ([x, y], cursor.motors([0, u16::MAX]))
    };
    assert_eq!(apply(), ([0, 0], [0, 26214]));
    assert_eq!(a.controller.as_ref().unwrap().read(), None);
    assert_eq!(b.controller.as_ref().unwrap().read(), None);
    first.store(false, Ordering::Release);
    assert_eq!(apply(), ([0, 0], [0, 45874]));
    b.answer("revoke");
    assert_eq!(apply(), ([4096, -2048], [0, u16::MAX]));
    let mut next = scope(&viewer, &[Grant::FeedbackAttenuate], &second);
    assert!(approve(&mut next, br#"{"op":"controller","rumble":0}"#, "allow").is_some());
    cursor.refresh(&viewer.controllers);
    assert_eq!(cursor.motors([1, 500]), [0; 2]);
    drop(next);
    assert_eq!(cursor.motors([1, 500]), [1, 500]);
}

#[test]
fn observed_activity_has_no_direction_history_or_cross_session_access() {
    let viewer = Arc::new(Viewer::default());
    let mut cursor = Cursor::default();
    let current = Arc::new(AtomicBool::new(true));
    let mut a = scope(&viewer, &[Grant::ControllerActivity], &current);
    let mut b = scope(&viewer, &[Grant::ControllerActivity], &current);
    assert_eq!(approve(&mut a, READ, "allow"), Some(json!({"version":1})));
    cursor.refresh(&viewer.controllers);
    cursor.observe(Some([i16::MIN, i16::MIN, 4096, -2048]));
    assert_eq!(approve(&mut b, READ, "allow"), Some(json!({"version":1})));
    let snapshot = |s: &mut Scope| serde_json::from_slice::<Value>(&s.snapshot().unwrap()).unwrap();
    assert_eq!(
        snapshot(&mut a),
        json!({"version":1,"controller":{"left":100,"right":15}})
    );
    assert_eq!(snapshot(&mut a), json!({"version":1}));
    cursor.refresh(&viewer.controllers);
    cursor.observe(Some([-12000, 12000, 0, 0]));
    cursor.observe(None);
    assert_eq!(snapshot(&mut a), json!({"version":1}));
    assert_eq!(snapshot(&mut b), json!({"version":1}));
    cursor.refresh(&Bus::default());
    cursor.observe(Some([32767; 4]));
    assert_eq!(snapshot(&mut b), json!({"version":1}));
    cursor.refresh(&viewer.controllers);
    cursor.observe(Some([i16::MIN; 4]));
    current.store(false, Ordering::Release);
    assert!(a.snapshot().is_err());
    assert!(b.snapshot().is_err());
    let expired = Lease {
        generation: fields::generation(),
        current: Arc::new(|| true),
        revoked: Arc::new(AtomicBool::new(false)),
        start: Instant::now() - Duration::from_millis(FRESH_MS + 1),
        players: Default::default(),
    };
    expired.watch();
    expired.players[0]
        .latest
        .store((1 << 16) | 0x1234, Ordering::Release);
    assert_eq!(expired.read(), None);
}

#[test]
fn player_controls_require_separate_approval_and_stay_on_the_selected_slot() {
    let viewer = Arc::new(Viewer::default());
    let active = Arc::new(AtomicBool::new(true));
    let grants = [
        Grant::ControllerPlayers,
        Grant::ControllerDeadzone,
        Grant::FeedbackAttenuate,
    ];
    let mut hook = scope(&viewer, &grants, &active);
    assert_eq!(
        approve(&mut hook, READ, "allow"),
        Some(json!({"version":1}))
    );
    assert!(
        approve_ticket(
            &mut hook,
            br#"{"op":"player","player":2,"observe":true,"deadzone":25,"rumble":40}"#,
            "allow",
            2
        )
        .is_some()
    );
    assert!(
        hook.request(
            &Cancellation::default(),
            13,
            br#"{"op":"player","player":2,"observe":true}"#
        )
        .is_err()
    );
    let mut unconsented = scope(&viewer, &grants, &active);
    assert!(
        unconsented
            .request(
                &Cancellation::default(),
                14,
                br#"{"op":"player","player":2,"observe":true}"#
            )
            .is_err()
    );
    let mut denied = scope(&viewer, &[Grant::ControllerPlayers], &active);
    assert!(
        denied
            .request(
                &Cancellation::default(),
                3,
                br#"{"op":"player","player":2,"observe":true,"deadzone":10}"#
            )
            .is_err()
    );
    let mut cursor = Cursor::default();
    cursor.refresh(&viewer.controllers);
    cursor.observe_players(|slot| match slot {
        0 => Some([32767, 0, 32767, 0]),
        1 => Some([0, 0, 16384, 0]),
        _ => None,
    });
    let snapshot: Value = serde_json::from_slice(&hook.snapshot().unwrap()).unwrap();
    assert_eq!(snapshot["players"], json!([[2, {"left":0,"right":50}]]));
    let (mut p1lx, mut p1ly, mut p1rx, mut p1ry) = (8191, 0, 0, 0);
    let (mut p2lx, mut p2ly, mut p2rx, mut p2ry) = (8191, 0, 0, 0);
    cursor.sticks_at(0, &mut p1lx, &mut p1ly, &mut p1rx, &mut p1ry);
    cursor.sticks_at(1, &mut p2lx, &mut p2ly, &mut p2rx, &mut p2ry);
    assert_eq!((p1lx, p1ly, p1rx, p1ry), (8191, 0, 0, 0));
    assert_eq!((p2lx, p2ly, p2rx, p2ry), (0, 0, 0, 0));
    assert_eq!(cursor.motors_at(0, [1000, 1000]), [1000, 1000]);
    assert_eq!(cursor.motors_at(1, [1000, 1000]), [400, 400]);
    active.store(false, Ordering::Release);
    assert!(hook.snapshot().is_err());
}

#[test]
fn contended_registration_never_transfers_a_previous_playback() {
    let a = Bus::default();
    let b = Bus::default();
    let mut cursor = Cursor::default();
    let grant = |bus: &Bus| bus.grant(Arc::default(), Arc::new(|| true)).unwrap();
    let first = grant(&a);
    let other = grant(&b);
    first.watch();
    other.watch();
    cursor.refresh(&a);
    cursor.observe(Some([0; 4]));
    assert!(first.read().is_some());
    let _busy = b.leases.lock().unwrap();
    cursor.refresh(&b);
    cursor.observe(Some([i16::MAX; 4]));
    assert!(first.read().is_none());
    assert!(other.read().is_none());
}

#[test]
#[ignore = "optional controller contribution cost on this machine"]
fn controller_lease_processing_cost() {
    use std::hint::black_box;
    for n in [0, 1, 4, MAX_HOOKS] {
        let bus = Bus::default();
        let mut cursor = Cursor::default();
        let mut registered = Vec::new();
        for _ in 0..n {
            let lease = bus.grant(Arc::default(), Arc::new(|| true)).unwrap();
            lease.watch();
            assert!(lease.set(Some(10), Some(40)));
            registered.push(lease);
        }
        if n == MAX_HOOKS {
            assert!(bus.grant(Arc::default(), Arc::new(|| true)).is_none());
        }
        let mut times = Vec::with_capacity(4096);
        for index in 0..4128 {
            let start = Instant::now();
            cursor.refresh(&bus);
            let mut values = black_box([1638, 0, 16384, 0]);
            cursor.observe(Some(values));
            let [x, y, u, v] = &mut values;
            cursor.sticks(x, y, u, v);
            let motors = cursor.motors(black_box([1000, 2000]));
            let duration = start.elapsed().as_nanos();
            assert_eq!(values[0], if n == 0 { 1638 } else { 0 });
            assert_eq!(motors[0], if n == 0 { 1000 } else { 400 });
            if index >= 32 {
                times.push(duration);
            }
        }
        times.sort_unstable();
        println!(
            "controller contribution hooks={n} cursor_bytes={} registry_bytes={} lease_bytes={} cycles={} p50_ns={} p95_ns={} p99_ns={}",
            size_of::<Cursor>(),
            size_of::<Bus>(),
            size_of::<Lease>(),
            times.len(),
            times[times.len() / 2],
            times[times.len() * 95 / 100],
            times[times.len() * 99 / 100]
        );
    }
}
