//! A host without a mediator can still isolate an executable with no grants.
#![cfg(target_os = "linux")]

use std::{
    io::{Read, Write},
    sync::mpsc,
    thread,
    time::Duration,
};
use vibeshine_sdk_sandbox::{Error, Sandbox, Supervision, WorkerAccount};

#[test]
fn isolated_stdio_works_without_any_broker_or_device() -> Result<(), Error> {
    let image = std::fs::read("/usr/bin/cat")?;
    let mut launch = Sandbox::new("example.echo", &image);
    if rustix::process::geteuid().is_root() {
        launch.account = Some(WorkerAccount {
            uid: 65534,
            gid: 65534,
        });
    }
    let mut child = launch.spawn_piped()?;
    let control = child.activation().unwrap();
    for channel in [
        "protected",
        "state",
        "settings",
        "network",
        "observe",
        "encoder",
        "gpu",
        "file.read.input",
        "file.write.output",
        "process",
    ] {
        assert!(!control.allows_worker(channel));
    }
    let (mut output, mut input) = child.take_pipes().unwrap();
    let (sender, reader) = mpsc::channel();
    let thread = thread::spawn(move || {
        let mut reply = [0; 4];
        output.read_exact(&mut reply).unwrap();
        sender.send(reply).unwrap();
    });
    input.write_all(b"echo")?;
    assert_eq!(reader.recv_timeout(Duration::from_secs(5))?, *b"echo");
    thread.join().unwrap();
    drop(input);
    child.retire(true);
    assert!(!control.active());
    Ok(())
}
