use std::{
    env, fs,
    io::{self, Read, Write},
    sync::atomic::{AtomicUsize, Ordering},
};
use streaming_sdk::{Endpoint, service};

fn record(method: &str, data: &[u8]) {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{method} {}", data.len()).unwrap();
    stdout.write_all(data).unwrap();
    stdout.flush().unwrap();
}

#[cfg(any(target_os = "linux", windows))]
fn bind_resources(endpoint: &mut Endpoint) -> streaming_sdk::Result<()> {
    use std::ffi::{CStr, c_char, c_void};
    use std::sync::Arc;
    #[repr(C)]
    struct Slot {
        name: *const c_char,
        kind: *const c_char,
        address: *const c_void,
        length: usize,
    }
    #[link(name = "peer_fixture")]
    unsafe extern "C" {
        fn peer_slot(index: usize) -> *const Slot;
    }
    // SAFETY: slots.c owns these typed resources and strings for the entire process.
    unsafe {
        let mut i = 0;
        while let Some(slot) = peer_slot(i).as_ref() {
            let name = CStr::from_ptr(slot.name).to_str().unwrap();
            let kind = CStr::from_ptr(slot.kind).to_str().unwrap();
            endpoint.bind_native(name, kind, slot.address, slot.length, Arc::new(()))?;
            i += 1;
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let domain = args.next().expect("missing domain");
    let sequence = AtomicUsize::new(0);
    let peer = move |method: &str, data: &[u8]| {
        record(method, data);
        let index = sequence.fetch_add(1, Ordering::Relaxed);
        let reply = fs::read(format!("reply{index}")).expect("missing peer reply");
        if method == "hooks.enter.wrap" {
            record("hooks.next", &service("hooks.next", data)?);
        } else if method == "portable.prepare" {
            let query = fs::read("portable-service").expect("missing portable request");
            if !query.is_empty() {
                record("portable.invoke", &service("portable.invoke", &query)?);
            }
        }
        Ok(reply)
    };
    let config = fs::read("config")?;
    let mut endpoint = if env::var_os("STREAMING_TEST_NO_PEER").is_some() {
        Endpoint::open(&domain, &config)?
    } else {
        Endpoint::open_with(&domain, &config, peer)?
    };
    #[cfg(any(target_os = "linux", windows))]
    bind_resources(&mut endpoint)?;
    let control = env::var("STREAMING_TEST_CONTROL_METHOD").ok();
    let mut ticket = br#"{"cancellation":true}"#.to_vec();
    let methods: Vec<_> = args.collect();
    let interactive = env::var_os("STREAMING_TEST_INTERACTIVE").is_some();
    let mut next = 0..methods.len();
    loop {
        let index = if interactive {
            record("@ready", &[]);
            let mut byte = [0];
            if io::stdin().read(&mut byte)? == 0 {
                break;
            }
            usize::from(byte[0])
        } else if let Some(index) = next.next() {
            index
        } else {
            break;
        };
        let method = &methods[index];
        let input = fs::read(format!("request{index}"))?;
        let mut result = if let Some(name) = method.strip_prefix("@share.") {
            endpoint.share(name).map(|_| Vec::new())
        } else if control.as_ref() == Some(method) {
            let mut controller = Endpoint::open(&domain, &ticket)?;
            let reply = controller.call(method, &input);
            controller.close()?;
            reply
        } else {
            endpoint.call(method, &input)
        };
        if env::var("STREAMING_TEST_WAIT_METHOD").as_deref() == Ok(method.as_str()) {
            while result.as_ref().is_ok_and(|data| data.is_empty()) {
                std::thread::sleep(std::time::Duration::from_millis(1));
                result = endpoint.call(method, &input);
            }
        }
        match result {
            Ok(output) => {
                record(method, &output);
                if method == "prepare_launch" {
                    ticket = output;
                }
            }
            Err(failure) => {
                record(method, failure.message.as_bytes());
                record("!error", failure.code.to_string().as_bytes());
            }
        }
    }
    endpoint.close()?;
    Ok(())
}
