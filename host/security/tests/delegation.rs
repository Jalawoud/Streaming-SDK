use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use streaming_security::*;

fn operation(name: &str) -> Operation {
    Operation {
        interface: "example.media".into(),
        major: 1,
        operation: name.into(),
    }
}

fn activate(policy: &Policy, owner: &str, level: Level, ops: &[Operation]) -> Mediator {
    let request = Request {
        level,
        required: ops.to_vec(),
        optional: vec![],
    };
    policy
        .activate(
            Binding {
                owner: owner.into(),
                scope: "session-a".into(),
                revision: 5,
            },
            &request,
            ops.to_vec(),
        )
        .unwrap()
}

#[test]
fn scoped_delegation_is_exact_nontransitive_and_does_not_outlive_a_dispatch() {
    let entry = operation("submit");
    let frame = operation("encode");
    let change = operation("configure");
    let mut policy = Policy::default();
    policy.register(entry.clone(), Access::Ordinary).unwrap();
    policy.register(frame.clone(), Access::Admin).unwrap();
    policy.register(change.clone(), Access::Admin).unwrap();
    let audit = Arc::new(Mutex::new(vec![]));
    let log = audit.clone();
    policy.audit(move |event| {
        let path: Vec<_> = event
            .chain
            .iter()
            .map(|hop| hop.principal.binding().owner.clone())
            .collect();
        log.lock()
            .unwrap()
            .push((path, event.decision, event.delegated));
    });
    let user = activate(&policy, "user", Level::User, std::slice::from_ref(&entry));
    let provider = activate(
        &policy,
        "provider",
        Level::Admin,
        &[entry.clone(), frame.clone(), change.clone()],
    );
    let next = activate(&policy, "next", Level::Admin, std::slice::from_ref(&frame));
    let origin = CallChain::start(Principal::reviewed(&user));
    let mut call = origin
        .enter(&entry, Principal::reviewed(&provider), None)
        .unwrap();
    let check = |path: &CallChain, effect| path.check("session-a", effect, Access::Ordinary);
    assert_eq!(check(call.chain(), &frame), Decision::Unapproved);
    assert_eq!(
        call.delegate("session-b", &frame),
        Err(InterfaceError::Denied)
    );
    assert_eq!(
        call.delegate("session-a", &operation("unknown")),
        Err(InterfaceError::Denied)
    );
    call.delegate("session-a", &frame).unwrap();
    assert_eq!(check(call.chain(), &frame), Decision::Granted);
    assert_eq!(check(call.chain(), &change), Decision::Unapproved);
    assert_eq!(
        call.chain().check("session-b", &frame, Access::Admin),
        Decision::WrongScope
    );
    assert_eq!(
        call.chain().check("session-a", &frame, Access::RootOnly),
        Decision::Unapproved
    );
    let mut nested = call
        .chain()
        .enter(&entry, Principal::reviewed(&next), None)
        .unwrap();
    assert_eq!(
        nested.delegate("session-a", &frame),
        Err(InterfaceError::Denied)
    );
    assert_eq!(check(nested.chain(), &frame), Decision::Unapproved);
    assert_eq!(
        audit.lock().unwrap().last().unwrap(),
        &(
            vec!["user".into(), "provider".into(), "next".into()],
            Decision::Unapproved,
            false
        )
    );
    let pending = call.chain().clone();
    drop(call);
    assert_eq!(check(&pending, &frame), Decision::Revoked);
    assert!(!nested.chain().active());
    let fresh = origin
        .enter(&entry, Principal::reviewed(&provider), None)
        .unwrap();
    assert_eq!(check(fresh.chain(), &frame), Decision::Unapproved);
}

