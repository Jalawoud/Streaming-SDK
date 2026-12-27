//! In-memory peer fixtures only. Never touch the user's desktop.
use super::*;
use host::{
    logging::{FailureAction, Warning},
    outcome::{
        Decision,
        contract::{self, Effect, Scenario},
    },
};
use serde_json::Value;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use streaming_redirection::clipboard::TEXT_LIMIT;

const CONFIG: &[u8] = br#"{"provider":"peer","device_handle":"d","grant":{"owner":"fixture","operations":["read","write"]}}"#;

fn call(ep: &mut dyn Endpoint, method: &str, input: &[u8]) -> Value {
    parse(&ep.call(method, input).unwrap()).unwrap()
}

#[test]
fn grant_policy_revocation_and_release() {
    assert!(open(CONFIG, None).is_err());
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let peer = Peer::new(move |m, bytes| match m {
        "clipboard.authorize" => {
            let request = parse::<Value>(bytes)?;
            assert_eq!(
                request,
                object!({"service": ID, "caller":"fixture", "provider":"peer",
                "device_handle":"d", "operation":"read", "probe":false, "bytes":0})
            );
            match count.fetch_add(1, SeqCst) {
                0 => json(true),
                1 => json(false),
                2 => json("true"),
                _ => Err(Error::failed("private host detail")),
            }
        }
        "clipboard.read" if count.load(SeqCst) == 1 => Ok(b"granted".to_vec()),
        _ => panic!("unauthorized dispatch"),
    });
    let mut config: Value = parse(CONFIG).unwrap();
    for bad in [object!([]), object!(["read", "read"]), object!(["all"])] {
        config["grant"]["operations"] = bad;
        assert!(open(&json(&config).unwrap(), Some(peer.clone())).is_err());
    }
    config["grant"]["operations"] = object!(["read"]);
    let mut ep = open(&json(config).unwrap(), Some(peer)).unwrap();
    assert_eq!(
        call(&mut *ep, "descriptor", b"")["operations"],
        object!(["read", "write"])
    );
    assert_eq!(ep.call("write", b"private").unwrap_err().code, 1);
    assert_eq!(ep.call("available", b"write").unwrap_err().code, 1);
    assert_eq!(attempts.load(SeqCst), 0);
    assert_eq!(call(&mut *ep, READ, b"")["result"]["Ok"], "granted");
    for _ in 0..3 {
        let error = ep.call(READ, b"").unwrap_err();
        assert_eq!(error.code, 2);
        assert!(!error.message.contains("private"));
    }
    assert_eq!(attempts.load(SeqCst), 4);
    drop(ep);
    assert_eq!(Arc::strong_count(&attempts), 1);
}

#[test]
fn exact_text_invalid_input_and_dropped_diagnostics() {
    let data = Arc::new(Mutex::new(Vec::new()));
    let clipboard = data.clone();
    let diagnostics = Arc::new(Mutex::new(Vec::new()));
    let events = diagnostics.clone();
    let peer = Peer::new(move |method, input| match method {
        "clipboard.authorize" => {
            assert!(!input.windows(7).any(|w| w == b"private"));
            let request = parse::<Value>(input)?;
            if request["probe"] == true {
                assert_eq!(request["operation"], WRITE);
            }
            json(true)
        }
        "clipboard.available" if input.is_empty() => json(true),
        "clipboard.write" => {
            *clipboard.lock().unwrap() = input.to_vec();
            Ok(Vec::new())
        }
        "clipboard.read" if input.is_empty() => Ok(clipboard.lock().unwrap().clone()),
        "clipboard.diagnostic" => {
            events.lock().unwrap().push(parse::<Value>(input)?);
            Err(Error::failed("dropped"))
        }
        _ => panic!("unexpected callback"),
    });
    let mut ep = open(CONFIG, Some(peer)).unwrap();
    let ep = &mut *ep;
    assert_eq!(call(ep, "available", b"write"), true);
    let sample = "private 日本語 🎮\r\n";
    assert_eq!(call(ep, WRITE, sample.as_bytes())["result"]["Ok"], "");
    assert_eq!(*data.lock().unwrap(), sample.as_bytes());
    for (method, input) in [
        (READ, &b"private"[..]),
        (WRITE, b"private\0"),
        (WRITE, b"\xff"),
        (WRITE, &vec![b'a'; TEXT_LIMIT + 1]),
    ] {
        let error = call(ep, method, input);
        assert_eq!(error["result"]["Err"], "Invalid");
        assert_eq!(error["decision"]["explanation"]["action"], "FailOperation");
        assert!(!error.to_string().contains("private"));
    }
    assert_eq!(diagnostics.lock().unwrap().len(), 4);
    assert!(!format!("{:?}", diagnostics.lock().unwrap()).contains("private"));
    assert_eq!(call(ep, READ, b"")["result"]["Ok"], sample);
    for sample in [vec![b'a'; TEXT_LIMIT], vec![]] {
        assert_eq!(call(ep, WRITE, &sample)["result"]["Ok"], "");
        assert_eq!(
            call(ep, READ, b"")["result"]["Ok"]
                .as_str()
                .unwrap()
                .as_bytes(),
            sample
        );
    }
}

