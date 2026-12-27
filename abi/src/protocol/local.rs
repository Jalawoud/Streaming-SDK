//! In-process client operations have no worker frame limit or segment staging.
//! Only the verified host adapter may supply request metadata and body bytes.
use super::*;
use client::{ActionRequest, Operation};

fn encode<T: Serialize>(reply: Completion<T>) -> Result<Vec<u8>> {
    let result =
        if reply.decision.disposition() == Disposition::Changed(FailureAction::FailOperation) {
            // A C peer may fail without delivering a result. Never expose the
            // internal placeholder returned by the infallible Protocol method.
            Err(InterfaceError::ProviderFailed)
        } else {
            Ok(reply.result)
        };
    reply
        .decision
        .check_result(result.is_ok())
        .map_err(Error::failed)?;
    json(Completion {
        result,
        decision: reply.decision,
    })
}

fn action(mut payload: Value) -> Result<ActionRequest> {
    let datagrams = payload.as_object_mut().and_then(|o| o.remove("datagrams"));
    let mut request: ActionRequest = serde_json::from_value(payload)?;
    if request.transfer.is_some()
        || request.body.len() != request.size
        || request.size
            > if request.control {
                client::MAX_PACKET
            } else {
                client::MAX_BODY
            }
    {
        return Err(Error::invalid(
            "local action requires a complete bounded body",
        ));
    }
    if let Some(packets) = datagrams {
        let packets: Vec<helpers::Datagram> = serde_json::from_value(packets)?;
        request.datagrams = packets.into_iter().map(Into::into).collect();
    }
    if request.frame.is_some() && !request.body.is_empty() {
        return Err(Error::invalid("use decoded datagrams on local actions"));
    }
    if !request.datagrams.is_empty()
        && (!request.control
            || request.connection.is_none()
            || request
                .frame
                .and_then(|f| f.encode_datagrams(&request.datagrams))
                .is_none())
    {
        return Err(Error::invalid("invalid frame datagrams"));
    }
    Ok(request)
}

pub(super) fn run(provider: &Foreign, request: Request, log: &Logger) -> Result<Vec<u8>> {
    if request.caller != client::CALLER {
        return Err(Error::invalid(
            "client operation requires the host protocol adapter",
        ));
    }
    fn apply<I: DeserializeOwned, O: Serialize>(
        op: Operation<I, O>,
        provider: &Foreign,
        payload: Value,
        log: &Logger,
    ) -> Result<Vec<u8>> {
        encode(op.run(provider, &serde_json::from_value(payload)?, log))
    }
    macro_rules! operations {
        ($($op:ident),+) => {
            match request.operation.as_str() {
                name if name==client::ACTION.method.operation => encode(client::ACTION.run(provider,&action(request.payload)?,log)),
                $(name if name == client::$op.method.operation => apply(client::$op,provider,request.payload,log),)+
                _=> Err(Error::unsupported()),
            }
        };
    }
    operations!(
        DESCRIBE, EVENT, INTERPRET, VALIDATE, DISCOVERY, PAGE, MENU, PLAN, STREAM, ARTWORK
    )
}
