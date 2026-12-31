//! Run with two distributor-built test images and a private empty directory.
#[cfg(target_os = "macos")]
fn main() -> streaming_client_launch_sdk::Result<()> {
    use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf};
    use streaming_client_launch_sdk::{Contract, Feature, Worker, actions, apple::Channel};
    let mut args = std::env::args_os().skip(1);
    let image = fs::read(args.next().unwrap())?;
    let no_entitlement = fs::read(args.next().unwrap())?;
    let root = PathBuf::from(args.next().unwrap());
    let open = |owner: &str, bytes: &[u8], label: &str| {
        let dir = root.join(label);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Channel::start(owner, bytes, &dir)
    };
    let c = Contract {
        provider: "studio",
        feature: "review",
        client: "core.review",
        version: 2,
        namespace: "review",
    };
    let ad = Feature {
        provider: c.provider.into(),
        id: c.feature.into(),
        client: c.client.into(),
        version: c.version,
        capability: "mix".into(),
    };
    let menu = |worker: &mut Channel, ads: &[Feature]| {
        actions::describe(worker, c, "mix", ads, Some(&Default::default()))
    };
    assert!(open("core.other", &image, "wrong-id").is_err());
    assert!(open(c.client, &no_entitlement, "no-grant").is_err());
    println!("PASS wrong owner and missing App Sandbox rejected");
    let mut worker = open(c.client, &image, "first")?;
    let mut other = open(c.client, &image, "second")?;
    assert_eq!(
        menu(&mut worker, std::slice::from_ref(&ad))?[0].id,
        "listen"
    );
    assert!(menu(&mut worker, &[])?.is_empty());
    assert!(other.request(b"{}", 1024).is_err());
    assert!(menu(&mut other, std::slice::from_ref(&ad)).is_err());
    assert_eq!(menu(&mut worker, &[ad])?[0].label, "Review the mix");
    println!(
        "PASS two private Apple workers, launch action, withdrawal, malformed request retires only one channel"
    );
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("check_apple requires native macOS App Sandbox");
    std::process::exit(2);
}
