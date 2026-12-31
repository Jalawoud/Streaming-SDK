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
fn protected_menu_needs_a_distinct_answer_and_shares_only_semantic_events() {
    let stop = Cancellation::default();
    let panel = crate::desktop::Panel {
        name: ".test".into(),
        focus: true,
        image: Some([0; 32]),
        ..Default::default()
    };
    for (answer, protect) in [("1 allow", false), ("1 allow-focus", true)] {
        let state = Arc::new(Viewer::default());
        let mut menu = scope(&state, &[Grant::Navigation]);
        assert!(menu.request(&stop, 1, READ).unwrap().is_none());
        menu.answer(answer);
        assert!(menu.complete(&stop).unwrap().1.is_some());
        let mut cursor = navigation::Cursor::default();
        cursor.route(&state.navigation, true, None, Some(0));
        assert_eq!(
            cursor.route(&state.navigation, true, None, Some(0x8010)),
            0x8010
        );
        assert!(!cursor.capture_pad);
        let mut read = || serde_json::from_slice::<Value>(&menu.snapshot().unwrap()).unwrap();
        assert_eq!(read(), json!({"version":1,"navigation":["open"]}));
        // No phantom Back while the opening chord is still held.
        for mask in [0x8010, 0, 0x0400, 0] {
            cursor.route(&state.navigation, true, Some(&panel), Some(mask));
            assert_eq!(cursor.capture_pad, protect);
        }
        assert_eq!(read(), json!({"version":1,"navigation":[]}));
        for mask in [0x8010, 0x8010, 0] {
            cursor.route(&state.navigation, true, Some(&panel), Some(mask));
        }
        let expected = if protect { vec!["back"] } else { vec![] };
        assert_eq!(read(), json!({"version":1,"navigation":expected}));
        let other = crate::desktop::Panel {
            image: Some([1; 32]),
            ..panel.clone()
        };
        cursor.route(&state.navigation, true, Some(&other), Some(0x4000));
        assert!(!cursor.capture_pad);
        cursor.route(&state.navigation, false, Some(&panel), Some(0x4000));
        assert!(!cursor.capture_pad);
        menu.answer("revoke");
        cursor.route(&state.navigation, true, Some(&panel), Some(0x4000));
        assert!(!cursor.capture_pad);
    }
    for grants in [
        vec![Grant::Read],
        vec![Grant::Navigation, Grant::NavigationButtons],
        vec![Grant::Navigation, Grant::NavigationCapture],
    ] {
        for answer in ["1 allow-focus", "1 allow-controllers"] {
            let state = Arc::new(Viewer::default());
            let mut menu = scope(&state, &grants);
            assert!(menu.request(&stop, 1, READ).unwrap().is_none());
            menu.answer(answer);
            assert!(menu.complete(&stop).unwrap().1.is_none());
            assert!(menu.navigation.is_none());
        }
    }
}

