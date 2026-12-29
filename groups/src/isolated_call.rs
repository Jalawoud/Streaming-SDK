//! A one-shot application projection. A general-purpose group could forward
//! an input to a peer or keep it in private state. Here the only permitted
//! effect is a direct reply to the caller that already owns that input.
use super::{Error, MAX_WAIT, Method, Proposal};
use serde::{Serialize, de::DeserializeOwned};
use std::time::Duration;
use streaming_sandbox::Supervision;

impl Proposal {
    /// Run one typed entry in a dedicated worker with no additional grants.
    /// Review the receipt AND the input scope in the trusted application.
    /// The worker may observe its input, so supply only authorized data.
    /// Blocks through launch and reply. Use a control thread or companion.
    pub fn call_isolated<I: Serialize, O: DeserializeOwned>(
        self,
        receipt: &str,
        method: Method<I, O>,
        input: &I,
        timeout: Duration,
    ) -> Result<O, Error> {
        let [unit] = self.units.as_slice() else {
            return Err("a dedicated worker must be the only process".into());
        };
        let [member] = unit.members.as_slice() else {
            return Err("a dedicated worker cannot share a process".into());
        };
        method.requirement().validate_call(method.operation, "")?;
        if timeout.is_zero()
            || timeout > MAX_WAIT
            || unit.adapter.is_some()
            || unit.expected.id != method.interface
            || unit.expected.major != method.major
            || unit.expected.minor < method.min_minor
            || member.entries.as_slice() != [method.operation]
            || !member.approval.mediator.grants().operations().is_empty()
            || !unit.files.operations().is_empty()
            || !unit.peer_interfaces.is_empty()
            || !unit.deferred.is_empty()
            || unit.data.send_file_data
            || unit.data.receive_file_data
            || !self.message_ports.is_empty()
            || !self.topics.is_empty()
        {
            return Err("expected a single reviewed entry with no other authority".into());
        }
        let approval = member.approval.clone();
        let group = self.launch(receipt)?;
        let result = group.call(method, input, timeout)?;
        if !approval.refresh() {
            return Err("review changed while processing the request".into());
        }
        Ok(result)
    }
}
