//! Exercise the production adapter's normal scoped worker EOF path. The
//! isolated library has no grants and no author-provided file or state channel.
use super::*;
use std::{io::Read, sync::mpsc, thread, time::Instant};
use streaming_host_sdk::interfaces::worker;
use streaming_sandbox::{
    Sandbox,
    unit::{Consent, Member, TrustUnit},
};
use streaming_security::{Binding, Policy, Request};

#[test]
fn closes_isolated_table_exactly_once_after_eof() -> Result<(), Error> {
    let fixture = Fixture::new()?;
    compile(fixture.directory.path(), "closing")?;
    let library = fs::read(library(fixture.directory.path(), "closing"))?;
    let adapter = fs::read(fixture.adapter["path"].as_str().unwrap())?;
    let binding = Binding {
        owner: "closing".into(),
        scope: "closing-fixture".into(),
        revision: 1,
    };
    let approval = Policy::default().activate(binding.clone(), &Request::default(), vec![])?;
    let mut launch = Sandbox::supervised(&binding.owner, &adapter, approval.clone());
    launch.resources.scoped_calls = true;
    launch.stage_trust_unit(TrustUnit::review(
        vec![Member {
            approval,
            image: &library,
            authority: &binding.scope,
        }],
        Consent::Alone,
    )?)?;
    let mut child = launch.spawn_piped()?;
    let (mut read, write) = child.take_pipes().ok_or("missing worker pipes")?;
    let (ready, hello) = mpsc::sync_channel(1);
    let (done, marker) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || -> Result<(), Error> {
        ready.send(worker::read_scoped_descriptor(&mut read)?)?;
        // One fixed test marker after protocol EOF. Any surplus byte
        // (including a duplicate close) invalidates the observation.
        let mut observed = Vec::new();
        read.take(9).read_to_end(&mut observed)?;
        done.send(observed)?;
        Ok(())
    });
    let descriptor = hello.recv_timeout(TIMEOUT)?;
    assert_eq!(descriptor.id, "test.closing");
    assert_eq!(descriptor.operations, ["live"]);
    child.confirm();
    drop(write);
    let status = child
        .retire_by(true, Instant::now() + TIMEOUT)
        .ok_or("missing adapter exit status")?;
    assert!(status.success(), "adapter exited with {status}");
    assert_eq!(marker.recv_timeout(TIMEOUT)?, b"closed=1");
    reader.join().map_err(|_| "close reader panicked")??;
    println!(
        "PASS isolated table closed exactly once after scoped EOF and adapter exited successfully"
    );
    Ok(())
}
