//! Application-only lifelong JSON-lines bridge. The selected review and
//! approved receipt come from the trusted operator, never a worker channel.
use super::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    path::Path,
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    Call {
        interface: String,
        major: u16,
        #[serde(default)]
        min_minor: u16,
        method: String,
        input: Value,
        timeout_ms: u16,
    },
    Revoke {
        id: String,
    },
    Close,
}

fn reply(output: &mut impl Write, value: Value) -> io::Result<()> {
    serde_json::to_writer(&mut *output, &value)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn serve(group: &Group, input: impl BufRead, mut output: impl Write) -> Result<(), Error> {
    use std::io::Read;
    const LIMIT: u64 = 128 * 1024;
    reply(&mut output, json!({"ready":true}))?;
    let mut input = input;
    let mut bytes = vec![];
    loop {
        bytes.clear();
        let n = (&mut input).take(LIMIT + 1).read_until(b'\n', &mut bytes)?;
        if n == 0 {
            break;
        }
        if n as u64 > LIMIT || !bytes.ends_with(b"\n") {
            return Err("invalid group command framing".into());
        }
        let result = match serde_json::from_slice(&bytes)? {
            Input::Call {
                interface,
                major,
                min_minor,
                method,
                input,
                timeout_ms,
            } => {
                let api = Requirement::new(&interface, major, min_minor);
                group
                    .submit(
                        &api,
                        &method,
                        &input.to_string(),
                        Duration::from_millis(timeout_ms.into()),
                    )
                    .and_then(Pending::wait)
                    .and_then(|report| match report.result {
                        Ok(bytes) => {
                            let value: Value =
                                serde_json::from_str(&bytes).map_err(|_| Fault::InvalidPayload)?;
                            Ok(json!({"value":value, "decision":report.decision}))
                        }
                        Err(error) => Ok(json!({"error":error, "decision":report.decision})),
                    })
            }
            Input::Revoke { id } => group.revoke(&id).map(|_| json!({"revoked":true})),
            Input::Close => break,
        };
        reply(
            &mut output,
            result.unwrap_or_else(|failure| json!({"error":failure})),
        )?;
    }
    Ok(())
}

pub fn command(application: &str, args: &[&str]) -> Result<(), Error> {
    match args {
        ["inspect", path] => {
            let proposal = inspect(application, Path::new(path))?;
            reply(&mut io::stdout().lock(), proposal.summary().clone())?;
            Ok(())
        }
        ["run", path, receipt] => {
            let group = inspect(application, Path::new(path))?.launch(receipt)?;
            serve(&group, io::stdin().lock(), io::stdout().lock())
        }
        _ => Err(
            "expected plugins peers-v1 inspect FILE or plugins peers-v1 run FILE APPROVED_RECEIPT"
                .into(),
        ),
    }
}
