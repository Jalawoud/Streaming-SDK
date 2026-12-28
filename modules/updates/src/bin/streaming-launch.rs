//! Bootstrap for private, modular application distributions. Runs before the
//! platform loader sees any provider. The launcher itself is statically bound
//! to the updater and can roll back even if a provider cannot be loaded.
use std::{env, fs::File, process::Command};
use streaming_updates::{Result, command, components};

fn main() -> Result<()> {
    let exe = env::current_exe()?;
    let root = exe.parent().ok_or("no package root")?;
    let components = components::inventory(root)?;
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let [verb, action, id] = args.as_slice()
        && verb == "modules"
        && let Some(c) = components
            .iter()
            .find(|c| Some(c.module().id) == id.to_str())
    {
        return command(&c.module(), action.to_str().ok_or("invalid module action")?);
    }
    if matches!(args.as_slice(), [verb, action] if verb == "modules" && action == "list") {
        for c in &components {
            streaming_updates::describe(&c.module());
        }
    }
    let lock = File::open(root.join("components.json"))?;
    lock.lock()?;
    for component in &components {
        component.prepare(root)?;
    }
    let mut cmd = Command::new(root.join("streaming-runtime"));
    if components
        .iter()
        .any(|c| c.module().id == "host.video.encoder")
    {
        cmd.env("STREAMING_MODULAR_HOST", "1");
    }
    if components
        .iter()
        .any(|c| c.module().id == "client.video.decoder")
    {
        cmd.env("STREAMING_MODULAR_CLIENT", "1");
    }
    cmd.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Keep the client name users invoked in command help. The executable
        // path still points at the private runtime for package discovery.
        if components
            .iter()
            .any(|c| c.module().id == "client.video.decoder")
        {
            cmd.arg0(env::args_os().next().unwrap_or_default());
        }
        Err(cmd.exec().into())
    }
    #[cfg(not(unix))]
    {
        let mut child = cmd.spawn()?;
        drop(lock);
        std::process::exit(child.wait()?.code().unwrap_or(1))
    }
}