#[test]
fn shared_navigation_needs_its_own_receipt_and_sends_only_actions() {
    let stop = Cancellation::default();
    let panel = crate::desktop::Panel {
        name: ".test".into(),
        focus: true,
        image: Some([0; 32]),
        ..Default::default()
    };
    for answer in ["1 allow", "1 allow-focus", "1 allow-controllers"] {
        let all = answer.ends_with("controllers");
        let state = Arc::new(Viewer::default());
        let mut menu = scope(&state, &[Grant::Navigation]);
        assert!(menu.request(&stop, 1, READ).unwrap().is_none());
        menu.answer(answer);
        assert!(menu.complete(&stop).unwrap().1.is_some());
        let mut cursor = navigation::Cursor::default();
        let mut pads = [Some((0, 0)); 16];
        let read =
            |menu: &mut Scope| serde_json::from_slice::<Value>(&menu.snapshot().unwrap()).unwrap();
        cursor.route_pads(&state.navigation, true, None, &pads, None);
        // Combining the two buttons across pads must never open a menu.
        pads[1] = Some((0x10, 0));
        pads[15] = Some((0x8000, 0));
        assert_eq!(
            cursor.route_pads(&state.navigation, true, None, &pads, None),
            [0; 16]
        );
        assert_eq!(read(&mut menu), json!({"version":1,"navigation":[]}));
        pads[15] = Some((0x8010, 0));
        let mask = cursor.route_pads(&state.navigation, true, None, &pads, None);
        assert_eq!(mask[15], if all { 0x8010 } else { 0 });
        assert_eq!(mask[1], 0);
        let opened = if all { vec!["open"] } else { vec![] };
        assert_eq!(read(&mut menu), json!({"version":1,"navigation":opened}));
        cursor.route_pads(&state.navigation, true, Some(&panel), &pads, None);
        assert_eq!(cursor.capture_all, all);
        assert_eq!(cursor.capture_pad, answer != "1 allow");
        pads[1] = Some((0x4000, 25000));
        pads[15] = Some((0x1000, 0));
        cursor.route_pads(&state.navigation, true, Some(&panel), &pads, None);
        let expected = if all { vec!["up", "select"] } else { vec![] };
        assert_eq!(read(&mut menu), json!({"version":1,"navigation":expected}));
        let held = cursor.route_pads(&state.navigation, true, None, &pads, None);
        assert!(!cursor.capture_all && !cursor.capture_pad);
        assert_eq!(held[1], if all { 0x4000 } else { 0 });
        assert_eq!(held[15], if all { 0x1000 } else { 0 });
        pads[15] = None;
        pads[1] = Some((0, 0));
        assert_eq!(
            cursor.route_pads(&state.navigation, true, None, &pads, None),
            [0; 16]
        );
        // A hotplug with a held opener and a return from the background
        // both require new edges. An unpolled or revoked menu loses capture.
        pads[15] = Some((0x8010, 0));
        cursor.route_pads(&state.navigation, true, None, &pads, None);
        cursor.route_pads(&state.navigation, false, Some(&panel), &pads, None);
        assert!(!cursor.capture_all && !cursor.capture_pad);
        cursor.route_pads(&state.navigation, true, Some(&panel), &pads, None);
        assert_eq!(read(&mut menu), json!({"version":1,"navigation":[]}));
        menu.answer("revoke");
        cursor.route_pads(&state.navigation, true, Some(&panel), &pads, None);
        assert!(!cursor.capture_all && !cursor.capture_pad);
    }
}

#[test]
fn protected_focus_stays_with_the_approved_menu_across_subscribers() {
    let state = Arc::new(Viewer::default());
    let stop = Cancellation::default();
    let mut a = scope(&state, &[Grant::Navigation]);
    let mut b = scope(&state, &[Grant::Navigation]);
    b.id = "core.session-hooks.other".into();
    b.digest = Some([1; 32]);
    for (menu, answer) in [(&mut a, "1 allow-focus"), (&mut b, "1 allow")] {
        assert!(menu.request(&stop, 1, READ).unwrap().is_none());
        menu.answer(answer);
        assert!(menu.complete(&stop).unwrap().1.is_some());
    }
    let first = crate::desktop::Panel {
        name: ".test".into(),
        focus: true,
        image: a.digest,
        ..Default::default()
    };
    let next = crate::desktop::Panel {
        name: ".other".into(),
        image: b.digest,
        ..first.clone()
    };
    let mut cursor = navigation::Cursor::default();
    for (owner, protect) in [(&first, true), (&next, false), (&first, true)] {
        cursor.route(&state.navigation, true, Some(owner), Some(0));
        cursor.route(&state.navigation, true, Some(owner), Some(0x8010));
        assert_eq!(cursor.capture_pad, protect);
        let actions = if protect { vec!["back"] } else { vec![] };
        let read = |s: &mut Scope| serde_json::from_slice::<Value>(&s.snapshot().unwrap()).unwrap();
        assert_eq!(read(&mut a), json!({"version":1,"navigation":actions}));
        assert_eq!(read(&mut b), json!({"version":1,"navigation":[]}));
    }
}

