//! Check the SDK's values inside this process. Grant metadata constructed here
//! is test data. No production policy, resource or signing identity is used.
use super::{Endpoint, Result, Value, json, parse};
use std::sync::{Arc, Mutex};
use streaming_host_sdk::{
    interfaces::{
        Descriptor, InterfaceError, MethodRef, Requirement,
        extensions::{Answer, HookRef, Topic},
        worker::{Invocation, encode},
    },
    logging::{Diagnostic, Logger, Warning},
    outcome::{Completion, Decision, Disposition},
    privileges::{
        EffectiveGrants, FileAction, Level, NativeApproval, NetworkTransport, Operation, Request,
    },
};

pub(super) fn interfaces() -> Value {
    let hook = HookRef::<u16, u16>::new("fixture.transform");
    let method = hook.method("fixture.calc", 1, 2, "add");
    assert_eq!(hook.name(), "fixture.transform");
    let reference = MethodRef::<u16, u16>::new("fixture.calc", 1, 2, "add");
    let query = Requirement::new("fixture.calc", 1, 2);
    assert_eq!(method.requirement(), query);
    assert_eq!(reference.requirement(), query);
    query.validate().unwrap();
    assert!(Requirement::new("bad id", 1, 0).validate().is_err());
    let mut descriptor = Descriptor {
        id: query.id.clone(),
        major: 1,
        minor: 3,
        client_crate: None,
        operations: vec!["add".into()],
    };
    descriptor.validate().unwrap();
    descriptor.operations.push("add".into());
    assert!(descriptor.validate().is_err());
    let mut call = Invocation {
        caller: "fixture.client".into(),
        operation: "add".into(),
        payload: encode(&41u16).unwrap(),
    };
    query.validate_call("add", &call.payload).unwrap();
    assert!(query.validate_call("bad name", &call.payload).is_err());
    let value = call.decode::<u16>().unwrap();
    assert_eq!(value, 41);
    call.payload = "bad".into();
    assert!(call.decode::<u16>().is_err());
    let mut answer = Answer {
        interface: query.id,
        major: 1,
        operation: "add".into(),
        reply: Ok(Completion::run(|decision| decision.fulfill(Ok(value + 1)))),
    };
    let accepted = *answer.value().unwrap();
    answer.reply = Err(InterfaceError::MissingProvider);
    assert!(answer.value().is_none());
    json!([accepted, InterfaceError::MissingProvider.reason()])
}

fn explanations(endpoint: &mut Endpoint) -> Result<u64> {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let target = recorded.clone();
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(message) = event {
            target.lock().unwrap().push(message.clone());
        }
        Ok(())
    });
    let message = json!({"operation":"display", "action":"UseFallback",
        "warning":"Display unavailable", "reason":"Busy", "outcome":"Used the test display", "audit_id":91});
    let warning: Warning = serde_json::from_value(message.clone()).unwrap();
    let changed = Decision::explained(&logger, warning.clone());
    let carried = Decision::with_explanation(warning.clone());
    assert_eq!(changed, carried);
    assert_eq!(*recorded.lock().unwrap(), vec![warning]);
    assert_eq!(Decision::fulfilled().disposition(), Disposition::Fulfilled);
    assert!(changed.check(Some(Disposition::Fulfilled)).is_err());
    changed.check_result(true).unwrap();
    assert!(changed.check_result(false).is_err());
    let mut next = Decision::default();
    assert!(next.forward(changed, true));
    next.validate().unwrap();
    assert_eq!(next, carried);
    assert!(Decision::default().validate().is_err());
    let output = parse(&endpoint.call("outcome.explain", &serde_json::to_vec(&message).unwrap())?);
    assert_eq!(output["explanation"], message);
    Ok(next.explanation().unwrap().audit_id.unwrap())
}

pub(super) fn diagnostics() -> Result<Value> {
    let mut endpoint = Endpoint::open("diagnostics", b"{}")?;
    let audit = explanations(&mut endpoint)?;
    let file = FileAction::Read.operation("fixture").unwrap();
    let peer = NetworkTransport::Tcp.operation("upstream").unwrap();
    assert_eq!(
        FileAction::parse(&file.operation),
        Some((FileAction::Read, "fixture"))
    );
    assert_eq!(
        NetworkTransport::parse(&peer.operation),
        Some((NetworkTransport::Tcp, "upstream"))
    );
    assert!(NetworkTransport::Tcp.operation("bad name").is_err());
    assert!(FileAction::Read.operation("../sample").is_err());
    let request = Request {
        level: Level::User,
        required: vec![file],
        optional: vec![peer],
    }
    .with_private_storage()
    .unwrap();
    request.validate().unwrap();
    for item in Operation::private_storage() {
        assert!(item.is_private_storage() && request.required.contains(&item));
    }
    let exact = EffectiveGrants::new(Level::User, 7, request.required.clone()).unwrap();
    assert_eq!(exact.level(), Level::User);
    assert_eq!(exact.revision(), 7);
    assert!(exact.allows("streaming.worker", 1, "file.read.fixture"));
    assert!(!exact.allows("streaming.worker", 1, "file.write.fixture"));
    assert!(!exact.allows("streaming.worker", 1, "network.tcp.upstream"));
    let topic = Topic::<u16>::new("fixture.total");
    assert_eq!(Operation::read(&topic).operation, "read.fixture.total");
    assert_eq!(
        Operation::publish(&topic).operation,
        "publish.fixture.total"
    );
    let hook = HookRef::<u16, u16>::new("fixture.transform");
    assert_eq!(Operation::hook(&hook).operation, hook.name());
    let operation = Operation::method(hook.method("fixture.calc", 1, 0, "add"));
    operation.validate(Level::User).unwrap();
    let owner = format!("publisher:{}:fixture", "a".repeat(64));
    let digest = "b".repeat(64);
    let native =
        NativeApproval::new(owner.clone(), digest.clone(), 8, vec![operation.clone()]).unwrap();
    assert_eq!(native.owner(), owner);
    assert_eq!(native.artifact(), digest);
    assert_eq!(native.revision(), 8);
    assert_eq!(native.operations(), [operation.clone()]);
    assert!(native.allows("fixture.calc", 1, "add"));
    assert!(!native.allows("fixture.calc", 2, "add"));
    let snapshot =
        parse(&endpoint.call("privileges.native", &serde_json::to_vec(&native).unwrap())?);
    assert_eq!(snapshot, json!(native));
    for (op, expected) in [(operation, true), (Operation::read(&topic), false)] {
        let bytes = serde_json::to_vec(&json!([snapshot, op])).unwrap();
        assert_eq!(
            parse(&endpoint.call("privileges.native_allows", &bytes)?),
            expected
        );
    }
    Ok(json!([
        audit,
        exact.operations().len(),
        native.operations().len()
    ]))
}
