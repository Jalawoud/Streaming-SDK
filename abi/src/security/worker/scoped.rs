//! A single authenticated origin per request and one live slot per worker.
use super::*;
use host::interfaces::worker::{self, CallId, Invocation};
use security_sdk::{CallChain, CallSlot, Principal};
use std::io::{self, Cursor};
use std::time::{Duration, Instant};

pub(super) type Slot = Arc<CallSlot<CallId>>;
pub(super) struct Connection {
    pub slot: Slot,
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
    pub fn new(live: &Mediator, expected: Requirement) -> Self {
        Self {
            slot: Arc::new(CallSlot::new(Principal::reviewed(live))),
            expected,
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
            let descriptor =
                worker::read_scoped_descriptor(&mut pipe).inspect_err(|_| live.revoke())?;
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
        let reply = worker::exchange_scoped(&mut pipe, req, Some(bound.key()))
            .inspect_err(|_| live.revoke())?;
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
