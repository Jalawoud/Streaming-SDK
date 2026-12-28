//! Start one program with permission to request elevated scheduling.
//!
//! Install this file as root with `cap_sys_nice=p`, executable only by the
//! streaming account's group. The program itself needs no file capability, so
//! it can be replaced without root. See docs/web-console.md.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, ExitCode};

    let mut args = std::env::args_os().skip(1);
    let Some(program) = args
        .next()
        .filter(|path| std::path::Path::new(path).is_absolute())
    else {
        eprintln!("usage: streaming-host-launch /ABSOLUTE/PROGRAM [ARGUMENT ...]");
        return ExitCode::from(64);
    };
    if let Err(reason) = streaming_host_priority::hand_to_exec() {
        eprintln!("streaming-host-launch: streaming continues at normal priority: {reason}");
    }
    // The service cannot set this itself: it would also stop the kernel from
    // granting this launcher its file capability.
    if let Err(reason) = rustix::thread::set_no_new_privs(true) {
        eprintln!("streaming-host-launch: could not restrict new privileges: {reason}");
        return ExitCode::from(71);
    }
    let error = Command::new(&program).args(args).exec();
    eprintln!(
        "streaming-host-launch: could not start {}: {error}",
        program.display()
    );
    ExitCode::from(71)
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("streaming-host-launch is only needed on Linux");
    std::process::exit(64);
}
