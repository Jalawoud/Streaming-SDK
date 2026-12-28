use std::sync::{Arc, Mutex};
use streaming_host_sdk::interfaces::Method;
use streaming_security::*;

const OWNER: &str = "example.worker";
const READ: Method<(), ()> = Method::new("example.document", 2, 0, "read");
const WRITE: Method<(), ()> = Method::new("example.document", 2, 0, "write");
fn binding() -> Binding {
    Binding {
        owner: OWNER.into(),
        scope: "seat-1".into(),
        revision: 6,
    }
}
fn request(level: Level) -> Request {
    Request {
        level,
        required: vec![Operation::method(READ)],
        optional: vec![Operation::method(WRITE)],
    }
}
fn policy() -> Policy {
    let mut policy = Policy::default();
    policy
        .register(Operation::method(READ), Access::Ordinary)
        .unwrap();
    policy
        .register(Operation::method(WRITE), Access::Admin)
        .unwrap();
    policy
}

#[test]
fn required_optional_and_level_checks_are_independent() {
    let mut policy = policy();
    let user = request(Level::User);
    let admin = request(Level::Admin);
    let read = Operation::method(READ);
    let write = Operation::method(WRITE);
    assert_eq!(
        policy.register(write.clone(), Access::Ordinary),
        Err(InterfaceError::InvalidContract)
    );
    assert_eq!(
        policy.available(&user).unwrap(),
        std::slice::from_ref(&read)
    );
    assert!(
        policy
            .activate(binding(), &user, vec![read.clone(), write.clone()])
            .is_err()
    );
    assert!(
        policy
            .activate(binding(), &admin, vec![write.clone()])
            .is_err()
    );
    assert!(
        policy
            .activate(binding(), &admin, vec![read.clone(), read.clone()])
            .is_err()
    );
    let narrow = policy
        .activate(binding(), &admin, vec![read.clone()])
        .unwrap();
    assert!(!narrow.allows("example.document", 2, "write"));
    let full = policy
        .activate(binding(), &admin, vec![read.clone(), write])
        .unwrap();
    assert!(full.allows("example.document", 2, "write"));
    assert!(!full.allows("example.document", 3, "write"));
    assert!(!full.allows("example.document", 2, "delete"));
    assert!(
        policy
            .activate(binding(), &request(Level::Root), vec![read])
            .is_err()
    );
}

#[test]
fn scope_and_liveness_are_checked_at_dispatch_and_lease_acquisition() {
    let mut policy = policy();
    let log = Arc::new(Mutex::new(vec![]));
    let events = log.clone();
    policy.audit(move |event| {
        assert_eq!(event.binding.owner, OWNER);
        events.lock().unwrap().push(event.decision);
    });
    let read = Operation::method(READ);
    let issue = || {
        policy
            .activate(binding(), &request(Level::User), vec![read.clone()])
            .unwrap()
    };
    let worker = issue();
    let lease = worker.lease("seat-1", READ.interface, 2, "read").unwrap();
    assert!(lease.active());
    assert_eq!(
        worker.dispatch("seat-2", &read, |_| panic!()),
        Err(InterfaceError::Denied)
    );
    assert_eq!(worker.dispatch("seat-1", &read, |who| who.revision), Ok(6));
    let queued = worker.clone();
    worker.revoke();
    assert!(queued.dispatch("seat-1", &read, |_| panic!()).is_err());
    assert_eq!(
        worker.counts(),
        Counts {
            granted: 2,
            denied: 2
        }
    );
    assert_eq!(
        *log.lock().unwrap(),
        [
            Decision::Granted,
            Decision::WrongScope,
            Decision::Granted,
            Decision::Revoked
        ]
    );
    let replacement = issue();
    assert!(!lease.active());
    let fresh = replacement
        .lease("seat-1", READ.interface, 2, "read")
        .unwrap();
    drop(replacement);
    assert!(!fresh.active());
}

#[cfg(feature = "host-policies")]
#[test]
fn host_routes_can_only_narrow_the_verified_callers_authority() {
    let policy = policy();
    let routes = [Operation::method(READ), Operation::method(WRITE)];
    let entry = policy
        .activate(binding(), &request(Level::Admin), vec![routes[0].clone()])
        .unwrap();
    let caller = Caller::Reviewed(&entry);
    let permits = |owner, grants: &[Operation], action| {
        caller.permits_service(owner, grants, &READ.requirement(), action)
    };
    assert!(permits(OWNER, &routes, None));
    assert!(permits(OWNER, &routes, Some("read")));
    assert!(!permits("different", &routes, Some("read")));
    assert!(!permits(OWNER, &routes[1..], Some("read")));
    assert!(!permits(OWNER, &routes, Some("write")));
    entry.revoke();
    assert!(!permits(OWNER, &routes, None));
}

#[test]
fn native_approval_only_governs_explicit_broker_operations() {
    let mut policy = Policy::default();
    policy
        .register(Operation::method(READ), Access::UserOnly)
        .unwrap();
    policy
        .register(Operation::method(WRITE), Access::RootOnly)
        .unwrap();
    let request = Request {
        level: Level::Root,
        required: vec![Operation::method(WRITE)],
        optional: vec![Operation::method(READ)],
    };
    let approval = NativeApproval::new(
        format!("publisher:{}:example", "1".repeat(64)),
        "2".repeat(64),
        3,
        request.required.clone(),
    )
    .unwrap();
    let worker = policy
        .activate_native("machine".into(), &request, approval)
        .unwrap();
    assert!(worker.allows(WRITE.interface, 2, "write"));
    assert!(!worker.allows(READ.interface, 2, "read"));
}

