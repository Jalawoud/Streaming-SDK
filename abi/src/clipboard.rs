//! The host binds one operator grant and one authenticated device per handle.
//! Both providers go through the SDK text service and a fresh policy check.
use crate::common::*;
use host::{
    client::{Invocation, Service, ServiceError, ServiceGrant},
    logging::Logger,
    outcome::{Completion, report_violation},
    stream::ProviderResult,
};
use serde::{Deserialize, Serialize};
use serde_json::json as object;
use streaming_redirection::clipboard::{
    Clipboard, Desktop, ID, READ, TextAction, TextService, WRITE,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Desktop,
    Peer,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    provider: Provider,
    grant: ServiceGrant,
    device_handle: String,
}

struct AppClipboard(Peer);

impl Clipboard for AppClipboard {
    fn available(&self) -> bool {
        self.0
            .invoke("clipboard.available", &[])
            .and_then(|reply| parse(&reply))
            .unwrap_or(false)
    }

    fn transfer(&self, action: TextAction<'_>) -> ProviderResult<String> {
        let (method, body): (_, &[u8]) = match action {
            TextAction::Read => ("clipboard.read", &[]),
            TextAction::Write(text) => ("clipboard.write", text.as_bytes()),
        };
        let bytes = self
            .0
            .invoke(method, body)
            .map_err(|_| "clipboard provider failed")?;
        Ok(String::from_utf8(bytes).map_err(|_| "invalid clipboard encoding")?)
    }
}

struct EndpointFor<T> {
    config: Config,
    peer: Peer,
    logger: Logger,
    service: TextService<T>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let peer = peer.ok_or_else(|| Error::invalid("trusted clipboard policy required"))?;
    let operations = &config.grant.operations;
    if config.grant.owner.trim().is_empty()
        || config.device_handle.trim().is_empty()
        || operations.is_empty()
        || operations.len() > 2
        || operations.first() == operations.get(1)
        || operations
            .iter()
            .any(|op| !matches!(op.as_str(), READ | WRITE))
    {
        return Err(Error::invalid("invalid clipboard registration"));
    }
    let sink = peer.clone();
    let logger = Logger::with_diagnostics(move |event| {
        let bytes = serde_json::to_vec(event)?;
        match sink.invoke("clipboard.diagnostic", &bytes) {
            Ok(ack) if ack.is_empty() => Ok(()),
            _ => Err(std::io::Error::other("clipboard diagnostic dropped")),
        }
    });
    Ok(match config.provider {
        Provider::Desktop => Box::new(EndpointFor {
            config,
            peer,
            logger,
            service: TextService(Desktop),
        }),
        Provider::Peer => Box::new(EndpointFor {
            config,
            service: TextService(AppClipboard(peer.clone())),
            peer,
            logger,
        }),
    })
}

fn encode(
    reply: Completion<std::result::Result<String, ServiceError>>,
    logger: &Logger,
) -> Result<Vec<u8>> {
    if let Err(reason) = reply.decision.check_result(reply.result.is_ok()) {
        report_violation(
            logger,
            "desktop.text",
            reason,
            "The transfer cannot be confirmed",
        );
        return Err(Error::failed("invalid clipboard service disposition"));
    }
    json(Completion {
        result: reply.result.map_err(|error| match error {
            ServiceError::Invalid => "Invalid",
            ServiceError::Unavailable => "Unavailable",
        }),
        decision: reply.decision,
    })
}

impl<T: Clipboard + 'static> Endpoint for EndpointFor<T> {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let operation = match method {
            "descriptor" if input.is_empty() => return json(self.service.descriptor()),
            "descriptor" => return Err(Error::invalid("expected empty input")),
            "available" => {
                std::str::from_utf8(input).map_err(|_| Error::invalid("expected read or write"))?
            }
            READ | WRITE => method,
            _ => return Err(Error::unsupported()),
        };
        let grant = &self.config.grant;
        if !grant.operations.iter().any(|op| op == operation) {
            return Err(Error::invalid("operation outside clipboard grant"));
        }
        let probe = method == "available";
        let request = json(object!({
            "service": ID,
            "provider": self.config.provider,
            "caller": grant.owner,
            "device_handle": self.config.device_handle,
            "operation": operation,
            "probe": probe,
            "bytes": if probe { 0 } else { input.len() },
        }))?;
        if !matches!(
            self.peer
                .invoke("clipboard.authorize", &request)
                .and_then(|answer| parse::<bool>(&answer)),
            Ok(true)
        ) {
            return Err(Error::failed("host did not authorize clipboard access"));
        }
        if probe {
            return json(self.service.available(operation));
        }
        let fields = Default::default();
        let invocation = Invocation {
            caller: &grant.owner,
            device_handle: &self.config.device_handle,
            operation,
            body: input,
            fields: &fields,
            parameters: &fields,
        };
        let reply = Completion::run(|d| self.service.invoke(invocation, &self.logger, d));
        encode(reply, &self.logger)
    }
}
