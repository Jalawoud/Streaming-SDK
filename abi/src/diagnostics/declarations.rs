use super::*;
use host::{
    interfaces::{
        Requirement,
        extensions::{EVENTS, HOOKS, MAJOR},
    },
    privileges::Level,
};

pub(super) fn declaration(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "parse_network" => {
            let name: String = parse(input)?;
            json(NetworkTransport::parse(&name))
        }
        "parse_file" => {
            let name: String = parse(input)?;
            json(FileAction::parse(&name).map(|(action, entry)| {
                let action = match action {
                    FileAction::Read => "read",
                    FileAction::Write => "write",
                };
                (action, entry)
            }))
        }
        "is_private_storage" => json(parse::<Operation>(input)?.is_private_storage()),
        "method" => {
            let (level, op): (Level, Operation) = parse(input)?;
            op.validate(level).map_err(Error::invalid)?;
            json(op)
        }
        "hook" | "read" | "publish" => {
            // The typed builders use static declarations. The wire format owns
            // its strings and uses the SDK's route constants and validators.
            let name: String = parse(input)?;
            let interface = if method == "hook" { HOOKS } else { EVENTS };
            Requirement::new(interface, MAJOR, 0)
                .validate_call(&name, "")
                .map_err(Error::invalid)?;
            let operation = if method == "hook" {
                name
            } else {
                format!("{method}.{name}")
            };
            let op = Operation {
                interface: interface.into(),
                major: MAJOR,
                operation,
            };
            op.validate(Level::User).map_err(Error::invalid)?;
            json(op)
        }
        _ => Err(Error::unsupported()),
    }
}
