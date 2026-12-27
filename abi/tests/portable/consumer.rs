use std::{
    env, fs,
    io::{self, Write},
    sync::Arc,
};
use streaming_sdk::Endpoint;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = Arc::new(args.next().expect("trusted fixture path"));
    let mut endpoint = Endpoint::open("portable", &fs::read("config")?)?;
    // SAFETY: the harness builds the approved image in a private directory.
    // The immutable path allocation remains pinned until the last release.
    unsafe {
        endpoint.bind_native(
            "module",
            "portable.library",
            path.as_ptr().cast(),
            path.len(),
            path.clone(),
        )?
    };
    for method in args {
        let reply = endpoint.call(&method, &fs::read(&method)?)?;
        io::stdout().write_all(&reply)?;
        if method == "load" {
            endpoint.unbind("module")?;
            assert_eq!(Arc::strong_count(&path), 2);
        }
    }
    assert_eq!(Arc::strong_count(&path), 1);
    endpoint.close()?;
    Ok(())
}
