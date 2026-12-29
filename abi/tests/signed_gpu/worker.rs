//! One signed interface, with the same executable used for the trusted control.
//! The request contains a test word only. The host chooses the device.
use std::env;
use streaming_abi as _;
use streaming_host_sdk::privileges::{EffectiveGrants, Level};
use streaming_sdk::interfaces::{Decision, Descriptor, ProviderReply, encode, publish};

#[cfg(target_os = "linux")]
fn exercise(node: &std::path::Path, seed: u32) -> [u32; 4] {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    unsafe extern "C" {
        fn round_trip_i915(path: *const std::ffi::c_char, seed: u32, out: *mut u32) -> i32;
    }
    let path = CString::new(node.as_os_str().as_bytes()).unwrap();
    let mut result = [0u32; 4];
    // SAFETY: the test fixture borrows this terminated string and writes only
    // the four live output words during this call.
    let status = unsafe { round_trip_i915(path.as_ptr(), seed, result.as_mut_ptr()) };
    assert_eq!(status, 0, "i915 buffer operation failed");
    result
}

fn main() -> streaming_sdk::Result<()> {
    #[cfg(target_os = "linux")]
    if env::args().nth(1).as_deref() == Some("--reference") {
        let node = std::path::PathBuf::from(env::var_os("STREAMING_TEST_I915_NODE").unwrap());
        let seed = env::args().nth(2).unwrap().parse::<u32>().unwrap();
        println!("{}", serde_json::to_string(&exercise(&node, seed)).unwrap());
        return Ok(());
    }
    let grants = EffectiveGrants::from_env().unwrap().unwrap();
    assert_eq!(grants.level(), Level::User);
    for denied in [
        "encoder", "process", "network", "state", "settings", "observe",
    ] {
        assert!(!grants.allows("streaming.worker", 1, denied));
    }
    let approved = grants.allows("streaming.worker", 1, "gpu");
    let selected = env::var_os("STREAMING_RENDER_NODE").map(std::path::PathBuf::from);
    assert_eq!(approved, selected.is_some());
    #[cfg(target_os = "linux")]
    {
        let visible: Vec<_> = match std::fs::read_dir("/dev/dri") {
            Ok(entries) => entries.map(|p| p.unwrap().path()).collect(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(err) => panic!("unable to inspect test device view: {err}"),
        };
        assert_eq!(visible.as_slice(), selected.as_slice());
    }
    #[cfg(windows)]
    assert!(!approved);
    publish(
        Descriptor {
            id: "example.scratch".into(),
            major: 1,
            minor: 0,
            client_crate: None,
            operations: vec!["check".into()],
        },
        move |request| {
            assert_eq!(request.operation, "check");
            let seed: u32 = request.decode().unwrap();
            let result = match &selected {
                #[cfg(target_os = "linux")]
                Some(node) => exercise(node, seed),
                #[cfg(windows)]
                Some(_) => unreachable!(),
                None => [0, 0, 0, seed],
            };
            Ok(ProviderReply {
                result: encode(&result),
                decision: Decision::fulfilled()?,
                observed_success: None,
            })
        },
    )
}
