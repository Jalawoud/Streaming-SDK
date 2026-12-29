//! Compare the same native code and verified JSON result. Run this test alone
//! under --release for a measurement, since host counters cover the test process.
use super::*;
use std::time::Instant;

#[cfg(target_os = "linux")]
fn host_resources() -> (i64, i64) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the structure on success.
    let usage = unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        usage.assume_init()
    };
    let micros = |t: libc::timeval| t.tv_sec * 1_000_000 + t.tv_usec;
    (
        micros(usage.ru_utime) + micros(usage.ru_stime),
        usage.ru_nvcsw + usage.ru_nivcsw,
    )
}

#[cfg(windows)]
fn host_resources() -> (u64, u64, usize) {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{GetCurrentProcess, GetProcessTimes},
            WindowsProgramming::QueryProcessCycleTime,
        },
    };
    let mut times = [FILETIME::default(); 4];
    let mut cycles = 0;
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let len = size_of_val(&counters) as u32;
    // SAFETY: the test uses its own process pseudo-handle only. All records
    // are writable and live for the duration of these synchronous queries.
    unsafe {
        let process = GetCurrentProcess();
        let [born, end, kernel, user] = &mut times;
        assert_ne!(GetProcessTimes(process, born, end, kernel, user), 0);
        assert_ne!(QueryProcessCycleTime(process, &mut cycles), 0);
        assert_ne!(K32GetProcessMemoryInfo(process, &mut counters, len), 0);
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    (
        (ticks(times[2]) + ticks(times[3])) / 10,
        cycles,
        counters.WorkingSetSize,
    )
}

fn measure(mode: &str, workers: usize, operation: &str, mut call: impl FnMut() -> Value) {
    const N: usize = 96;
    for _ in 0..4 {
        assert_eq!(call(), 34);
    }
    let mut nanos = [0u128; N];
    #[cfg(target_os = "linux")]
    let (cpu, switches) = host_resources();
    #[cfg(windows)]
    let (cpu, cycles, _) = host_resources();
    for sample in &mut nanos {
        let before = Instant::now();
        assert_eq!(call(), 34);
        *sample = before.elapsed().as_nanos();
    }
    #[cfg(target_os = "linux")]
    let (end_cpu, end_switches) = host_resources();
    #[cfg(windows)]
    let (end_cpu, end_cycles, working_set) = host_resources();
    let mut row = json!({
        "mode":mode, "workers":workers, "operation":operation,
        "calls":N, "request":17, "reply":34, "media_frames":0,
        "debug_assertions":cfg!(debug_assertions),
    });
    #[cfg(target_os = "linux")]
    {
        row["host_cpu_us"] = json!(end_cpu - cpu);
        row["host_context_switches"] = json!(end_switches - switches);
    }
    #[cfg(windows)]
    {
        row["host_cpu_us"] = json!(end_cpu - cpu);
        row["host_cycles"] = json!(end_cycles - cycles);
        row["host_resident_bytes"] = json!(working_set);
    }
    #[cfg(target_os = "linux")]
    if let Some(kib) = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|fields| {
            fields.lines().find_map(|line| {
                line.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        })
    {
        row["host_resident_bytes"] = json!(kib * 1024);
    }
    nanos.sort_unstable();
    row["p50_ns"] = json!(nanos[N.div_ceil(2) - 1] as u64);
    row["p95_ns"] = json!(nanos[(95 * N).div_ceil(100) - 1] as u64);
    row["max_ns"] = json!(nanos[N - 1] as u64);
    println!("peer_metric {row}");
}

#[test]
fn control_calls() -> Result<(), Error> {
    let packages = Fixture::new()?;
    let grants = [Operation::method(DOUBLE)];
    let members = [
        packages.install("meter", &grants, None),
        packages.install("panel", &grants, None),
    ];
    let trusted = packages.trusted(&["meter", "panel"], &grants)?;
    for (suffix, operation) in [(".double", "direct"), (".show", "via_peer")] {
        let entry = trusted
            .descriptor()
            .operations
            .iter()
            .find(|op| op.ends_with(suffix))
            .unwrap();
        measure("trusted", 0, operation, || {
            trusted_call(&trusted, entry, "17")
        });
    }
    drop(trusted);
    for (mode, count, shared) in [
        ("solo", 1, false),
        ("separate", 2, false),
        ("shared", 1, true),
    ] {
        let selected = if mode == "solo" {
            &members[..1]
        } else {
            &members[..]
        };
        let group = packages.launch(selected, shared)?;
        measure(mode, count, "direct", || {
            call(&group, METER, "double", json!(17))
        });
        if mode != "solo" {
            measure(mode, count, "via_peer", || {
                call(&group, PANEL, "show", json!(17))
            });
        }
    }
    Ok(())
}

fn worker_samples(group: &Group, names: &[&str]) -> Vec<Value> {
    names
        .iter()
        .map(|name| call(group, name, "read", json!("test-counters")))
        .collect()
}

// Keep the separate resource probes out of the timed, unmodified examples.
// No plugin-supplied measurement participates in a permission decision.
#[test]
fn worker_resources() -> Result<(), Error> {
    let packages = Fixture::with_examples(["count_meter", "count_panel"])?;
    let grants = [Operation::method(DOUBLE)];
    let members = [
        packages.install("meter", &grants, None),
        packages.install("panel", &grants, None),
    ];
    let images = members.each_ref().map(|m| m["image"]["sha256"].clone());
    for (mode, shared) in [("separate", false), ("shared", true)] {
        let group = packages.launch(&members, shared)?;
        let workers: &[&str] = if shared { &[METER] } else { &[METER, PANEL] };
        for _ in 0..4 {
            assert_eq!(call(&group, PANEL, "show", json!(17)), 34);
        }
        let before = worker_samples(&group, workers);
        for _ in 0..96 {
            assert_eq!(call(&group, PANEL, "show", json!(17)), 34);
        }
        let after = worker_samples(&group, workers);
        for (index, name) in workers.iter().enumerate() {
            let delta = |field: &str| {
                let start = before[index][field].as_u64().unwrap();
                after[index][field]
                    .as_u64()
                    .unwrap()
                    .checked_sub(start)
                    .unwrap()
            };
            let peak = after[index]["peak_bytes"].as_u64().unwrap();
            assert!(peak > 0 && peak >= before[index]["peak_bytes"].as_u64().unwrap());
            #[cfg(windows)]
            assert!(delta("cycles") > 0);
            #[cfg(target_os = "linux")]
            assert!(delta("cpu_us") > 0);
            let row = json!({
                "mode": mode, "worker": if shared { "unit" } else { *name },
                "debug_assertions": cfg!(debug_assertions), "images": images,
                "calls": 96, "reply": 34, "peak_bytes": peak,
                "cpu_us":delta("cpu_us"), "cycles":delta("cycles"), "switches":delta("switches"),
            });
            println!("worker_metric {row}");
        }
    }
    Ok(())
}
