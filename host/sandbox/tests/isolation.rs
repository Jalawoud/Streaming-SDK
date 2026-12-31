//! A host without a mediator can still isolate an executable with no grants.
#![cfg(target_os = "linux")]

use std::{
    io::{Read, Write},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use streaming_sandbox::{Error, Local, Sandbox, Supervision, WorkerAccount, WorkerProcess};

fn echo() -> Result<WorkerProcess<Local>, Error> {
    let image = std::fs::read("/usr/bin/cat")?;
    let mut launch = Sandbox::new("example.echo", &image);
    if rustix::process::geteuid().is_root() {
        launch.account = Some(WorkerAccount {
            uid: 65534,
            gid: 65534,
        });
    }
    launch.spawn_piped()
}

fn await_exit(control: &Local) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while control.active() {
        assert!(Instant::now() < deadline, "worker was not retired");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn isolated_stdio_works_without_any_broker_or_device() -> Result<(), Error> {
    let mut child = echo()?;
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
    // A worker can finish while the host processes its last reply or waits
    // on an independent worker. Let supervision observe that exit first.
    await_exit(&control);
    assert_eq!(child.retire(true).and_then(|status| status.code()), Some(0));
    assert!(child.retire(true).is_none());
    Ok(())
}

#[test]
fn supervision_retains_failure_even_when_exit_logging_is_disabled() -> Result<(), Error> {
    let mut child = echo()?;
    let control = child.activation().unwrap();
    let (output, mut input) = child.take_pipes().unwrap();
    // The worker cannot deliver its reply after the reader has gone away.
    drop(output);
    input.write_all(b"reply")?;
    drop(input);
    await_exit(&control);
    assert!(
        !child
            .retire(false)
            .expect("observed worker failure")
            .success()
    );
    assert!(child.retire(true).is_none());
    Ok(())
}

#[test]
fn revoking_a_live_worker_does_not_manufacture_a_successful_exit() -> Result<(), Error> {
    let mut child = echo()?;
    let control = child.activation().unwrap();
    let _pipes = child.take_pipes().unwrap();
    control.stop();
    assert!(!child.active());
    assert!(child.retire(true).is_none_or(|status| !status.success()));
    assert!(child.retire(true).is_none());
    Ok(())
}
