//! A separately signed worker for the SDK's private desktop channel.
#[cfg(target_os = "linux")]
fn main() -> Result<(), streaming_host_runtime::Error> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["--contract"] {
        println!("STREAMING_LINUX_SEAT_WORKER_V1");
        return Ok(());
    }
    let steam = std::env::args_os()
        .next()
        .is_some_and(|name| std::path::Path::new(&name).file_name() == Some("steam".as_ref()));
    if !steam && !matches!(args.as_slice(), [cmd,_] if cmd=="linux-seat-worker") {
        return Err("Expected a private desktop worker invocation".into());
    }
    streaming_host_runtime::Application::default().run_with_args(args)
}

#[cfg(not(target_os = "linux"))]
fn main() {}
