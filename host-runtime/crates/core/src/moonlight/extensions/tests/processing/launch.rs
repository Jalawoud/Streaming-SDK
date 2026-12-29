//! Compare the linked transform with an independent signed worker at the
//! owning launch provider. Only the host knows the temporary command.
use super::*;
use crate::moonlight::library;
use std::{path::Path, sync::atomic::AtomicBool, thread};
use streaming_host_sdk::{
    application::{ApplicationProvider, LaunchRequest},
    cooperative::Binding,
    logging::FailureAction,
    outcome::{Completion, Disposition},
    participation::HostHooks,
    session::processing::LaunchPlan,
};

const VISIBLE: &str = "SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS";
const VSYNC: &str = "SDL_RENDER_VSYNC";

// Only built-in shell commands. "done" follows closure of the report.
#[cfg(target_os = "linux")]
const REPORT: &str = r#"printf 'SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS=%s\nSDL_RENDER_VSYNC=%s\n' "$SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS" "$SDL_RENDER_VSYNC" > observed && : > done"#;
#[cfg(windows)]
const REPORT: &str = "echo fixture>observed&\
    (if defined SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS set SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS>>observed)&\
    (if defined SDL_RENDER_VSYNC set SDL_RENDER_VSYNC>>observed)&echo ready>done";

fn child(
    root: &Path,
    name: &str,
    app_id: u32,
    plan: Option<Leased<LaunchPlan>>,
    override_vsync: bool,
) -> (String, Disposition) {
    let dir = root.join(name);
    fs::create_dir(&dir).unwrap();
    let mut app = library::catalog_records(&[serde_json::json!({
        "uuid":"plan-reader", "name":"Read defaults", "cmd": REPORT,
        "working-dir":dir, "auto-detach":false, "exit-timeout":0
    })])
    .remove(0);
    app.id = app_id;
    if override_vsync {
        app.environment.insert(VSYNC.into(), "1".into());
    }
    let logger = Logger::stderr("test.launch");
    let scope = ProviderScope::new(logger.clone());
    let request = LaunchRequest::new(app.id, Arc::new(AtomicBool::new(false)));
    let mut provider = library::Provider::new(app, vec![], logger, None).with_launch_plan(plan);
    let outcome = Completion::run(|d| provider.launch(&request, &scope.context(), d));
    let until = Instant::now() + Duration::from_secs(5);
    while outcome.result.is_ok() && !dir.join("done").exists() && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
    provider.cleanup().unwrap();
    outcome.result.unwrap();
    outcome.decision.check_result(true).unwrap();
    assert!(dir.join("done").exists(), "{name} did not write a report");
    let report = fs::read_to_string(dir.join("observed")).unwrap();
    let value = |key: &str| {
        report
            .lines()
            .filter_map(|line| line.split_once('='))
            .find_map(|(k, v)| k.eq_ignore_ascii_case(key).then_some(v))
            .unwrap_or_default()
    };
    (
        format!("{},{}", value(VISIBLE), value(VSYNC)),
        outcome.decision.disposition(),
    )
}

#[test]
#[ignore = "build session_processing, set VIBESHINE_TEST_PROCESSING_WORKER and leave both SDL defaults unset"]
fn signed_endpoint_plans_apply_only_to_the_authorized_child() {
    #[cfg(unix)]
    let _serial = library::lock_test_preparation();
    let clean = || {
        assert!(
            [VISIBLE, VSYNC]
                .iter()
                .all(|k| std::env::var_os(k).is_none())
        )
    };
    clean();
    let signed = Signed::install(&["launch_plan"], 0);
    let root = &signed.files.0;
    let mut hooks = HostHooks::default();
    hooks
        .application_launch_transform
        .transform(Binding::new("reference").only(42), |app, plan| {
            LaunchPlan::new(*app, plan.generation(), true, true)
        })
        .unwrap();
    let mut reference = Extensions::default();
    reference.listeners.cooperative = Some(Arc::new(hooks));
    let (trusted, _active) = reference.begin(
        config(),
        &settings(),
        42,
        None,
        Instant::now() + Duration::from_secs(2),
    );
    let expected = child(root, "trusted", 42, trusted.launch_plan(), false);
    assert_eq!(expected, ("0,0".into(), Disposition::Fulfilled));
    let no_plan = (",".to_owned(), Disposition::Fulfilled);
    let limited = Signed::install(&[], 0);
    let (missing, _missing) = limited.begin(42, None, &settings());
    assert!(missing.launch_plan().is_none());
    assert_eq!(
        child(root, "missing", 42, missing.launch_plan(), false),
        no_plan
    );
    let (wrong, _wrong) = signed.begin(43, None, &settings());
    assert!(wrong.launch_plan().is_none());
    assert_eq!(
        child(root, "other", 43, wrong.launch_plan(), false),
        no_plan
    );

    let (bindings, mut watch) = signed.begin(42, None, &settings());
    assert_eq!(states(&bindings), [false, false, false, true]);
    let lease = bindings.launch_plan().unwrap();
    let info = bindings.bound.as_ref().unwrap().info;
    assert_eq!(lease.current(), LaunchPlan::for_stream(&info, true, true));
    let isolation = signed.isolation();
    let run = |name, id, explicit| child(root, name, id, Some(lease.clone()), explicit);
    assert_eq!(run("signed", 42, false), expected);
    let skipped = Disposition::Changed(FailureAction::Degrade);
    assert_eq!(run("explicit", 42, true), ("0,1".into(), skipped));
    assert_eq!(run("retarget", 43, false), (",".into(), skipped));
    watch.activate();
    watch.connected();
    watch.pause();
    assert!(lease.current().is_none());
    assert_eq!(run("paused", 42, false), (",".into(), skipped));
    let (resumed, _resumed) = signed.begin(42, watch.session_id(), &settings());
    assert!(resumed.launch_plan().is_none());
    let (fresh, _fresh) = signed.begin(42, None, &settings());
    let revoked = fresh.launch_plan().unwrap();
    assert!(revoked.current().is_some());
    signed.revoke();
    assert!(revoked.current().is_none());
    assert_eq!(
        child(root, "withdrawn", 42, Some(revoked), false),
        (",".into(), skipped)
    );
    clean();
    println!(
        "PASS signed_launch_transform {} linked and isolated app 42 children read SDL defaults 0,0 and explicit override 0,1. Missing grant, app 43, retarget, pause, resume and withdrawal suppressed hints. Parent unchanged.",
        isolation.backend
    );
}
