//! Optional release measurement of a real approved software encoder.
//! Run as the only test in a fresh process to isolate child CPU accounting.
use super::*;
use nix::sys::{
    resource::{UsageWho, getrusage},
    time::TimeValLike,
};
use std::io::Read;

mod profile {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../host/examples/isolated-x264/src/profile.rs"
    ));
}

fn usage(who: UsageWho) -> (i64, libc::c_long) {
    let measured = getrusage(who).expect("test process resource usage");
    (
        measured.user_time().num_microseconds() + measured.system_time().num_microseconds(),
        measured.max_rss(),
    )
}

fn summary(mut values: Vec<u64>) -> serde_json::Value {
    assert_eq!(values.len(), profile::SAMPLES);
    values.sort_unstable();
    let percentile = |p: usize| values[(p * values.len()).div_ceil(100) - 1];
    json!({"p50_ns": percentile(50), "p95_ns": percentile(95), "p99_ns": percentile(99)})
}

fn number(input: &mut &[u8]) -> std::io::Result<u64> {
    let mut bytes = [0; 8];
    input.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

#[test]
#[ignore = "Linux only. Run alone with a reviewed isolated-x264 --release --features profile"]
fn signed_cpu_encoder_cost() -> Result<(), Error> {
    use std::os::unix::fs::DirBuilderExt;
    let worker = PathBuf::from(std::env::var_os("VIBESHINE_TEST_X264_WORKER").unwrap());
    let before_reference = usage(UsageWho::RUSAGE_CHILDREN).0;
    let direct = Command::new(&worker).arg("--reference-profile").output()?;
    assert!(
        direct.status.success(),
        "build the example with --features profile"
    );
    let after_reference = usage(UsageWho::RUSAGE_CHILDREN);
    let mut reference = direct.stdout.as_slice();
    let file = crate::tests::Database::new();
    let database = Database::open(&file.0)?;
    let dir = Temporary(file.0.with_extension("x264-profile"));
    fs::DirBuilder::new().mode(0o700).create(&dir.0)?;
    let path = sign(&dir.0, &worker);
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let mut module = EncoderModule::open(&database)?;
    module.configure_playback(PluginSettings::new(database.clone()), &host, &path);
    let playback = &module.playback.as_ref().unwrap().provider;
    let pending = playback.review()?;
    assert_eq!(pending.status, Status::Pending);
    permissions::decide(
        &database,
        Decision {
            owner: pending.owner,
            artifact: pending.artifact,
            scope: pending.scope,
            revision: pending.revision,
            action: Action::Approve,
            confirm_combinations: vec![],
            optional: vec![],
        },
    )?;
    let mut native = Vec::with_capacity(profile::SAMPLES);
    let mut isolated = Vec::with_capacity(profile::SAMPLES);
    let mut coded = 0;
    let mut index = 0;
    let scope = ProviderScope::new(Logger::stderr("cpu-profile"));
    let format = profile::settings();
    let before_child = usage(UsageWho::RUSAGE_CHILDREN);
    let before_host = usage(UsageWho::RUSAGE_SELF);
    let started = Instant::now();
    let mut session = playback.open("x264", &format, &scope.context())?;
    let startup_us = started.elapsed().as_micros();
    profile::measure(session.as_mut(), |elapsed, packet| {
        let expected = number(&mut reference)?;
        let length = number(&mut reference)? as usize;
        assert_eq!(length, packet.bytes.len());
        let (bytes, tail) = reference.split_at(length);
        assert!(bytes == packet.bytes, "worker changed picture {index}");
        reference = tail;
        if index >= profile::WARMUP {
            native.push(expected);
            isolated.push(elapsed);
        }
        index += 1;
        coded += length;
        Ok(())
    })?;
    assert!(reference.is_empty());
    assert!(session.cleanup().is_ok());
    drop(session);
    let after_child = usage(UsageWho::RUSAGE_CHILDREN);
    let after_host = usage(UsageWho::RUSAGE_SELF);
    assert!(after_child.0 > before_child.0);
    println!(
        "CPU_ENCODER_COST {}",
        json!({
            "debug_assertions": cfg!(debug_assertions),
            "warmup": profile::WARMUP,
            "samples": profile::SAMPLES,
            "matched": index,
            "input_bytes_each": format.width * format.height * 4,
            "total_coded_bytes": coded,
            "reference": summary(native),
            "worker": summary(isolated),
            "startup_us": startup_us,
            "reference_process_cpu_us": after_reference.0 - before_reference,
            "host_process_cpu_us": after_host.0 - before_host.0,
            "reaped_children_cpu_us": after_child.0 - before_child.0,
            "reference_peak_kib": after_reference.1,
            "max_child_peak_kib": after_child.1,
            "host_peak_kib": after_host.1,
        })
    );
    Ok(())
}
