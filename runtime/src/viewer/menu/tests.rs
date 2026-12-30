use super::*;

const PRODUCER: &[Grant] = &[Grant::MenuContribute, Grant::MenuAction];
const RENDERER: &[Grant] = &[Grant::MenuRead, Grant::MenuActivate];
const SNAPSHOT: &[u8] = br#"{"op":"snapshot"}"#;
const OFFER: &[u8] = br#"{"op":"contribute","id":"dot","label":"Toggle dot"}"#;
const HIDE: &[u8] = br#"{"op":"withdraw"}"#;

fn create(viewer: &Arc<Viewer>, name: &str, grants: &[Grant]) -> Scope {
    let mut scope = Scope::new(
        viewer.clone(),
        format!("core.session-hooks.{name}"),
        Some([7; 32]),
        grants.iter().copied().collect(),
        BTreeSet::new(),
        Arc::new(|| true),
    );
    scope.launcher = Some(Arc::default());
    scope.answer("hello 0123456789abcdef0123456789abcdef");
    scope
}

fn approved(viewer: &Arc<Viewer>, name: &str, grants: &[Grant]) -> Scope {
    let stop = Cancellation::default();
    let mut scope = create(viewer, name, grants);
    assert!(scope.request(&stop, 1, SNAPSHOT).unwrap().is_none());
    scope.answer("1 allow");
    assert!(scope.complete(&stop).unwrap().1.is_some());
    scope
}

fn surface_approved(viewer: &Arc<Viewer>, name: &str, surface: &str, grants: &[Grant]) -> Scope {
    let stop = Cancellation::default();
    let mut scope = create(viewer, name, grants).with_surface(Some(surface.to_owned()));
    assert!(scope.request(&stop, 1, SNAPSHOT).unwrap().is_none());
    scope.answer("1 allow");
    assert!(scope.complete(&stop).unwrap().1.is_some());
    scope
}

fn apply(scope: &mut Scope, request: &[u8]) -> Value {
    let bytes = scope
        .request(&Cancellation::default(), 2, request)
        .unwrap()
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn selection(row: &Value) -> Vec<u8> {
    assert!(
        row["revision"].is_string(),
        "row has no activation alias: {row}"
    );
    serde_json::to_vec(&json!({"op":"activate","revision":row["revision"]})).unwrap()
}

fn review(scope: &mut Scope, stop: &Cancellation, selected: &[u8]) {
    assert!(scope.request(stop, 3, selected).unwrap().is_none());
    assert!(scope.complete(stop).is_none());
}

#[test]
fn only_approved_renderers_can_request_a_current_qualified_row() {
    let stop = Cancellation::default();
    let viewer = Arc::default();
    let mut first = approved(&viewer, "first", PRODUCER);
    let mut second = approved(&viewer, "second", PRODUCER);
    assert_eq!(apply(&mut first, OFFER)["published"], true);
    assert_eq!(apply(&mut second, OFFER)["published"], true);
    let mut read = approved(&viewer, "read", &[Grant::MenuRead]);
    let rows = apply(&mut read, SNAPSHOT);
    assert_eq!(
        rows["menu"][0],
        json!({"owner":"core.session-hooks.first","label":"Toggle dot"})
    );
    assert_eq!(rows["menu"][1]["owner"], "core.session-hooks.second");
    let mut menu = approved(&viewer, "select", RENDERER);
    let before = selection(&apply(&mut menu, SNAPSHOT)["menu"][1]);
    assert_eq!(selection(&apply(&mut menu, SNAPSHOT)["menu"][1]), before);
    // An identical label and local ID are a different registration after
    // replacement. Renderer tokens cannot silently follow the replacement.
    apply(&mut second, OFFER);
    let selected = selection(&apply(&mut menu, SNAPSHOT)["menu"][1]);
    assert_ne!(before, selected);
    assert!(menu.request(&stop, 2, &before).is_err());
    assert!(read.request(&stop, 2, &selected).is_err());
    let mut other = approved(&viewer, "another", RENDERER);
    let own = selection(&apply(&mut other, SNAPSHOT)["menu"][1]);
    assert_ne!(own, selected);
    assert!(other.request(&stop, 2, &selected).is_err());

    // Use a fresh reviewer so stale-token rate limiting is still in force.
    let mut approved_menu = approved(&viewer, "select", RENDERER);
    let selected = selection(&apply(&mut approved_menu, SNAPSHOT)["menu"][1]);
    review(&mut approved_menu, &stop, &selected);
    assert_eq!(
        apply(&mut second, SNAPSHOT),
        json!({"version":1,"published":true})
    );
    approved_menu.answer("2 allow");
    let queued = approved_menu.complete(&stop).unwrap().1.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&queued).unwrap(),
        json!({"version":1,"queued":true})
    );
    assert!(
        approved_menu
            .menu_question(
                serde_json::from_slice::<Value>(&selected).unwrap()["revision"]
                    .as_str()
                    .unwrap()
            )
            .is_err()
    );
    assert!(
        apply(&mut menu, SNAPSHOT)["menu"][1]
            .get("revision")
            .is_none()
    );
    assert_eq!(
        apply(&mut first, SNAPSHOT),
        json!({"version":1,"published":true})
    );
    assert_eq!(
        apply(&mut second, SNAPSHOT),
        json!({"version":1,"published":true,"menu_action":"dot"})
    );
    assert!(apply(&mut second, SNAPSHOT).get("menu_action").is_none());
    assert_ne!(selection(&apply(&mut other, SNAPSHOT)["menu"][1]), own);
    assert!(!viewer.visible());
}

