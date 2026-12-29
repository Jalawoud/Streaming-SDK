/// Entry point for the managed-seat helper installed by the host distribution.
///
/// Build the caller as a Windows GUI-subsystem executable so scheduled launches
/// do not open a terminal. Logon helpers and desktop workers terminate this
/// process with their exit status. Invalid arguments and spawn errors return
/// to the caller.
pub fn run_seat() -> std::io::Result<()> {
    use std::{env, os::windows::process::CommandExt, process::Command};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let args: Vec<_> = env::args_os().skip(1).collect();
    let text: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some(code) = crate::logon_helper(&text) {
        std::process::exit(code);
    }
    if args.len() != 5
        || !matches!(
            args[0].to_str(),
            Some("managed-worker" | "managed-worker-vhf")
        )
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let worker = streaming_host_seat_helpers::worker_for_helper(&env::current_exe()?)?;
    let status = Command::new(worker)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    std::process::exit(status.code().unwrap_or(1))
}
