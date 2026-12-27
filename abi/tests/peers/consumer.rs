use std::{
    env, fs,
    io::{self, Write},
    sync::atomic::{AtomicUsize, Ordering},
};
use streaming_sdk::{Endpoint, service};

fn record(method: &str, data: &[u8]) {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{method} {}", data.len()).unwrap();
    stdout.write_all(data).unwrap();
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let domain = args.next().expect("missing domain");
    let sequence = AtomicUsize::new(0);
    let mut endpoint = Endpoint::open_with(&domain, &fs::read("config")?, move |method, data| {
        record(method, data);
        let index = sequence.fetch_add(1, Ordering::Relaxed);
        let reply = fs::read(format!("reply{index}")).expect("missing peer reply");
        if method == "hooks.enter.wrap" {
            record("hooks.next", &service("hooks.next", data)?);
        }
        Ok(reply)
    })?;
    for (index, method) in args.enumerate() {
        let input = fs::read(format!("request{index}"))?;
        record(&method, &endpoint.call(&method, &input)?);
    }
    endpoint.close()?;
    Ok(())
}
