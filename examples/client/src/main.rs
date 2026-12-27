//! An embedded player with the full SDK command set, including pairing.
use serde::Deserialize;
use serde_json::json;
use standalone_client::{SAMPLE, open};
use std::{env, process::ExitCode};
use streaming_sdk::{Endpoint, Result, catalog};

#[derive(Deserialize)]
struct Candidate {
    address: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Discovery {
    Service(String),
    Hosts(Vec<Candidate>),
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum HostStatus {
    Candidate,
    Unverified,
    Unsupported { reason: String },
    Paired { identity: String },
}

#[derive(Deserialize)]
struct Catalog {
    generation: u64,
    apps: Vec<App>,
}

#[derive(Deserialize)]
struct App {
    id: String,
    title: String,
}

fn show_hosts(hosts: Vec<Candidate>) {
    for host in hosts {
        println!("{:?}\t{:?}", host.address, host.name);
    }
}

fn run(client: &mut Endpoint) -> Result<bool> {
    if let Some(success) = client.call_json_empty::<Option<bool>>(catalog::METHOD_CLIENT_WORKER)? {
        return Ok(success);
    }
    let args = env::args().skip(1).collect::<Vec<_>>();
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args.as_slice() {
        ["sample"] => {
            client.call(catalog::METHOD_CLIENT_INTERRUPT_FLAG, &[])?;
            client.call(catalog::METHOD_CLIENT_PLAY_FIXTURE_BYTES, SAMPLE)?;
        }
        ["play", path] => {
            client.call(catalog::METHOD_CLIENT_INTERRUPT_FLAG, &[])?;
            client.call_json::<()>(catalog::METHOD_CLIENT_PLAY_FIXTURE, path)?;
        }
        ["browse", "--resolve"] => {
            show_hosts(client.call_json(catalog::METHOD_CLIENT_BROWSE, &5000)?)
        }
        ["browse"] => match client.call_json_empty(catalog::METHOD_CLIENT_DISCOVER)? {
            Discovery::Service(service) => println!("Browse {service} via mDNS"),
            Discovery::Hosts(hosts) => show_hosts(hosts),
        },
        ["status", address] => {
            match client.call_json(catalog::METHOD_CLIENT_HOST_STATUS, address)? {
                HostStatus::Candidate => println!("Candidate"),
                HostStatus::Unverified => println!("Unverified"),
                HostStatus::Unsupported { reason } => println!("Unsupported({reason:?})"),
                HostStatus::Paired { identity } => println!("Paired({identity:?})"),
            }
        }
        ["library", address] => {
            let catalog: Catalog = client.call_json(catalog::METHOD_CLIENT_CATALOG, address)?;
            for app in catalog.apps {
                println!("{:?}\t{:?}", app.id, app.title);
            }
        }
        ["watch", address, id] => {
            client.call(catalog::METHOD_CLIENT_INTERRUPT_FLAG, &[])?;
            // Bind the selection to the authenticated catalog retained on this endpoint.
            let catalog: Catalog = client.call_json(catalog::METHOD_CLIENT_CATALOG, address)?;
            client.call_json::<()>(
                catalog::METHOD_CLIENT_STREAM_APP,
                &json!({
                    "selection": {"generation": catalog.generation, "id": id},
                    "options": {"video": {"mode": "1280x720x60"}, "channels": 2},
                }),
            )?;
        }
        _ => return client.call_json_empty(catalog::METHOD_CLIENT_MAIN),
    }
    Ok(true)
}

fn main() -> Result<ExitCode> {
    let mut client = open(false)?;
    let success = run(&mut client)?;
    client.close()?;
    Ok(if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