#[test]
fn menu_buttons_preserve_taps_and_capture_only_the_owning_panel() {
    let stop = Cancellation::default();
    let state = Arc::new(Viewer::default());
    let mut menu = scope(
        &state,
        &[
            Grant::Navigation,
            Grant::NavigationButtons,
            Grant::NavigationCapture,
        ],
    );
    assert!(menu.request(&stop, 1, READ).unwrap().is_none());
    menu.answer("1 allow");
    assert!(menu.complete(&stop).unwrap().1.is_some());
    let mut cursor = navigation::Cursor::default();
    let panel = crate::desktop::Panel {
        name: ".test".into(),
        focus: true,
        image: Some([0; 32]),
        ..Default::default()
    };
    for mask in [0, 0x1000, 0x1100, 0] {
        assert_eq!(cursor.route(&state.navigation, true, None, Some(mask)), 0);
        assert!(!cursor.capture_pad);
    }
    let snapshot = serde_json::from_slice::<Value>(&menu.snapshot().unwrap()).unwrap();
    let buttons: Vec<_> = snapshot["menu_buttons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| pair[1].as_u64().unwrap())
        .collect();
    assert_eq!(buttons, [0, 0x1000, 0x1100, 0]);
    assert_eq!(
        cursor.route(&state.navigation, true, Some(&panel), Some(0x4200)),
        0x4200
    );
    assert!(cursor.capture_pad);
    let wrong = crate::desktop::Panel {
        image: Some([1; 32]),
        ..panel.clone()
    };
    assert_eq!(
        cursor.route(&state.navigation, true, Some(&wrong), Some(0x4000)),
        0x4000
    );
    assert!(!cursor.capture_pad);
    assert!(
        serde_json::from_slice::<Value>(&menu.snapshot().unwrap())
            .unwrap()
            .get("menu_buttons")
            .is_none()
    );
    cursor.route(&state.navigation, true, Some(&panel), Some(0));
    assert!(cursor.capture_pad);
    cursor.route(&state.navigation, false, Some(&panel), Some(0));
    assert!(!cursor.capture_pad);
    menu.answer("revoke");
    assert_eq!(
        cursor.route(&state.navigation, true, Some(&panel), Some(0x4000)),
        0
    );
    assert!(!cursor.capture_pad);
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

#[test]
fn horizon_updates_require_range_grant_and_current_local_approval() {
    let stop = Cancellation::default();
    let state = Arc::new(Viewer::default());
    let horizon = Arc::new(limits::Horizon::new(2_000, 20_000, Some(8_000)).unwrap());
    state.install_horizon(horizon.clone()).unwrap();
    let update = br#"{"op":"horizon","horizon_us":12000}"#;

    let mut undeclared = scope(&state, &[]);
    assert!(undeclared.request(&stop, 1, update).is_err());
    assert_eq!(horizon.preferred(), Some(8_000));

    let active = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut stale_activation = scope(&state, &[Grant::Horizon]);
    let current = active.clone();
    stale_activation.current = Arc::new(move || current.load(Ordering::Acquire));
    assert!(
        stale_activation
            .request(&stop, 6, update)
            .unwrap()
            .is_none()
    );
    stale_activation.answer("1 allow");
    assert!(stale_activation.complete(&stop).is_none());
    active.store(false, Ordering::Release);
    stale_activation.answer("1 applied");
    assert!(stale_activation.complete(&stop).unwrap().1.is_none());
    assert_eq!(horizon.preferred(), Some(8_000));
    let mut outside = scope(&state, &[Grant::Horizon]);
    assert!(
        outside
            .request(&stop, 2, br#"{"op":"horizon","horizon_us":21000}"#)
            .is_err()
    );
    assert_eq!(horizon.preferred(), Some(8_000));

    let mut pending = scope(&state, &[Grant::Horizon]);
    assert!(pending.request(&stop, 3, update).unwrap().is_none());
    pending.answer("1 allow");
    assert!(pending.complete(&stop).is_none());
    pending.answer("1 applied");
    assert_eq!(
        pending.complete(&stop).unwrap().1.unwrap(),
        br#"{"version":1,"accepted":true}"#
    );
    assert_eq!(horizon.preferred(), Some(12_000));

    let mut competing = scope(&state, &[Grant::Horizon]);
    assert!(
        competing
            .request(&stop, 4, br#"{"op":"horizon","horizon_us":16000}"#)
            .unwrap()
            .is_none()
    );
    competing.answer("1 allow");
    assert!(competing.complete(&stop).is_none());
    competing.answer("1 applied");
    assert!(competing.complete(&stop).unwrap().1.is_some());
    assert_eq!(horizon.preferred(), Some(16_000));
    drop(pending); // A superseded lease cannot restore over the newer owner.
    assert_eq!(horizon.preferred(), Some(16_000));
    competing.answer("revoke");
    assert!(competing.complete(&stop).is_none());
    assert_eq!(horizon.preferred(), Some(8_000));

    let other = Arc::new(Viewer::default());
    let mut stale = scope(&other, &[Grant::Horizon]);
    assert!(stale.request(&stop, 5, update).is_err());
}

#[test]
fn rate_revisions_require_confirmed_reconnect_within_every_transport_limit() {
    let state = Arc::new(Viewer::default());
    state.profile(40_000, true, None);
    let stop = Cancellation::default();
    let rate = br#"{"op":"rate","kbps":20000}"#;
    let mut hook = scope(&state, &[Grant::Settings, Grant::Reconnect]);
    assert!(hook.request(&stop, 1, rate).is_err());
    state.install_rate(15_000, 30_000, 5000).unwrap();
    for grants in [vec![Grant::Settings], vec![Grant::Reconnect]] {
        assert!(scope(&state, &grants).request(&stop, 1, rate).is_err());
    }
    for bad in [10_000, 15_500, 35_000, 40_000] {
        assert!(
            hook.request(
                &stop,
                1,
                format!(r#"{{"op":"rate","kbps":{bad}}}"#).as_bytes()
            )
            .is_err()
        );
    }
    assert_eq!(
        state.rate_patch(20_000).unwrap(),
        json!({"op":"reconnect","patch":{"video":{"kbps":20000}}})
    );
    assert!(hook.request(&stop, 2, rate).unwrap().is_none());
    hook.answer("1 allow");
    assert!(hook.complete(&stop).is_none());
    hook.answer("1 applied");
    assert!(hook.complete(&stop).unwrap().1.is_some());
    assert_eq!(state.profile.get().unwrap()["kbps"], 40_000);
}

#[test]
fn settings_transfer_needs_a_fresh_second_ticket_before_the_first_snapshot() {
    let stop = Cancellation::default();
    let viewer = Arc::new(Viewer::default());
    for allow in [false, true] {
        let mut hook = scope(&viewer, &[Grant::FieldRead]).with_links(ViewerLinks {
            send: true,
            receive: false,
        });
        assert!(hook.request(&stop, 43, READ).unwrap().is_none());
        hook.answer("1 allow");
        assert!(hook.complete(&stop).is_none());
        assert!(hook.read.is_none());
        hook.answer("1 allow");
        assert!(hook.complete(&stop).is_none());
        hook.answer(if allow { "2 allow" } else { "2 deny" });
        let (tag, reply) = hook.complete(&stop).unwrap();
        assert_eq!(tag, 43);
        assert_eq!(reply.is_some(), allow);
        assert_eq!(hook.read, Some(allow));
    }
}

#[test]
fn encoded_units_require_consent_only_with_a_sender() {
    use std::sync::atomic::AtomicBool;
    let viewer = Arc::new(Viewer::default());
    let stop = Cancellation::default();
    for allow in [true, false] {
        let enabled = Arc::new(AtomicBool::new(false));
        let mut hook = scope(&viewer, &[]).with_links(ViewerLinks {
            send: true,
            receive: false,
        });
        hook.review_units(enabled.clone());
        assert!(hook.waiting() && !enabled.load(Ordering::Acquire));
        hook.answer(if allow { "1 allow" } else { "1 deny" });
        hook.poll_units(&stop);
        assert_eq!(enabled.load(Ordering::Acquire), allow);
        assert!(!hook.waiting());
        hook.answer("revoke");
        assert!(!hook.units_live(&stop));
    }
    let enabled = Arc::new(AtomicBool::new(false));
    let mut local = scope(&viewer, &[]);
    local.review_units(enabled.clone());
    assert!(enabled.load(Ordering::Acquire) && !local.waiting());
}

#[test]
fn navigation_capacity_and_duplicate_identity_return_denials_without_displacing_siblings() {
    let stop = Cancellation::default();
    let viewer = Arc::new(Viewer::default());
    let approve = |index: usize, expected: bool| {
        let mut hook = scope(&viewer, &[Grant::Navigation, Grant::NavigationButtons]);
        hook.id = format!("core.session-hooks.nav{index}");
        assert!(hook.request(&stop, 1, READ).unwrap().is_none());
        hook.answer("1 allow");
        let response = hook.complete(&stop).expect("review outcome").1;
        assert_eq!(response.is_some(), expected);
        assert_eq!(hook.navigation.is_some(), expected);
        assert_eq!(hook.read, Some(expected));
        hook
    };
    let mut hooks: Vec<_> = (0..16).map(|index| approve(index, true)).collect();
    let mut excess = approve(16, false);
    assert!(excess.request(&stop, 2, READ).is_err());
    let mut cursor = navigation::Cursor::default();
    let mut sample = |mask| cursor.route(&viewer.navigation, true, None, Some(mask));
    assert_eq!(sample(0), 0);
    assert_eq!(sample(0x8010), 0x8010);
    for hook in &hooks {
        assert_eq!(hook.navigation.as_ref().unwrap().read().unwrap(), ["open"]);
    }
    hooks[2].answer("revoke");
    let _duplicate = approve(3, false);
    hooks[2] = approve(16, true);
    assert_eq!(sample(0x8010), 0x8010);
    for hook in &hooks {
        assert!(hook.navigation.as_ref().unwrap().read().unwrap().is_empty());
    }
    assert_eq!(sample(0), 0);
    assert_eq!(sample(0x8010), 0x8010);
    for hook in &hooks {
        assert_eq!(hook.navigation.as_ref().unwrap().read().unwrap(), ["open"]);
    }
}
