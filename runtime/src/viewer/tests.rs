use super::*;
fn scope(state: &Arc<Viewer>, grants: &[Grant]) -> Scope {
    let mut s = Scope::new(
        state.clone(),
        "core.session-hooks.test".into(),
        Some([0; 32]),
        grants.iter().copied().collect(),
        BTreeSet::new(),
        Arc::new(|| true),
    );
    s.launcher = Some(Arc::default());
    s.answer("hello 0123456789abcdef0123456789abcdef");
    s
}
const READ: &[u8] = br#"{"op":"snapshot"}"#;
const CHANGE: &[u8] = br#"{"op":"visibility","revision":0,"visible":true}"#;

#[test]
fn navigation_consent_ends_with_this_hook() {
    use std::sync::atomic::AtomicBool;
    let stop = Cancellation::default();
    let state = Arc::new(Viewer::default());
    let mut denied = scope(&state, &[Grant::Navigation]);
    assert!(denied.request(&stop, 1, READ).unwrap().is_none());
    denied.answer("1 deny");
    assert!(denied.complete(&stop).unwrap().1.is_none());
    assert!(denied.navigation.is_none());

    let mut menu = scope(&state, &[Grant::Navigation]);
    let current = Arc::new(AtomicBool::new(true));
    let alive = current.clone();
    menu.current = Arc::new(move || alive.load(Ordering::Acquire));
    assert!(menu.request(&stop, 2, READ).unwrap().is_none());
    menu.answer("1 allow");
    assert!(menu.complete(&stop).unwrap().1.is_some());
    let mut cursor = navigation::Cursor::default();
    let mut buttons = |mask| cursor.route(&state.navigation, true, None, Some(mask));
    assert_eq!(buttons(0), 0);
    assert_eq!(buttons(0x8010), 0x8010);
    assert_eq!(buttons(0), 0);
    current.store(false, Ordering::Release);
    assert_eq!(buttons(0x8010), 0);
    assert!(menu.navigation.as_ref().unwrap().read().is_none());
    assert!(menu.request(&stop, 3, READ).is_err());

    let mut next = scope(&state, &[Grant::Navigation]);
    assert!(next.request(&stop, 4, READ).unwrap().is_none());
    next.answer("1 allow");
    let bytes = next.complete(&stop).unwrap().1.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"version":1,"navigation":[]})
    );
}

#[test]
fn authority_and_revocation_are_per_hook_and_per_activation() {
    let stop = Cancellation::default();
    let viewer = Arc::new(Viewer::default());
    let mut menu = scope(&viewer, &[Grant::Read, Grant::Change]);
    let mut graphs = scope(&viewer, &[Grant::Read]);
    let mut denied = scope(&viewer, &[]);
    assert!(denied.request(&stop, 1, READ).is_err());
    assert!(menu.request(&stop, 2, CHANGE).is_err());
    assert_eq!(menu.request(&stop, 3, READ).unwrap(), None);
    menu.answer("98 allow");
    assert!(menu.complete(&stop).is_none());
    menu.answer("1 allow");
    let (_, body) = menu.complete(&stop).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body.unwrap()).unwrap()["visible"],
        false
    );
    assert!(menu.request(&stop, 4, CHANGE).unwrap().is_some());
    assert!(viewer.visible());
    viewer.toggle(); // active keyboard
    viewer.toggle(); // active primary pad
    assert!(viewer.visible());
    assert!(menu.request(&stop, 5, CHANGE).is_err()); // stale even after ABA
    assert!(graphs.request(&stop, 6, READ).unwrap().is_none());
    graphs.answer("1 allow");
    assert!(graphs.complete(&stop).unwrap().1.is_some());
    assert!(graphs.request(&stop, 7, CHANGE).is_err());
    menu.answer("revoke");
    assert!(menu.request(&stop, 8, READ).is_err());
    assert!(menu.snapshot().is_err()); // revoked before a delayed data release
    assert!(graphs.request(&stop, 9, READ).is_ok());
    let mut other = scope(&Arc::default(), &[Grant::Read]);
    assert!(other.request(&stop, 10, READ).unwrap().is_none());
    other.answer("1 deny");
    assert!(other.complete(&stop).unwrap().1.is_none());
    assert!(other.request(&stop, 11, READ).is_err());
}

