//! A single authenticated origin per request and one live slot per worker.
use super::*;
use host::interfaces::worker::{self, CallId, Invocation};
use security_sdk::{CallChain, CallSlot, Principal};
use std::io::{self, Cursor};
use std::time::{Duration, Instant};

pub(super) type Slot = Arc<CallSlot<CallId>>;
pub(super) struct Connection {
    pub slot: Slot,
    layer: bool,
    peer: Peer,
    expected: Requirement,
    descriptor: Option<Descriptor>,
    buffered: Cursor<Vec<u8>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    origin: Activate,
    operation: String,
    payload: String,
    timeout_ms: u64,
}

struct Pipe<'a> {
    running: &'a mut Running,
    buffered: &'a mut Cursor<Vec<u8>>,
    deadline: Instant,
}
impl Read for Pipe<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.buffered.position() >= self.buffered.get_ref().len() as u64 {
            let remaining = self
                .deadline
                .checked_duration_since(Instant::now())
                .ok_or(io::ErrorKind::TimedOut)?;
            *self.buffered = Cursor::new(
                self.running
                    .rx
                    .recv_timeout(remaining)
                    .map_err(io::Error::other)??,
            );
        }
        self.buffered.read(buf)
    }
}
impl Write for Pipe<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let tx = self.running.tx.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        tx.try_send(buf.to_vec()).map_err(io::Error::other)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Connection {
    pub fn new(live: &Mediator, expected: Requirement, layer: bool, peer: Peer) -> Self {
        Self {
            slot: Arc::new(CallSlot::new(Principal::reviewed(live))),
            expected,
            layer,
            peer,
            descriptor: None,
            buffered: Cursor::default(),
        }
    }
    pub fn exchange(
        &mut self,
        running: &mut Running,
        input: &[u8],
        policy: &Policy,
        live: &Mediator,
    ) -> Result<Vec<u8>> {
        let Exchange {
            origin,
            operation,
            payload,
            timeout_ms,
        } = parse(input)?;
        self.expected
            .validate_call(&operation, &payload)
            .map_err(Error::invalid)?;
        let deadline = Instant::now()
            .checked_add(Duration::from_millis(timeout_ms))
            .ok_or_else(|| Error::invalid("invalid timeout"))?;
        let binding = Binding {
            owner: origin.owner,
            scope: origin.scope,
            revision: origin.revision,
        };
        let approved = policy
            .activate_confirmed(binding, &origin.request, origin.approved, &origin.confirmed)
            .map_err(Error::failed)?;
        if !approved.allows(&self.expected.id, self.expected.major, &operation) {
            return Err(Error::failed(InterfaceError::Denied));
        }
        let entry = Operation {
            interface: self.expected.id.clone(),
            major: self.expected.major,
            operation: operation.clone(),
        };
        let mut pipe = Pipe {
            running,
            buffered: &mut self.buffered,
            deadline,
        };
        if self.descriptor.is_none() {
            let descriptor = (if self.layer {
                worker::read_scoped_layer_descriptor(&mut pipe)
            } else {
                worker::read_scoped_descriptor(&mut pipe)
            })
            .inspect_err(|_| live.revoke())?;
            if descriptor.id != self.expected.id
                || descriptor.major != self.expected.major
                || descriptor.minor < self.expected.min_minor
            {
                live.revoke();
                return Err(Error::failed(InterfaceError::IncompatibleVersion));
            }
            pipe.running.worker.confirm();
            self.descriptor = Some(descriptor);
        }
        if !self
            .descriptor
            .as_ref()
            .is_some_and(|d| d.operations.contains(&operation))
        {
            return Err(Error::failed(InterfaceError::UnknownOperation));
        }
        let chain = CallChain::start(Principal::reviewed(&approved));
        let call = chain
            .enter(&entry, self.slot.principal().clone(), Some(deadline))
            .map_err(Error::failed)?;
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(Error::failed)?;
        let bound = self
            .slot
            .bind(CallId::new(id), call)
            .map_err(Error::failed)?;
        let req = Invocation {
            caller: approved.binding().owner.clone(),
            operation,
            payload,
        };
        let reply = if self.layer {
            forward(&mut pipe, req, &bound, &self.expected, &self.peer)
                .inspect_err(|_| live.revoke())?
                .map_err(Error::failed)?
        } else {
            worker::exchange_scoped(&mut pipe, req, Some(bound.key()))
                .inspect_err(|_| live.revoke())?
        };
        if !bound.chain().active() {
            live.revoke();
            return Err(Error::failed("exchange expired or revoked"));
        }
        if reply.result.is_ok()
            && reply.decision.disposition() == host::outcome::Disposition::Fulfilled
        {
            bound.complete();
        }
        json(reply)
    }
}

