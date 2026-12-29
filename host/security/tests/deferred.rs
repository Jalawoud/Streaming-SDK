use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use streaming_host_sdk::interfaces::DeferredId;
use streaming_security::*;

fn op(name: &str) -> Operation {
    Operation {
        interface: "example.output".into(),
        major: 1,
        operation: name.into(),
    }
}

fn approve(name: &str, level: Level, grants: Vec<Operation>) -> Mediator {
    let mut policy = Policy::default();
    for effect in &grants {
        let floor = if effect == &op("prepare") {
            Access::Admin
        } else {
            Access::Ordinary
        };
        policy.register(effect.clone(), floor).unwrap();
    }
    let request = Request {
        level,
        required: grants.clone(),
        optional: vec![],
    };
    policy
        .activate(
            Binding {
                owner: name.into(),
                scope: "seat-a".into(),
                revision: 8,
            },
            &request,
            grants,
        )
        .unwrap()
}

fn principals() -> (Mediator, Mediator) {
    (
        approve("controller", Level::User, vec![op("open")]),
        approve("admin", Level::Admin, vec![op("prepare"), op("other")]),
    )
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn enter(origin: Principal, receiver: &Principal) -> Call {
    CallChain::start(origin)
        .enter(&op("open"), receiver.clone(), Some(deadline()))
        .unwrap()
}

fn submit(call: &Call) -> Deferred<u32> {
    call.chain()
        .defer("seat-a", &op("prepare"), deadline(), 47)
        .unwrap()
}

#[test]
fn only_a_completed_call_releases_one_exact_job() {
    let (user, admin) = principals();
    let provider = Principal::reviewed(&admin);
    let call = enter(Principal::reviewed(&user), &provider);
    let old = call.chain().clone();
    let mut queue = DeferredQueue::new(NonZeroUsize::MIN);
    let id = DeferredId::new([1; 16]);
    queue.push(id, submit(&call)).unwrap();
    assert!(matches!(queue.take(id), Err(InterfaceError::Busy)));
    assert!(matches!(
        queue.take(DeferredId::new([2; 16])),
        Err(InterfaceError::Denied)
    ));
    assert_eq!(
        queue.push(DeferredId::new([2; 16]), submit(&call)),
        Err(InterfaceError::Busy)
    );
    assert_eq!(
        old.check("seat-a", &op("prepare"), Access::Admin),
        Decision::Unapproved
    );
    call.complete();
    assert!(!old.active());
    let job = queue.take(id).unwrap();
    assert_eq!(job.state(), DeferredState::Ready);
    assert!(matches!(queue.take(id), Err(InterfaceError::Denied)));
    let saved = job
        .run(
            &provider,
            "seat-a",
            |source, effect| {
                source.origin().binding() == user.binding() && effect == &op("prepare")
            },
            |chain, effect, input| {
                assert_eq!(input, 47);
                assert_eq!(chain.hops().len(), 2);
                assert_eq!(chain.hops()[1].entry, Some(op("open")));
                assert_eq!(chain.origin().binding(), user.binding());
                assert_eq!(chain.actor().binding(), admin.binding());
                assert_eq!(
                    chain.check("seat-a", effect, Access::Admin),
                    Decision::Granted
                );
                assert_eq!(
                    chain.check("seat-a", &op("other"), Access::Ordinary),
                    Decision::Unapproved
                );
                assert!(chain.defer("seat-a", effect, deadline(), ()).is_err());
                assert!(chain.enter(&op("other"), provider.clone(), None).is_err());
                let child = chain.enter(effect, provider.clone(), None).unwrap();
                assert_eq!(
                    child.chain().check("seat-a", effect, Access::Admin),
                    Decision::Unapproved
                );
                Ok(chain.clone())
            },
        )
        .unwrap();
    assert!(!saved.active());
}

#[test]
fn recheck_durable_approval_on_both_sides_even_before_a_revocation_notification() {
    for origin in [true, false] {
        let (user, admin) = principals();
        let valid = Arc::new(AtomicBool::new(true));
        let bind = |m, check: bool| {
            let current = valid.clone();
            Principal::reviewed_with_refresh(m, move || !check || current.load(Ordering::Acquire))
        };
        let provider = bind(&admin, !origin);
        let call = enter(bind(&user, origin), &provider);
        let job = submit(&call);
        call.complete();
        valid.store(false, Ordering::Release);
        assert!(user.active() && admin.active());
        assert_eq!(
            job.run(
                &provider,
                "seat-a",
                |_, _| true,
                |_, _, _| -> Result<(), _> { panic!("revoked work ran") }
            ),
            Err(InterfaceError::Denied)
        );
    }
}

#[test]
fn reject_cancellation_expiry_replacement_scope_and_policy_changes() {
    for case in [
        "cancel",
        "expired",
        "replacement",
        "scope",
        "policy",
        "caller",
        "provider",
    ] {
        let (user, admin) = principals();
        let mut provider = Principal::reviewed(&admin);
        let call = enter(Principal::reviewed(&user), &provider);
        let end = if case == "expired" {
            Instant::now() + Duration::from_millis(25)
        } else {
            deadline()
        };
        let job = call
            .chain()
            .defer("seat-a", &op("prepare"), end, ())
            .unwrap();
        if case == "cancel" {
            drop(call)
        } else {
            call.complete()
        }
        match case {
            "expired" => std::thread::sleep(end.saturating_duration_since(Instant::now())),
            "replacement" => provider = Principal::reviewed(&admin),
            "caller" => user.revoke(),
            "provider" => admin.revoke(),
            _ => (),
        }
        let scope = if case == "scope" { "seat-b" } else { "seat-a" };
        let result: Result<(), _> = job.run(
            &provider,
            scope,
            |_, _| case != "policy",
            |_, _, _| panic!("unexpected execution for {case}"),
        );
        assert_eq!(result, Err(InterfaceError::Denied), "{case}");
    }
}

#[test]
fn require_a_direct_approved_entry_and_reject_worker_channels_and_peer_edits() {
    let (user, admin) = principals();
    let provider = Principal::reviewed(&admin);
    let submit = |path: &CallChain, name| path.defer("seat-a", &op(name), deadline(), ());
    let origin = CallChain::start(Principal::reviewed(&user));
    let valid = origin.enter(&op("open"), provider.clone(), None).unwrap();
    assert!(submit(&origin, "prepare").is_err());
    assert!(submit(valid.chain(), "unknown").is_err());
    let wrong = origin
        .enter(&op("unknown"), provider.clone(), None)
        .unwrap();
    assert!(submit(wrong.chain(), "prepare").is_err());
    let nested = valid
        .chain()
        .enter(&op("open"), provider.clone(), None)
        .unwrap();
    assert!(submit(nested.chain(), "prepare").is_err());
    let worker = Operation {
        interface: WORKER_INTERFACE.into(),
        ..op("encoder")
    };
    let edit = op("streaming.settings.set.enabled");
    let privileged = approve("admin", Level::Admin, vec![worker.clone(), edit.clone()]);
    let call = origin
        .enter(&op("open"), Principal::reviewed(&privileged), None)
        .unwrap();
    for effect in [worker, edit] {
        assert!(
            call.chain()
                .defer("seat-a", &effect, deadline(), ())
                .is_err()
        );
    }
}

#[test]
fn user_retention_cannot_borrow_another_entry_or_turn_into_admin_authority() {
    let ordinary = approve("panel", Level::User, vec![op("open"), op("other")]);
    let panel = Principal::reviewed(&ordinary);
    let direct = enter(panel.clone(), &panel);
    let request = || {
        direct
            .chain()
            .defer_user("seat-a", &op("other"), deadline(), 29)
    };
    let job = request().unwrap();
    assert_eq!(job.state(), DeferredState::Pending);
    assert!(
        direct
            .chain()
            .defer("seat-a", &op("other"), deadline(), 1)
            .is_err()
    );
    assert!(
        direct
            .chain()
            .defer_user("seat-a", &op("prepare"), deadline(), 1)
            .is_err()
    );
    assert!(
        direct
            .chain()
            .defer_user("seat-b", &op("other"), deadline(), 1)
            .is_err()
    );
    let other_activation = Principal::reviewed(&ordinary);
    let forwarded = enter(other_activation.clone(), &panel);
    assert!(
        forwarded
            .chain()
            .defer_user("seat-a", &op("other"), deadline(), 1)
            .is_err()
    );
    let (_, admin) = principals();
    let elevated = Principal::reviewed(&admin);
    assert!(
        enter(elevated.clone(), &elevated)
            .chain()
            .defer_user("seat-a", &op("prepare"), deadline(), 1)
            .is_err()
    );
    let cancelled = request().unwrap();
    direct.complete();
    assert_eq!(job.state(), DeferredState::Ready);
    assert_eq!(
        job.run(
            &panel,
            "seat-a",
            |_, _| true,
            |chain, effect, input| {
                assert_eq!(effect, &op("other"));
                assert_eq!(
                    chain.check("seat-a", effect, Access::UserOnly),
                    Decision::Granted
                );
                assert_eq!(
                    chain.check("seat-a", effect, Access::Admin),
                    Decision::Unapproved
                );
                assert!(chain.enter(&op("open"), panel.clone(), None).is_err());
                assert!(chain.defer_user("seat-a", effect, deadline(), 1).is_err());
                Ok(input)
            }
        ),
        Ok(29)
    );
    ordinary.revoke();
    assert_eq!(cancelled.state(), DeferredState::Cancelled);
    assert!(
        cancelled
            .run(
                &panel,
                "seat-a",
                |_, _| true,
                |_, _, _| -> Result<(), _> { panic!("revoked work must never be dispatched") }
            )
            .is_err()
    );
}