#[test]
fn queued_work_preserves_every_grant_deadline_and_revocation() {
    let entry = operation("call");
    let effect = operation("effect");
    let mut policy = Policy::default();
    policy.register(entry.clone(), Access::Ordinary).unwrap();
    policy.register(effect.clone(), Access::Admin).unwrap();
    let ops = [entry.clone(), effect.clone()];
    for index in 0..3 {
        let workers = ["a", "b", "c"].map(|name| activate(&policy, name, Level::Admin, &ops));
        let end = Instant::now() + Duration::from_secs(5);
        let origin = CallChain::start(Principal::reviewed(&workers[0]));
        let layer = origin
            .enter(&entry, Principal::reviewed(&workers[1]), Some(end))
            .unwrap();
        let call = layer
            .chain()
            .enter(
                &entry,
                Principal::reviewed(&workers[2]),
                Some(end + Duration::from_secs(10)),
            )
            .unwrap();
        let pending = call.chain().clone();
        assert_eq!(pending.deadline(), Some(end));
        assert_eq!(
            pending.check("session-a", &effect, Access::Admin),
            Decision::Granted
        );
        workers[index].revoke();
        let op = effect.clone();
        let decision = std::thread::spawn(move || pending.check("session-a", &op, Access::Admin))
            .join()
            .unwrap();
        assert_eq!(decision, Decision::Revoked);
    }
    let host = CallChain::start(Principal::configured("host", &ops));
    let target = activate(&policy, "admin", Level::Admin, &ops);
    assert!(
        host.enter(&entry, Principal::reviewed(&target), Some(Instant::now()))
            .is_err()
    );
    let mut call = host
        .enter(&entry, Principal::reviewed(&target), None)
        .unwrap();
    assert_eq!(
        call.chain().check("session-a", &effect, Access::Admin),
        Decision::Unapproved
    );
    call.delegate("session-a", &effect).unwrap();
    target.revoke();
    assert_eq!(
        call.chain().check("session-a", &effect, Access::Admin),
        Decision::Revoked
    );
}

#[test]
fn peer_edits_are_never_delegable_and_excessive_depth_stops_locally() {
    let entry = operation("call");
    let edit = operation("streaming.settings.set.enabled");
    let mut policy = Policy::default();
    policy.register(entry.clone(), Access::Ordinary).unwrap();
    policy.register(edit.clone(), Access::Ordinary).unwrap();
    let worker = activate(
        &policy,
        "admin",
        Level::Admin,
        &[entry.clone(), edit.clone()],
    );
    let mut path = CallChain::start(Principal::configured(
        "caller",
        std::slice::from_ref(&entry),
    ));
    let mut scopes = Vec::new();
    for _ in 0..64 {
        let mut call = match path.enter(&entry, Principal::reviewed(&worker), None) {
            Ok(call) => call,
            Err(InterfaceError::LimitExceeded) => break,
            Err(other) => panic!("{other:?}"),
        };
        assert_eq!(
            call.delegate("session-a", &edit),
            Err(InterfaceError::Denied)
        );
        assert_eq!(
            call.chain().check("session-a", &edit, Access::Ordinary),
            Decision::Unapproved
        );
        path = call.chain().clone();
        scopes.push(call);
    }
    assert!((1..64).contains(&scopes.len()));
}

#[test]
fn a_callback_can_only_narrow_the_current_path() {
    let entry = operation("handle");
    let effect = operation("change");
    let mut policy = Policy::default();
    policy.register(entry.clone(), Access::Ordinary).unwrap();
    policy.register(effect.clone(), Access::Admin).unwrap();
    let admin = activate(
        &policy,
        "operator",
        Level::Admin,
        &[entry.clone(), effect.clone()],
    );
    let user = activate(&policy, "filter", Level::User, std::slice::from_ref(&entry));
    let origin = CallChain::start(Principal::reviewed(&admin));
    let changed = origin
        .contributed(&entry, Principal::reviewed(&user))
        .unwrap();
    assert_eq!(changed.actor().binding().owner, "operator");
    assert_eq!(
        changed.check("session-a", &effect, Access::Ordinary),
        Decision::Unapproved
    );
    assert_eq!(
        origin.check("session-a", &effect, Access::Ordinary),
        Decision::Granted
    );
    user.revoke();
    assert!(!changed.active());
}

