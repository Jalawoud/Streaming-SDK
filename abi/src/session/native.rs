use super::*;
use crate::portable;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Library {
    resource: String,
    #[serde(default)]
    rollback: bool,
}

fn warning(d: &vs::Diagnostic) -> serde_json::Value {
    serde_json::json!({"reason":d.reason,"effect":d.effect,"audit_id":d.audit_id})
}
impl Session {
    pub(super) fn load(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        if self.listener.is_some() {
            return Err(Error::invalid("listener already installed"));
        }
        let config: Library = parse(input)?;
        let mut rollback = None;
        let (result, owner) = portable::with_library(&config.resource, |library| {
            if config.rollback {
                Listener::load_trusted_with(library, |d| rollback = Some(warning(&d)))
            } else {
                Listener::load_trusted(library)
            }
        })?;
        let listener=result.map_err(|error|Error::failed(serde_json::json!({
            "status":error.status as i32,"diagnostic":warning(&error.diagnostic),"rollback":rollback
        })))?;
        self.library = Some(owner);
        self.listener = Some(listener);
        Ok(vec![])
    }
    pub(super) fn native(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        let info = self
            .prepared
            .ok_or_else(|| Error::invalid("prepare before native observation"))?;
        let result = portable::observe_native(
            self.host()?,
            &portable_session::stream(&info),
            parse(input)?,
        )?;
        self.record("session.observe", result)?;
        json(&self.last_outcome)
    }
    pub(super) fn record<T>(&mut self, operation: &str, reply: vs::Reply<T>) -> Result<T> {
        portable::report(self.context()?.logger(), operation, &reply);
        let result = reply.map_err(|error|{
            self.last_outcome=serde_json::json!({"failure":warning(&error.diagnostic),"status":error.status as i32});
            Error::failed(&self.last_outcome)
        })?;
        self.last_outcome = match result.outcome {
            vs::Outcome::Fulfilled => serde_json::Value::Null,
            vs::Outcome::Degraded(d) => serde_json::json!({"degraded":warning(&d)}),
            vs::Outcome::Fallback(d) => serde_json::json!({"fallback":warning(&d)}),
        };
        Ok(result.value)
    }
}