#[test]
fn invalid_provider_replies_are_redacted_and_recover() {
    let attempts = AtomicUsize::new(0);
    let peer = Peer::new(move |method, _| match method {
        "clipboard.authorize" => json(true),
        "clipboard.available" => json("bad boolean"),
        "clipboard.write" => Ok(b"private bad ack".to_vec()),
        "clipboard.read" => match attempts.fetch_add(1, SeqCst) {
            0 => Err(Error::failed("private error")),
            1 => Ok(b"private\0".to_vec()),
            2 => Ok(vec![0xff]),
            3 => Ok(vec![b'a'; TEXT_LIMIT + 1]),
            _ => Ok(b"recovered".to_vec()),
        },
        "clipboard.diagnostic" => Err(Error::failed("dropped")),
        _ => panic!("unexpected callback"),
    });
    let mut ep = open(CONFIG, Some(peer)).unwrap();
    let ep = &mut *ep;
    assert_eq!(call(ep, "available", b"read"), false);
    for method in [WRITE, READ, READ, READ, READ] {
        let reply = call(ep, method, b"");
        assert_eq!(reply["result"]["Err"], "Unavailable");
        assert_eq!(
            reply["decision"]["explanation"]["operation"],
            "desktop.text"
        );
        assert!(!reply.to_string().contains("private"));
    }
    let reply = call(ep, READ, b"");
    assert_eq!(reply["result"]["Ok"], "recovered");
    assert_eq!(reply["decision"]["disposition"], "Fulfilled");
}

#[test]
fn completion_requires_a_consistent_explanation_even_if_logging_fails() {
    let violations = Arc::new(AtomicUsize::new(0));
    let count = violations.clone();
    let logger = Logger::new(move |failure| {
        if failure.operation == "desktop.text" {
            count.fetch_add(1, SeqCst);
        }
        Err(std::io::Error::other("dropped"))
    });
    let explained = |action| {
        Decision::with_explanation(
            Warning::new("Fixture warning", "Fixture reason", "Fixture outcome")
                .for_operation("desktop.text", action)
                .with_audit_id(45),
        )
    };
    contract::verify(|scenario| {
        use Scenario::*;
        let (result, decision) = match scenario {
            Fulfilled | Recovery => (Ok("text".into()), Decision::fulfilled()),
            Idle => (Ok(String::new()), Decision::fulfilled()),
            ExplainedFallback => (Ok("alt".into()), explained(FailureAction::UseFallback)),
            Failed => (
                Err(ServiceError::Unavailable),
                explained(FailureAction::FailOperation),
            ),
            Unanswered => (Ok("text".into()), Decision::default()),
            UnexplainedFallback => (
                Ok("alt".into()),
                parse(br#"{"disposition":{"Changed":"UseFallback"}}"#).unwrap(),
            ),
            ContradictoryDisposition => (Err(ServiceError::Invalid), Decision::fulfilled()),
        };
        let effect = match encode(Completion { result, decision }, &logger) {
            Ok(bytes) => {
                let reply: Value = parse(&bytes).unwrap();
                match reply["result"]["Ok"].as_str() {
                    Some("") => Effect::Idle,
                    Some("alt") => {
                        assert_eq!(reply["decision"]["explanation"]["audit_id"], 45);
                        Effect::Fallback
                    }
                    Some(_) => Effect::Delivered,
                    None => Effect::Failed,
                }
            }
            Err(_) => Effect::Failed,
        };
        (effect, violations.swap(0, SeqCst) > 0)
    });
}
