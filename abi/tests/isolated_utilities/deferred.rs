//! The v4 layer can submit one approved arithmetic effect under its incoming
//! invocation. Only a helper with a host-issued receipt can run it later.
use super::{Endpoint, Result, Value, bytes, call, json, ok, parse};
use std::{
    io::{self, Cursor, Read, Write},
    thread,
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    interfaces::{
        Method, Services,
        worker::{
            CallId,
            layer::{self, Response},
        },
    },
    privileges::{EffectiveGrants, Level},
    state::worker::{DEFERRED_RPC_ENV, StateConnection, private},
};

const SCALE: Method<u32, u32> = Method::new("example.scale", 1, 0, "apply");
const SCORE: Method<u32, u32> = Method::new("example.score", 1, 0, "inc");

pub(super) fn start() -> Option<Result<()>> {
    let grants = EffectiveGrants::from_env().unwrap()?;
    if !grants.allows("example.score", 1, "inc") {
        return None;
    }
    assert_eq!(grants.level(), Level::Admin);
    assert_eq!(grants.operations().len(), 1);
    assert_eq!(grants.revision(), 1);
    assert_eq!(std::env::var(DEFERRED_RPC_ENV).unwrap(), "1");
    Some(serve())
}

fn serve() -> Result<()> {
    let mut helper = None;
    layer::wrap_method(SCALE, 0, |caller, input, next, _, decision| {
        assert_eq!(caller, "example.caller");
        assert!(CallId::current().is_some());
        match input {
            0 => decision.fulfill(Ok(Response::new(100))),
            7 => {
                let reply = next.original()?;
                assert_eq!(*reply.value(), 8);
                Ok(reply)
            }
            9 => {
                let changed = next.call(input + 1)?.into_value();
                decision.fulfill(Ok(Response::new(changed * 2)))
            }
            20 | 30 | 40 | 50 | 60 => {
                assert!(helper.is_none());
                helper = submit(input).unwrap();
                decision.fulfill(Ok(Response::new(u32::from(helper.is_some()))))
            }
            99 => {
                if helper.as_ref().unwrap().is_finished() {
                    helper.take().unwrap().join().unwrap().unwrap();
                }
                decision.fulfill(Ok(Response::new(u32::from(helper.is_none()))))
            }
            _ => unreachable!(),
        }
    })
    .unwrap();
    assert!(helper.is_none());
    Ok(())
}

fn submit(n: u32) -> Result<Option<thread::JoinHandle<Result<()>>>> {
    // Round-trip one typed request through the public state broker. The
    // active caller and receipt must survive the extra serialization.
    if n == 60 {
        let relay = StateConnection::new(Relay::default());
        let ticket = SCORE.defer(&relay, &n).unwrap();
        return Ok(Some(thread::spawn(move || {
            let mut run = || json!(SCORE.run_deferred(&relay, ticket));
            assert_eq!(when_idle(&mut run), json!({"Ok":ok(json!(61))}));
            assert_eq!(when_idle(run), json!({"Err":"Denied"}));
            Ok(())
        })));
    }
    let base = json!({"interface":SCORE.requirement(),"operation":"inc"});
    let request = |input: Value| {
        let mut body = base.clone();
        body["input"] = input;
        body
    };
    let mut client = Endpoint::open("interfaces", b"{}")?;
    let mut skipped = request(json!(31));
    skipped["operation"] = json!("skip");
    assert_eq!(
        call(&mut client, "defer", skipped)?,
        json!({"Err":"Denied"})
    );
    let (name, input, expected) = match n {
        20 => ("defer", json!(20), json!({"Ok":ok(json!(21))})),
        30 => ("defer_raw", json!(" 30 "), json!({"Ok":ok(json!(" 31 "))})),
        40 => ("defer", json!(40), json!({"Err":"Denied"})),
        50 => {
            assert_eq!(
                call(&mut client, "defer", request(json!(50)))?,
                json!({"Err":"Denied"})
            );
            client.close()?;
            return Ok(None);
        }
        _ => unreachable!(),
    };
    let ticket = call(&mut client, name, request(input))?;
    assert_eq!(ticket["Ok"].as_array().unwrap().len(), 16);
    if n == 20 {
        // A second request for the same effect in a single parent scope
        // cannot replace the first payload or allocate a second receipt.
        assert_eq!(
            call(&mut client, "defer", request(json!(21)))?,
            json!({"Err":"Busy"})
        );
    }
    let mut job = base.clone();
    job["id"] = ticket["Ok"].clone();
    let run = if name == "defer" {
        "run_deferred"
    } else {
        "run_deferred_raw"
    };
    assert_eq!(call(&mut client, run, job.clone())?, json!({"Err":"Busy"}));
    client.close()?;
    Ok(Some(thread::spawn(move || {
        assert!(CallId::current().is_none());
        let mut client = Endpoint::open("interfaces", b"{}")?;
        let mut unscoped = base;
        unscoped["input"] = json!(33);
        assert_eq!(
            call(&mut client, "defer", unscoped)?,
            json!({"Err":"Denied"})
        );
        let mut run = || call(&mut client, run, job.clone()).unwrap();
        assert_eq!(when_idle(&mut run), expected);
        assert_eq!(when_idle(run), json!({"Err":"Denied"}));
        client.close()?;
        Ok(())
    })))
}

fn when_idle(mut request: impl FnMut() -> Value) -> Value {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let value = request();
        if value != json!({"Err":"Busy"}) {
            return value;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
}

// One fixed SDK-to-SDK loopback for already scoped frames. This test transport
// has no external input. It cannot manufacture a receipt or grant a service.
#[derive(Default)]
struct Relay {
    request: Vec<u8>,
    reply: Cursor<Vec<u8>>,
}

impl Read for Relay {
    fn read(&mut self, target: &mut [u8]) -> io::Result<usize> {
        self.reply.read(target)
    }
}

impl Write for Relay {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        assert!(self.request.len() + bytes.len() <= 1024);
        self.request.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let call = CallId::current();
        let mut broker =
            Endpoint::open_with("state", br#"{"channel":"broker"}"#, move |name, input| {
                let args = parse(input);
                if name == "broker.active" {
                    assert!(args.is_null());
                    return Ok(bytes(json!(true)));
                }
                let route = SCORE.requirement();
                if name == "broker.allows" {
                    return Ok(bytes(json!(
                        args == json!({"invoke":route,"operation":"inc"})
                    )));
                }
                assert_eq!(args["call"], json!(call));
                assert_eq!(args["interface"], json!(route));
                assert_eq!(args["operation"], "inc");
                let services = private().unwrap();
                match name {
                    "broker.defer" => {
                        assert!(call.is_some());
                        assert_eq!(args["input"], "60");
                        Ok(bytes(json!(services.defer(&route, "inc", "60"))))
                    }
                    "broker.run_deferred" => {
                        assert!(call.is_none());
                        let ticket = serde_json::from_value(args["input"].clone()).unwrap();
                        Ok(bytes(json!(services.run_deferred(&route, "inc", ticket))))
                    }
                    _ => unreachable!(),
                }
            })
            .unwrap();
        let reply = broker.call("broker.dispatch", &self.request).unwrap();
        broker.close().unwrap();
        assert_eq!(self.reply.position() as usize, self.reply.get_ref().len());
        self.reply = Cursor::new(reply);
        self.request.clear();
        Ok(())
    }
}