#[test]
fn named_surfaces_isolate_publications_and_reject_foreign_aliases() {
    let stop = Cancellation::default();
    let viewer = Arc::default();
    let mut tools = surface_approved(
        &viewer,
        "tools",
        "tools",
        &[Grant::SurfaceContribute, Grant::SurfaceAction],
    );
    let mut stats = surface_approved(
        &viewer,
        "stats",
        "stats",
        &[Grant::SurfaceContribute, Grant::SurfaceAction],
    );
    let mut legacy = approved(&viewer, "legacy", PRODUCER);
    apply(&mut tools, OFFER);
    apply(&mut stats, OFFER);
    apply(&mut legacy, OFFER);
    let mut tools_view = surface_approved(
        &viewer,
        "tools-view",
        "tools",
        &[Grant::SurfaceRead, Grant::SurfaceActivate],
    );
    let mut stats_view = surface_approved(
        &viewer,
        "stats-view",
        "stats",
        &[Grant::SurfaceRead, Grant::SurfaceActivate],
    );
    let mut legacy_view = approved(&viewer, "legacy-view", RENDERER);
    let tool_rows = apply(&mut tools_view, SNAPSHOT)["surfaces"]["tools"].clone();
    let stat_rows = apply(&mut stats_view, SNAPSHOT)["surfaces"]["stats"].clone();
    let legacy_rows = apply(&mut legacy_view, SNAPSHOT)["menu"].clone();
    // Reads alternate across partitions. None may erase or invalidate another.
    assert_eq!(
        apply(&mut tools_view, SNAPSHOT)["surfaces"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        apply(&mut stats_view, SNAPSHOT)["surfaces"]["stats"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        apply(&mut legacy_view, SNAPSHOT)["menu"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        apply(&mut tools_view, SNAPSHOT)["surfaces"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(tool_rows.as_array().unwrap().len(), 1);
    assert_eq!(stat_rows.as_array().unwrap().len(), 1);
    assert_eq!(legacy_rows.as_array().unwrap().len(), 1);
    assert_ne!(selection(&tool_rows[0]), selection(&stat_rows[0]));
    let tool_selection = selection(&tool_rows[0]);
    let stat_selection = selection(&stat_rows[0]);
    let legacy_selection = selection(&legacy_rows[0]);
    assert!(stats_view.request(&stop, 2, &tool_selection).is_err());
    assert!(legacy_view.request(&stop, 2, &tool_selection).is_err());
    assert!(
        tools_view
            .request(&stop, 2, &tool_selection)
            .unwrap()
            .is_none()
    );
    let revision = serde_json::from_slice::<Value>(&tool_selection).unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        tools_view.menu_question(&revision).unwrap()["surface"],
        "tools"
    );
    tools_view.answer("2 allow");
    assert!(tools_view.complete(&stop).unwrap().1.is_some());
    review(&mut stats_view, &stop, &stat_selection);
    stats_view.answer("2 allow");
    assert!(stats_view.complete(&stop).unwrap().1.is_some());
    review(&mut legacy_view, &stop, &legacy_selection);
    legacy_view.answer("2 allow");
    assert!(legacy_view.complete(&stop).unwrap().1.is_some());
    assert_eq!(apply(&mut tools, SNAPSHOT)["surface_action"], "dot");
    assert_eq!(apply(&mut stats, SNAPSHOT)["surface_action"], "dot");
    assert_eq!(apply(&mut legacy, SNAPSHOT)["menu_action"], "dot");
}

#[test]
fn a_stalled_reader_must_rediscover_the_row_before_requesting_review() {
    let viewer = Arc::default();
    let mut producer = approved(&viewer, "publisher", PRODUCER);
    apply(&mut producer, OFFER);
    let mut renderer = approved(&viewer, "renderer", RENDERER);
    let old = selection(&apply(&mut renderer, SNAPSHOT)["menu"][0]);
    renderer.menu_aliases[0].sampled -= LEASE;
    assert!(renderer.request(&Cancellation::default(), 1, &old).is_err());
    assert!(!renderer.waiting());
    let next = selection(&apply(&mut renderer, SNAPSHOT)["menu"][0]);
    assert_ne!(old, next);
    assert_eq!(next, selection(&apply(&mut renderer, SNAPSHOT)["menu"][0]));
}

#[test]
fn declarations_are_not_consent_and_display_is_not_an_action() {
    let stop = Cancellation::default();
    let viewer = Arc::default();
    let mut denied = create(&viewer, "declined", PRODUCER);
    assert!(denied.request(&stop, 1, OFFER).is_err());
    assert!(denied.request(&stop, 2, SNAPSHOT).unwrap().is_none());
    denied.answer("1 deny");
    assert!(denied.complete(&stop).unwrap().1.is_none());
    assert!(denied.request(&stop, 2, OFFER).is_err());
    let mut other = approved(&viewer, "stats", &[Grant::Read]);
    assert!(other.request(&stop, 2, OFFER).is_err());
    assert!(other.request(&stop, 2, HIDE).is_err());
    let mut display = approved(&viewer, "display", &[Grant::MenuContribute]);
    apply(&mut display, OFFER);
    let mut renderer = approved(&viewer, "renderer", RENDERER);
    assert_eq!(
        apply(&mut renderer, SNAPSHOT)["menu"][0],
        json!({"owner":"core.session-hooks.display","label":"Toggle dot"})
    );
    assert!(apply(&mut other, SNAPSHOT).get("menu").is_none());
    assert!(apply(&mut display, SNAPSHOT).get("menu").is_none());
    assert!(renderer.request(&stop, 3, br#"{"op":"end"}"#).is_err());
    assert!(
        renderer
            .request(&stop, 3, br#"{"op":"disconnect"}"#)
            .is_err()
    );
}

#[test]
fn withdrawal_replacement_stall_denial_and_retirement_cancel_delivery() {
    for scenario in [
        "withdraw", "replace", "expire", "decline", "producer", "renderer", "queued", "drop",
        "cancel", "timeout",
    ] {
        let stop = Arc::new(Cancellation::default());
        let viewer = Arc::default();
        let mut producer = approved(&viewer, "producer", PRODUCER);
        apply(&mut producer, OFFER);
        let mut renderer = approved(&viewer, "renderer", RENDERER).until(stop.clone());
        let selected = selection(&apply(&mut renderer, SNAPSHOT)["menu"][0]);
        review(&mut renderer, &stop, &selected);
        let authorized = matches!(scenario, "queued" | "drop" | "cancel" | "timeout");
        match scenario {
            "withdraw" => {
                apply(&mut producer, HIDE);
            }
            "replace" => {
                apply(&mut producer, OFFER);
            }
            "expire" => viewer.menu.lock().unwrap()[0].last -= LEASE,
            "producer" => producer.answer("revoke"),
            "renderer" => renderer.answer("revoke"),
            _ => {}
        }
        renderer.answer(if scenario == "decline" {
            "2 deny"
        } else {
            "2 allow"
        });
        assert_eq!(
            renderer.complete(&stop).unwrap().1.is_some(),
            authorized,
            "{scenario}"
        );
        match scenario {
            "queued" => renderer.answer("revoke"),
            "drop" => drop(renderer),
            "cancel" => stop.stop(),
            "timeout" => viewer.menu.lock().unwrap()[0].queued.as_mut().unwrap().0 -= LEASE,
            _ => {}
        }
        if scenario == "producer" {
            let mut other = approved(&viewer, "another", RENDERER);
            assert_eq!(apply(&mut other, SNAPSHOT)["menu"], json!([]));
        } else {
            let body = apply(&mut producer, SNAPSHOT);
            assert!(body.get("menu_action").is_none(), "{scenario}");
            assert_eq!(
                body["published"],
                !matches!(scenario, "withdraw" | "expire"),
                "{scenario}"
            );
        }
    }
}

#[test]
fn finite_registry_and_fresh_playback_never_reuse_an_alias() {
    let stop = Cancellation::default();
    let viewer = Arc::default();
    let mut owners = Vec::new();
    for index in 0..LIMIT {
        let mut owner = approved(&viewer, &format!("source{index}"), PRODUCER);
        apply(&mut owner, OFFER);
        owners.push(owner);
    }
    let mut overflow = approved(&viewer, "extra", PRODUCER);
    assert!(overflow.request(&stop, 1, OFFER).is_err());
    let mut menu = approved(&viewer, "menu", RENDERER);
    let snapshot = apply(&mut menu, SNAPSHOT);
    assert_eq!(snapshot["menu"].as_array().unwrap().len(), LIMIT);
    let old = selection(&snapshot["menu"][0]);
    drop(owners);
    apply(&mut overflow, OFFER);
    assert!(menu.request(&stop, 1, &old).is_err());
    let mut next = approved(&Arc::default(), "menu", RENDERER);
    assert_eq!(apply(&mut next, SNAPSHOT)["menu"], json!([]));
    assert!(next.request(&stop, 1, &old).is_err());
}

#[test]
fn batches_are_atomic_private_and_dispatch_one_reviewed_action_at_a_time() {
    let viewer = Arc::default();
    let stop = Cancellation::default();
    let mut producer = approved(&viewer, "publisher", PRODUCER);
    let mut read = approved(&viewer, "renderer", RENDERER);
    let offer = br#"{"op":"contributions","items":[["a","First"],["b","Second"]]}"#;
    assert!(read.request(&stop, 2, offer).is_err());
    assert_eq!(apply(&mut producer, offer)["published"], true);
    let original = apply(&mut read, SNAPSHOT);
    for bad in [
        r#"[]"#,
        r#"[["a","One"],["a","Two"]]"#,
        r#"[["a","One"],["b","One"]]"#,
        r#"[["a","Good"],["b","Bad\ntext"]]"#,
        r#"[["a","One"],["b","Two"],["c","Three"],["d","Four"],["e","Five"]]"#,
    ] {
        let msg = format!(r#"{{"op":"contributions","items":{bad}}}"#);
        assert!(producer.request(&stop, 2, msg.as_bytes()).is_err());
    }
    assert_eq!(apply(&mut read, SNAPSHOT), original);
    let mut other = approved(&viewer, "other", PRODUCER);
    let mut third = approved(&viewer, "third", PRODUCER);
    let four =
        br#"{"op":"contributions","items":[["a","One"],["b","Two"],["c","Three"],["d","Four"]]}"#;
    apply(&mut other, four);
    apply(&mut third, offer);
    assert!(producer.request(&stop, 2, four).is_err());
    let full = apply(&mut read, SNAPSHOT);
    assert_eq!(full["menu"].as_array().unwrap().len(), 8);
    assert_eq!(full["menu"][0], original["menu"][0]);
    let mut renderers = Vec::new();
    for i in [1, 0] {
        let mut renderer = approved(&viewer, &format!("reader{i}"), RENDERER);
        let selected = selection(&apply(&mut renderer, SNAPSHOT)["menu"][i]);
        review(&mut renderer, &stop, &selected);
        renderer.answer("2 allow");
        assert!(renderer.complete(&stop).unwrap().1.is_some());
        renderers.push(renderer);
    }
    assert_eq!(apply(&mut producer, SNAPSHOT)["menu_action"], "b");
    assert_eq!(apply(&mut producer, SNAPSHOT)["menu_action"], "a");
    assert!(apply(&mut producer, SNAPSHOT).get("menu_action").is_none());
    assert!(apply(&mut third, SNAPSHOT).get("menu_action").is_none());
    apply(&mut producer, HIDE);
    assert!(
        !apply(&mut read, SNAPSHOT)["menu"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["owner"] == "core.session-hooks.publisher")
    );
    drop(other);
}