#[test]
fn only_the_live_exchange_on_the_bound_channel_can_supply_a_parent() {
    let entry = operation("read");
    let path = CallChain::start(Principal::configured(
        "origin",
        std::slice::from_ref(&entry),
    ));
    let slot = CallSlot::new(Principal::configured("provider", &[]));
    let other = CallSlot::new(Principal::configured("provider", &[]));
    let open = || path.enter(&entry, slot.principal().clone(), None).unwrap();
    assert!(matches!(other.bind(1, open()), Err(InterfaceError::Denied)));
    let live = slot.bind(1, open()).unwrap();
    assert!(matches!(slot.bind(2, open()), Err(InterfaceError::Busy)));
    assert!(slot.resolve(None).is_err());
    assert!(slot.resolve(Some(2)).is_err());
    let pending = slot.resolve(Some(live.key())).unwrap();
    drop(live);
    let _next = slot.bind(2, open()).unwrap();
    assert!(!pending.active());
    assert!(slot.resolve(Some(1)).is_err());
    assert!(slot.resolve(Some(2)).is_ok());
}

#[test]
fn a_file_alias_is_bound_to_the_pinned_resource_on_every_hop() {
    use streaming_host_sdk::privileges::FileAction;
    let read = FileAction::Read.operation("profile").unwrap();
    let write = FileAction::Write.operation("profile").unwrap();
    let entry = operation("apply");
    let mut policy = Policy::default();
    let grants = [read.clone(), entry.clone()];
    for op in &grants {
        policy.register(op.clone(), Access::Ordinary).unwrap();
    }
    let a = activate(&policy, "a", Level::User, &grants);
    let b = activate(&policy, "b", Level::User, &grants);
    let status_only = activate(&policy, "other", Level::User, std::slice::from_ref(&entry));
    let pinned = |approval, id| {
        Principal::reviewed(approval)
            .with_file_scope(&read, id)
            .unwrap()
    };
    assert!(Principal::reviewed(&a).with_file_scope(&read, "").is_err());
    assert!(
        Principal::reviewed(&a)
            .with_file_scope(&write, "x")
            .is_err()
    );
    assert!(
        Principal::reviewed(&a)
            .with_file_scope(&entry, "x")
            .is_err()
    );
    assert!(
        Principal::reviewed(&status_only)
            .with_file_scope(&read, "x")
            .is_err()
    );
    assert!(pinned(&a, "x").with_file_scope(&read, "y").is_err());
    let shared = Principal::reviewed(&a);
    assert!(shared.clone().with_file_scope(&read, "x").is_err());
    let check = |chain: &CallChain| chain.check("session-a", &read, Access::Ordinary);
    assert_eq!(check(&CallChain::start(shared)), Decision::WrongScope);
    let source = CallChain::start(pinned(&a, "x"));
    assert_eq!(check(&source), Decision::Granted);
    for recipient in [pinned(&b, "y"), Principal::reviewed(&b)] {
        let mut call = source.enter(&entry, recipient, None).unwrap();
        assert_eq!(check(call.chain()), Decision::WrongScope);
        assert_eq!(
            call.delegate("session-a", &read),
            Err(InterfaceError::Denied)
        );
    }
    let call = source.enter(&entry, pinned(&b, "x"), None).unwrap();
    assert_eq!(check(call.chain()), Decision::Granted);
    let via = call.chain().contributed(&entry, pinned(&b, "y")).unwrap();
    assert_eq!(check(&via), Decision::WrongScope);
    let no_file = CallChain::start(Principal::reviewed(&status_only))
        .enter(&entry, pinned(&b, "x"), None)
        .unwrap();
    assert_eq!(check(no_file.chain()), Decision::Unapproved);
    let queued = call.chain().clone();
    a.revoke();
    assert_eq!(check(&queued), Decision::Revoked);
}
