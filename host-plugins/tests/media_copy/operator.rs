//! Run the packaged host and operator on a fresh, synthetic deployment.
//! No server, capture provider, network listener or real user profile is used.
use super::{
    Arc, AtomicBool, EncoderHooks, Error, Logger, MediaDeployment, ProviderScope, StreamHooks,
    VIDEO, encode, fixture::Installed, odd, play, wait,
};
use serde_json::{Value, json};
use std::{env, fs, process::Command};

fn invoke(command: &mut Command) -> Result<Value, Error> {
    let child = command.output()?;
    assert!(
        child.status.success(),
        "operator command failed: {}",
        String::from_utf8_lossy(&child.stderr)
    );
    Ok(serde_json::from_slice(&child.stdout)?)
}

pub fn verify(package: &Installed) -> Result<(), Error> {
    let host = env::var_os("STREAMING_TEST_MEDIA_HOST").ok_or("missing host binary")?;
    let operator = env::var_os("STREAMING_TEST_MEDIA_OPERATOR").ok_or("missing operator binary")?;
    let product = env::var("STREAMING_TEST_MEDIA_PRODUCT")?;
    let db = package.db();
    let config = package.configuration("coded_video")?;
    let choice = config.with_file_name("decision.json");
    let inspect = || {
        invoke(
            Command::new(&host)
                .args(["plugins", "media-v1", "inspect"])
                .arg(&db)
                .arg(&config),
        )
    };
    let decide = |role: &str, action: &str, enable: bool| -> Result<(), Error> {
        let review = &inspect()?[role];
        assert_eq!(review["available"].as_array().unwrap().len(), 1);
        assert_eq!(review["available"][0]["operation"], "media.coded_video");
        let decision = json!({
            "owner":review["owner"], "artifact":review["artifact"],
            "scope":review["scope"], "revision":review["revision"],
            "action":action, "optional":if enable { review["available"].clone() } else { json!([]) }
        });
        fs::write(&choice, serde_json::to_vec(&decision)?)?;
        invoke(
            Command::new(&operator)
                .arg("decide-permissions")
                .arg(&db)
                .arg(&choice),
        )?;
        Ok(())
    };
    let pending = inspect()?;
    assert!(pending["one_use_receipt"].is_null());
    assert_ne!(pending["observer"]["owner"], pending["adapter"]["owner"]);
    decide("observer", "approve", false)?;
    decide("adapter", "approve", true)?;
    assert!(inspect()?["one_use_receipt"].is_null());
    decide("observer", "extend", true)?;
    let granted = inspect()?;
    let receipt = granted["one_use_receipt"].as_str().unwrap();
    assert_eq!(receipt.len(), 64);
    assert_eq!(inspect()?["one_use_receipt"], receipt);
    let baseline = fs::read(&config)?;
    let mut other: Value = serde_json::from_slice(&baseline)?;
    other["stream"]["generation"] = json!(82);
    fs::write(&config, serde_json::to_vec(&other)?)?;
    assert!(inspect()?["one_use_receipt"].is_null());
    fs::write(&config, baseline)?;
    assert_eq!(inspect()?["one_use_receipt"], receipt);
    // The receipt must work with the host SDK's real delivery path. Only
    // the provider and eligibility signal are synthetic in this fixture.
    let observer = MediaDeployment::inspect(&product, &db, &config)?
        .activate(receipt)?
        .with_source(|_| Some(Arc::new(AtomicBool::new(true))), || true);
    assert_eq!(inspect()?["consumed"], true);
    let mut scope = ProviderScope::new(Logger::stderr("media-review-test"));
    let mut hooks = EncoderHooks::default();
    observer.encoder(&play(), &scope.context(), &mut hooks);
    wait(&observer, |m| m.ready || m.failed);
    assert!(observer.metrics().ready);
    encode(&mut hooks, odd(), 17, VIDEO);
    wait(&observer, |m| m.delivered == 1);
    // Revoke via a different process while the observer is live. No local
    // in-memory guard can substitute for checking the durable approval.
    decide("adapter", "revoke", false)?;
    let withdrawn = inspect()?;
    assert!(withdrawn["one_use_receipt"].is_null());
    assert_eq!(withdrawn["adapter"]["status"], "revoked");
    wait(&observer, |m| m.retired);
    encode(&mut hooks, odd(), 17, VIDEO);
    assert_eq!(observer.metrics().copies, 1);
    scope.finish();
    // Reapproving one package cannot silently renew its already consumed
    // partner, even when the same application reuses numeric PLAY IDs.
    decide("adapter", "approve", true)?;
    let partial = inspect()?;
    assert_eq!(partial["observer"]["status"], "approved");
    assert_eq!(partial["adapter"]["status"], "approved");
    assert_eq!(partial["consumed"], true);
    assert!(partial["one_use_receipt"].is_null());
    println!(
        "PASS media-v1 CLI inspect, withheld optional grant, explicit extension, PLAY scope, isolated observation, external revocation and partial renewal rejection"
    );
    Ok(())
}
