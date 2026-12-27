use vibeshine_sdk_security::{
    Access, Binding, Combination, CombinationAction, InterfaceError, Operation, Policy, Request,
};

fn op(name: &str) -> Operation {
    Operation {
        interface: "test.service".into(),
        major: 1,
        operation: name.into(),
    }
}

fn binding() -> Binding {
    Binding {
        owner: "test".into(),
        scope: "first".into(),
        revision: 1,
    }
}

fn rule(action: CombinationAction) -> Combination {
    Combination {
        id: "export".into(),
        action,
        left: vec![op("read"), op("list")],
        right: vec![op("send")],
    }
}

#[test]
fn consent_only_applies_to_the_exact_selection_and_never_adds_an_operation() {
    let mut policy = Policy::default();
    for operation in ["read", "list", "send", "unrequested"] {
        policy.register(op(operation), Access::Ordinary).unwrap();
    }
    let request = Request {
        optional: vec![op("read"), op("list"), op("send")],
        ..Request::default()
    };
    policy
        .restrict_combinations(&[rule(CombinationAction::Confirm)])
        .unwrap();
    for grants in [vec![op("send")], vec![op("read"), op("list")]] {
        assert!(policy.activate(binding(), &request, grants.clone()).is_ok());
        assert!(
            policy
                .activate_confirmed(binding(), &request, grants, &["export".into()])
                .is_err()
        );
    }
    let both = vec![op("list"), op("send")];
    for extra in [
        vec![],
        vec!["wrong".into()],
        vec!["export".into(), "export".into()],
    ] {
        assert!(matches!(
            policy.activate_confirmed(binding(), &request, both.clone(), &extra),
            Err(InterfaceError::Denied)
        ));
    }
    let allowed = policy
        .activate_confirmed(binding(), &request, both.clone(), &["export".into()])
        .unwrap();
    assert!(allowed.allows("test.service", 1, "send"));
    assert!(!allowed.allows("test.service", 1, "read"));
    allowed.revoke();
    assert!(!allowed.allows("test.service", 1, "send"));
    assert!(policy.activate(binding(), &request, both.clone()).is_err());
    let mut over = both.clone();
    over.push(op("unrequested"));
    assert!(
        policy
            .activate_confirmed(binding(), &request, over, &["export".into()])
            .is_err()
    );
    let deny = Combination {
        id: "never".into(),
        ..rule(CombinationAction::Deny)
    };
    policy.restrict_combinations(&[deny]).unwrap();
    for consent in [vec!["export".into()], vec!["export".into(), "never".into()]] {
        assert!(
            policy
                .activate_confirmed(binding(), &request, both.clone(), &consent)
                .is_err()
        );
    }
    assert!(
        policy
            .activate(binding(), &request, vec![op("read")])
            .is_ok()
    );
}

#[test]
fn invalid_rules_do_not_replace_existing_restrictions() {
    let deny = rule(CombinationAction::Deny);
    let mut policy = Policy::default();
    policy
        .restrict_combinations(std::slice::from_ref(&deny))
        .unwrap();
    assert!(
        policy
            .restrict_combinations(std::slice::from_ref(&deny))
            .is_err()
    );
    for bad in [
        Combination {
            left: vec![Operation {
                interface: "vibeshine.worker".into(),
                ..op("network.udpp.video")
            }],
            ..deny.clone()
        },
        Combination {
            id: "x *".into(),
            ..deny.clone()
        },
        Combination {
            left: vec![],
            ..deny.clone()
        },
        Combination {
            right: vec![op("list")],
            ..deny.clone()
        },
        Combination {
            left: vec![op("read"), op("read")],
            ..deny.clone()
        },
    ] {
        assert!(Combination::validate(&[bad]).is_err());
    }
    let request = Request {
        required: vec![op("read"), op("send")],
        ..Request::default()
    };
    for item in &request.required {
        policy.register(item.clone(), Access::Ordinary).unwrap();
    }
    assert!(
        policy
            .activate(binding(), &request, request.required.clone())
            .is_err()
    );
}