#[test]
fn stream_profile_is_opt_in_and_bound_to_the_current_connection() {
    let v = Arc::new(Viewer::default());
    let mut menu = scope(&v, &[Grant::StreamRead]);
    let mut graph = scope(&v, &[Grant::Read]);
    let read = |s: &mut Scope| serde_json::from_slice::<Value>(&s.snapshot().unwrap()).unwrap();
    assert!(read(&mut menu).get("profile").is_none());
    v.profile(23500, true, None);
    assert_eq!(
        read(&mut menu),
        json!({"version":1,"profile":{"kbps":23500,"vsync":true,"vrr":false}})
    );
    assert!(read(&mut graph).get("profile").is_none());
    let mut fresh = scope(&Arc::default(), &[Grant::StreamRead]);
    assert!(read(&mut fresh).get("profile").is_none());
}

#[test]
fn metrics_are_bounded_optional_and_independently_authorized() {
    let v = Arc::new(Viewer::default());
    let mut graph = scope(&v, &[Grant::Read, Grant::Pacing, Grant::Audio]);
    let mut meter = scope(&v, &[Grant::Audio]);
    let read = |s: &mut Scope| serde_json::from_slice::<Value>(&s.snapshot().unwrap()).unwrap();
    v.audio(AudioMetrics::default());
    v.pacing(PacingDetail {
        submitted_us: 1,
        flags: 1024,
        ..Default::default()
    });
    assert_eq!(
        read(&mut graph),
        json!({"version":1,"visible":false,"revision":0})
    );
    for i in 1..=42 {
        v.audio(AudioMetrics {
            sequence: i,
            buffered_us: 12500,
            request_us: 5000,
            underruns: 3,
            ..Default::default()
        });
        v.pacing(PacingDetail {
            id: i.into(),
            submitted_us: 42,
            queue_us: 3500,
            correction_us: -450,
            ..Default::default()
        });
    }
    let body = read(&mut graph);
    assert_eq!(body["audio"].as_array().unwrap().len(), WINDOW);
    assert_eq!(body["audio"][0]["sequence"], 11);
    assert_eq!(body["pacing"][31]["correction_us"], -450);
    assert!(read(&mut graph).get("audio").is_none()); // independent cursors
    let sound = read(&mut meter);
    assert!(sound.get("visible").is_none() && sound.get("pacing").is_none());
    assert_eq!(sound["audio"][31]["underruns"], 3);
    let mut new = scope(&Arc::default(), &[Grant::Audio]);
    assert_eq!(read(&mut new), json!({"version":1}));
}

#[test]
fn settings_and_sensitive_actions_need_separate_approval_at_effect_time() {
    let stop = Cancellation::default();
    let state = Arc::new(Viewer::default());
    let mut speaker = scope(&state, &[Grant::Settings, Grant::Disconnect]);
    for bad in [
        r#"{"op":"end"}"#,
        r#"{"op":"disconnect","endpoint":"other"}"#,
        r#"{"op":"reconnect","patch":{"video":{"kbps":20000}}}"#,
        r#"{"op":"settings","patch":{"vrr":"1,99ms,9950,120,500,1"}}"#,
    ] {
        assert!(speaker.request(&stop, 1, bad.as_bytes()).is_err());
    }
    let change = br#"{"op":"settings","patch":{"video":{"stats":true}}}"#;
    assert!(speaker.request(&stop, 2, change).unwrap().is_none());
    speaker.answer("1 allow");
    assert!(speaker.complete(&stop).is_none());
    assert!(!state.visible());
    speaker.answer("1 applied");
    assert!(speaker.complete(&stop).unwrap().1.is_some());
    assert!(state.visible());
    let mut end = scope(&state, &[Grant::End]);
    assert!(end.request(&stop, 3, br#"{"op":"end"}"#).unwrap().is_none());
    end.answer("1 allow");
    end.answer("revoke");
    assert!(end.complete(&stop).unwrap().1.is_none());
    let mut local = scope(&state, &[Grant::Disconnect]);
    assert!(
        local
            .request(&stop, 4, br#"{"op":"disconnect"}"#)
            .unwrap()
            .is_none()
    );
    local.answer("1 allow");
    stop.stop();
    assert!(local.complete(&stop).unwrap().1.is_none());
}