fn forward(
    pipe: &mut (impl Read + Write),
    req: Invocation,
    bound: &security_sdk::Exchange<'_, CallId>,
    expected: &Requirement,
    peer: &Peer,
) -> io::Result<host::interfaces::ReportedCall<String>> {
    let chain = bound.chain();
    let operation = req.operation.clone();
    worker::layer::exchange_scoped(pipe, req, Some(bound.key()), |payload| {
        if !chain.active() {
            return Err(InterfaceError::Denied);
        }
        expected.validate_call(&operation, &payload)?;
        serde_json::from_str::<Value>(&payload).map_err(|_| InterfaceError::InvalidPayload)?;
        let args = json(
            json!({"origin":chain.origin().binding().owner,"receiver":chain.actor().binding().owner,
            "interface":expected,"operation":operation,"payload":payload}),
        )
        .map_err(|_| InterfaceError::InvalidPayload)?;
        let reply = deferred::reported(peer, "security.forward", &args)?;
        if !chain.active() {
            return Err(InterfaceError::Denied);
        }
        Ok(reply)
    })
}

pub(super) fn authorize(
    slot: &Slot,
    scope: &str,
    r: &Requirement,
    operation: &str,
) -> std::result::Result<CallChain, InterfaceError> {
    let chain = slot.resolve(CallId::current())?;
    let op = Operation {
        interface: r.id.clone(),
        major: r.major,
        operation: operation.into(),
    };
    if chain.check(scope, &op, Access::Ordinary) != Decision::Granted {
        return Err(InterfaceError::Denied);
    }
    Ok(chain)
}

#[test]
fn broker_requires_a_live_matching_exchange() {
    let r = Requirement::new("example.host", 1, 0);
    let op = Operation {
        interface: r.id.clone(),
        major: r.major,
        operation: "read".into(),
    };
    let live = Mediator::callbacks("example.worker", [op.clone()]).unwrap();
    let origin = Mediator::callbacks("example.client", [op.clone()]).unwrap();
    let slot = Arc::new(CallSlot::new(Principal::reviewed(&live)));
    let chain = CallChain::start(Principal::reviewed(&origin));
    let call = chain.enter(&op, slot.principal().clone(), None).unwrap();
    let id = CallId::new([1; 16]);
    let bound = slot.bind(id, call).unwrap();
    let access = || authorize(&slot, &live.binding().scope, &r, "read").is_ok();
    assert!(!access());
    assert!(!CallId::new([2; 16]).run(access));
    assert!(id.run(access));
    bound.complete();
    assert!(!id.run(access));
}

#[test]
fn layer_forward_preserves_identity_and_rejects_repeat() {
    struct Frames(Cursor<Vec<u8>>);
    impl Read for Frames {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.0.read(b)
        }
    }
    impl Write for Frames {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let r = Requirement::new("example.host", 1, 0);
    let op = Operation {
        interface: r.id.clone(),
        major: r.major,
        operation: "read".into(),
    };
    let actor = Mediator::callbacks("layer", [op.clone()]).unwrap();
    let origin = Mediator::callbacks("caller", [op.clone()]).unwrap();
    let slot = CallSlot::new(Principal::reviewed(&actor));
    let chain = CallChain::start(Principal::reviewed(&origin));
    let peer = Peer::new(|m, b| {
        assert_eq!(m, "security.forward");
        let args: Value = parse(b)?;
        assert_eq!(args["origin"], "caller");
        assert_eq!(args["receiver"], "layer");
        assert_eq!(args["payload"], "42");
        json(host::interfaces::ReportedCall::<String>::Ok(
            host::outcome::Completion {
                result: Ok("7".into()),
                decision: host::outcome::Decision::fulfilled(),
            },
        ))
    });
    for retry in [false, true] {
        let call = chain.enter(&op, slot.principal().clone(), None).unwrap();
        let bound = slot.bind(CallId::new([u8::from(retry); 16]), call).unwrap();
        let req = Invocation {
            caller: "caller".into(),
            operation: "read".into(),
            payload: "4".into(),
        };
        let mut frames = Vec::new();
        let first = json!({"Forward":"42"});
        for value in [first.clone(), if retry { first } else { json!("Relay") }] {
            let v = json(value).unwrap();
            frames.extend((v.len() as u32).to_be_bytes());
            frames.extend(v);
        }
        let result = forward(&mut Frames(Cursor::new(frames)), req, &bound, &r, &peer);
        if retry {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        } else {
            assert_eq!(result.unwrap().unwrap().result.unwrap(), "7");
        }
    }
}