#[test]
fn withdrawal_during_a_policy_callback_precedes_the_effect() {
    let mut policy = policy();
    let current = Arc::new(Mutex::new(None::<Mediator>));
    let issued = current.clone();
    policy.audit(move |_| {
        if let Some(mediator) = issued.lock().unwrap().take() {
            mediator.revoke();
        }
    });
    let read = Operation::method(READ);
    let issue = || {
        let grant = policy
            .activate(binding(), &request(Level::User), vec![read.clone()])
            .unwrap();
        *current.lock().unwrap() = Some(grant.clone());
        grant
    };
    assert!(!issue().allows(READ.interface, 2, "read"));
    assert!(issue().lease("seat-1", READ.interface, 2, "read").is_none());
    assert!(issue().dispatch("seat-1", &read, |_| panic!()).is_err());
}

#[cfg(feature = "host-policies")]
#[test]
fn peer_edits_need_consent_the_exact_field_and_sufficient_clearance() {
    use streaming_host_sdk::settings::{PeerEdits, peer::Setting};
    let field = Setting::<bool>::new("example.preferences", 1, "enabled").grant();
    let api = Requirement::new(&field.interface, field.major, 0);
    let routes = [field.clone()];
    let mut policy = Policy::default();
    policy.register(field.clone(), Access::Ordinary).unwrap();
    let issue = |level| {
        policy
            .activate(
                binding(),
                &Request {
                    level,
                    required: routes.to_vec(),
                    optional: vec![],
                },
                routes.to_vec(),
            )
            .unwrap()
    };
    let user = issue(Level::User);
    let admin = issue(Level::Admin);
    let target = |minimum, edits| SettingsTarget {
        owner: "target",
        minimum,
        edits,
    };
    let allows = |who, minimum, edits| {
        Caller::Reviewed(who).permits_edit(
            OWNER,
            &routes,
            &api,
            &field.operation,
            target(minimum, edits),
        )
    };
    assert_eq!(PeerEdits::default(), PeerEdits::Allow);
    assert!(allows(&user, Level::User, PeerEdits::Allow));
    assert!(!allows(&user, Level::Admin, PeerEdits::Allow));
    assert!(!allows(&user, Level::User, PeerEdits::AdminOnly));
    assert!(allows(&admin, Level::Admin, PeerEdits::AdminOnly));
    assert!(!allows(&admin, Level::Root, PeerEdits::Allow));
    assert!(!allows(&admin, Level::User, PeerEdits::Deny));
    assert!(!Caller::Reviewed(&admin).permits_edit(
        OWNER,
        &[],
        &api,
        &field.operation,
        target(Level::User, PeerEdits::Allow)
    ));
    assert!(!Caller::Reviewed(&user).permits_edit(
        OWNER,
        &routes,
        &api,
        "streaming.settings.set.other",
        target(Level::User, PeerEdits::Allow)
    ));
    user.revoke();
    assert!(!allows(&user, Level::User, PeerEdits::Allow));
}

#[cfg(feature = "host-policies")]
#[test]
fn callback_permissions_survive_append_and_can_close_between_handlers() {
    use callbacks::{Callback, Callbacks};
    use streaming_host_sdk::{hooks::Hooks, outcome::Decision as Outcome};
    let input = Callbacks::new("input", &[Callback::Input]).unwrap();
    let mut stack = Hooks::<u8, u8>::default();
    let mut denied = Hooks::default();
    denied.before(|_| panic!("unapproved feedback"));
    input.append(Callback::Feedback, &mut stack, denied);
    assert!(stack.is_empty());
    let mut group = Hooks::default();
    let close = input.clone();
    group.before(move |_| close.revoke());
    group.before(|_| panic!("revoked second handler"));
    input.append(Callback::Input, &mut stack, group);
    let mut restricted = Hooks::default();
    restricted.before(|_| panic!("a second guard must never loosen the first"));
    restricted.guard(|| false);
    restricted.guard(|| true);
    stack.append(restricted);
    stack.push(|value, next, _| next.call(value + 1));
    for _ in 0..2 {
        let mut outcome = Outcome::default();
        assert_eq!(
            stack.run(1, &mut outcome, |v| *v, |n, d| d.fulfill(n + 2)),
            4
        );
        assert_eq!(outcome, Outcome::fulfilled());
    }
    assert!(!input.permits(Callback::Input));
}

#[cfg(feature = "host-policies")]
#[test]
fn route_effects_and_observations_are_separate() {
    use client::permits_action;
    use streaming_host_sdk::client::{Action, Adjustment, AdjustmentKind, Target};
    let service = Target::Service {
        interface: WRITE.requirement(),
        operation: WRITE.operation.into(),
    };
    assert!(permits_action(&service, &Action::Forward, false));
    assert!(!permits_action(&Target::Handler, &Action::Forward, false));
    assert!(!permits_action(&service, &Action::Shortcut(0), false));
    assert!(!permits_action(&service, &Action::Forward, true));
    let route = Target::Adjust(AdjustmentKind::Fec);
    assert!(permits_action(
        &route,
        &Action::Adjust(Adjustment::Fec(10)),
        false
    ));
    assert!(!permits_action(
        &route,
        &Action::Adjust(Adjustment::Bitrate(10)),
        false
    ));
    assert!(!permits_action(
        &route,
        &Action::Adjust(Adjustment::Fec(10)),
        true
    ));
    assert!(permits_action(&Target::Datagrams, &Action::Idle, true));
}
