//! Public API exercise for the loopback peer in test-stream-providers.py.
//! The embedded runtime supplies only the binding's C symbols.
extern crate streaming_abi as _;

use serde::Deserialize;
use serde_json::{Value, json};
use std::process::ExitCode;
use streaming_sdk::{
    Endpoint, Error, Result, catalog,
    sys::{STREAMING_FAILED, STREAMING_INVALID},
};

#[derive(Deserialize)]
struct Candidate {
    address: String,
    name: String,
}

#[derive(Deserialize)]
struct Catalog {
    generation: u64,
    address: String,
    identity: String,
    name: String,
    idle: bool,
    apps: Vec<App>,
}

#[derive(Deserialize)]
struct App {
    id: String,
    title: String,
    running: bool,
}

impl Catalog {
    fn select(&self, id: &str) -> Value {
        json!({"generation": self.generation, "id": id})
    }
}

fn cover(client: &mut Endpoint, selection: &Value) -> Result<Vec<u8>> {
    // The response is binary artwork, including embedded NULs.
    client.call(
        catalog::METHOD_CLIENT_COVER,
        selection.to_string().as_bytes(),
    )
}

fn request(selection: &Value, resume: bool) -> Value {
    json!({
        "selection": selection,
        "options": {
            "video": {
                "mode": "1280x720x60", "profile": "h264",
                "decoder": "software", "post_process": "grayscale"
            },
            "channel_mask": "0x33", "host_speakers": true,
            "controller": "1,1,0,0", // swap face buttons and force a controller
            "desktop": "1,0,0,0,0", // absolute pointer
            "resume": resume
        }
    })
}

#[track_caller]
fn expect_error<T: std::fmt::Debug>(result: Result<T>, code: u32) {
    let error = result.unwrap_err();
    assert_eq!(error.code, code as i32, "{error}");
}

fn play(client: &mut Endpoint) -> Result<()> {
    let hosts: Vec<Candidate> = client.call_json(catalog::METHOD_CLIENT_BROWSE, &1000)?;
    assert_eq!(hosts.len(), 1);
    let address = &hosts[0].address;
    assert_eq!(hosts[0].name, "Studio");
    assert_eq!(
        client.call_json::<Value>(catalog::METHOD_CLIENT_HOST_STATUS, address)?,
        json!({"status":"candidate"})
    );
    client.call_json::<()>(catalog::METHOD_CLIENT_PAIR_HOST, address)?;
    let first: Catalog = client.call_json(catalog::METHOD_CLIENT_CATALOG, address)?;
    assert_eq!(
        client.call_json::<Value>(catalog::METHOD_CLIENT_HOST_STATUS, address)?,
        json!({"status":"paired", "identity":first.identity})
    );
    assert_eq!(&first.address, address);
    assert_ne!(first.identity, hosts[0].name);
    assert_eq!(first.name, "Room");
    assert!(first.idle);
    assert_eq!(first.apps.len(), 1);
    let app = &first.apps[0];
    assert_eq!(app.title, "Paint");
    let original = first.select(&app.id);
    expect_error(
        client.call_json::<()>(catalog::METHOD_CLIENT_QUIT_APP, &original),
        STREAMING_FAILED,
    );
    assert_eq!(cover(client, &original)?, b"art\0work");
    expect_error(cover(client, &first.select("missing")), STREAMING_FAILED);
    let other = json!({"selection":original, "options":{"library_host":"different-library"}});
    expect_error(
        client.call_json::<()>(catalog::METHOD_CLIENT_STREAM_APP, &other),
        STREAMING_FAILED,
    );

    // Open, disconnect and resume on one endpoint with a fresh snapshot each time.
    for resume in [false, true] {
        let current: Catalog = client.call_json(catalog::METHOD_CLIENT_CATALOG, address)?;
        assert_eq!(current.identity, first.identity);
        assert_eq!(current.apps[0].running, resume);
        // A refreshed generation invalidates the old selection before any host call.
        expect_error(cover(client, &original), STREAMING_INVALID);
        let selected = current.select(&app.id);
        client.call_json::<()>(
            catalog::METHOD_CLIENT_STREAM_APP,
            &request(&selected, resume),
        )?;
    }

    // The peer now reports a different verified identity at the same address.
    // The generation is still current, so the host must reject each old identity.
    let selected: Catalog = client.call_json(catalog::METHOD_CLIENT_CATALOG, address)?;
    assert_eq!(selected.identity, first.identity);
    assert!(selected.apps[0].running);
    let selection = selected.select(&app.id);
    let status: Value = client.call_json(catalog::METHOD_CLIENT_HOST_STATUS, address)?;
    assert_eq!(status["status"], "paired");
    let replacement = status["identity"].as_str().expect("replacement identity");
    assert_ne!(replacement, selected.identity);
    expect_error(cover(client, &selection), STREAMING_FAILED);
    expect_error(
        client.call_json::<()>(catalog::METHOD_CLIENT_QUIT_APP, &selection),
        STREAMING_FAILED,
    );
    expect_error(
        client.call_json::<()>(
            catalog::METHOD_CLIENT_STREAM_APP,
            &request(&selection, true),
        ),
        STREAMING_FAILED,
    );

    let current: Catalog = client.call_json(catalog::METHOD_CLIENT_CATALOG, address)?;
    assert_eq!(current.identity, replacement);
    assert_eq!(current.apps[0].id, app.id);
    assert!(current.apps[0].running);
    let confirmed = current.select(&app.id);
    assert_eq!(cover(client, &confirmed)?, b"art\0work");
    client.call_json::<()>(catalog::METHOD_CLIENT_QUIT_APP, &confirmed)?;
    expect_error(cover(client, &confirmed), STREAMING_INVALID);
    let final_catalog: Catalog = client.call_json(catalog::METHOD_CLIENT_CATALOG, address)?;
    assert!(final_catalog.idle);
    Ok(())
}

fn main() -> std::result::Result<ExitCode, Box<dyn std::error::Error>> {
    // The fixture installs the executable in bin/ and trusted providers separately.
    // Recreate the same application configuration in each audio worker.
    let exe = std::env::current_exe()?;
    let package = exe
        .parent()
        .and_then(|bin| bin.parent())
        .ok_or("missing test package")?;
    let config = json!({
        "name": "Embedded viewer", "id": "org.example.viewer",
        "private_data": package.join("private"),
        "bundled_plugins": package.join("core-plugins")
    });
    let mut client = Endpoint::open_with(
        catalog::DOMAIN_CLIENT,
        config.to_string().as_bytes(),
        |_, _| {
            Err(Error::new(
                STREAMING_FAILED as i32,
                "this provider needs no PIN",
            ))
        },
    )?;
    if let Some(success) = client.call_json_empty::<Option<bool>>(catalog::METHOD_CLIENT_WORKER)? {
        client.close()?;
        return Ok(if success {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    play(&mut client)?;
    client.close()?;
    println!("Embedded viewer completed.");
    Ok(ExitCode::SUCCESS)
}
