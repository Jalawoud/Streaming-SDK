//! All answers in this mode arrive over the real launcher pipe from the
//! Tsuki controller_worker test. No local approval helper is installed.
use super::*;
use std::sync::atomic::AtomicBool;

const TIMEOUT: Duration = Duration::from_secs(10);

impl Hook {
    fn reviewed(&mut self, step: u64, request: Value, approved: bool) {
        assert!(self.request(step, request).is_none());
        assert!(self.scope.waiting());
        let start = Instant::now();
        loop {
            if let Some((tag, output)) = self.scope.complete(&self.stop) {
                assert_eq!(output.is_some(), approved, "unexpected launcher decision");
                self.plugin
                    .result(tag, approved, output.as_deref().unwrap_or_default());
                return;
            }
            assert!(start.elapsed() < TIMEOUT, "no launcher decision");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_connected(&self, expected: bool) {
        let start = Instant::now();
        while self.scope.test_connected() != expected {
            assert!(start.elapsed() < TIMEOUT, "launcher state mismatch");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn effects(
    owner: &mut Broker,
    devices: &[controls::Analog; 2],
    limited: bool,
    stage: &str,
) -> Result<()> {
    let (x, low, high, trigger) = if limited {
        (0, 400, 800, 200)
    } else {
        (1638, 1000, 2000, 500)
    };
    // SAFETY: copied scalar requests to the broker. Its test build checks
    // the full virtual-only topology before any delivery.
    unsafe {
        ml_motors(0, 1000, 2000);
        ml_motors(1, 1000, 2000);
        ml_triggers(0, 500, 0);
    }
    read(owner, x)?;
    assert_eq!(devices[0].motors(), (low << 16) | high);
    assert_eq!(devices[0].triggers(), trigger << 16);
    assert_eq!(devices[1].motors(), (1000 << 16) | 2000);
    println!(
        "test-effects trim {stage} lx={x} motors={low}/{high} trigger={trigger}/0 other=1000/2000"
    );
    Ok(())
}

pub(super) fn run(
    manager: &Arc<Manager>,
    devices: &[controls::Analog; 2],
    assist: &Path,
    digest: [u8; 32],
) -> Result<()> {
    println!("\ntest-image trim {}", hex::encode(digest));
    crate::viewer::listen(Arc::new(AtomicBool::new(false)))?;
    let viewer = Arc::new(Viewer::default());
    let mut owner = Broker::open(
        None,
        Some(Factory::<Controllers>::isolated_fixture(assist)?),
    )?;
    read(&mut owner, 1638)?;
    let snapshot = json!({"op":"snapshot"});
    let mut denied = Hook::connect(manager, &viewer, true)?;
    denied.wait_connected(true);
    denied.reviewed(1, snapshot.clone(), false);
    assert!(denied.request(2, Value::Null).is_none());
    drop(denied);
    for approved in [false, true] {
        let mut hook = Hook::connect(manager, &viewer, true)?;
        hook.reviewed(1, snapshot.clone(), true);
        owner.refresh_controls(&viewer.controllers);
        read(&mut owner, 1638)?;
        let activity = hook
            .request(2, snapshot.clone())
            .expect("approved projection");
        assert_eq!(
            serde_json::from_slice::<Value>(&activity)?,
            json!({"version":1,"controller":{"left":5,"right":50}})
        );
        hook.reviewed(
            3,
            json!({"op":"controller","deadzone":10,"rumble":40}),
            approved,
        );
        if approved {
            effects(&mut owner, devices, true, "approved")?;
            // Qt sends the live session revocation only after reading the
            // measured result above. Keep the worker open while rechecking.
            hook.wait_connected(false);
            effects(&mut owner, devices, false, "revoked")?;
        } else {
            effects(&mut owner, devices, false, "denied")?;
        }
    }
    Ok(())
}
