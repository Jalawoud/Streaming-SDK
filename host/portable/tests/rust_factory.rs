use std::sync::atomic::{AtomicUsize, Ordering};
use vibeshine_portable::{bindings::*, export_plugin, ffi::*};

struct Controller(u16);

impl Plugin for Controller {
    fn prepare(&mut self, _: &Stream, _: Services<'_>) -> Reply<Plan> {
        self.0 += 1;
        Ok(Completion::fulfilled(Plan {
            stick_deadzone: Some(self.0),
            ..Plan::default()
        }))
    }
}

export_plugin!(|| Ok(Controller(0)));

#[test]
fn linked_factory_creates_independent_instances() {
    let mut warning = None;
    // SAFETY: the SDK macro exports a linked, owned v1 instance each time.
    let mut first = unsafe { Host::create(vibeshine_plugin_v1) }.unwrap();
    let mut second =
        unsafe { Host::create_with(vibeshine_plugin_v1, |d| warning = Some(d)) }.unwrap();
    assert_eq!(warning, None);
    let stream = Stream::default();
    assert_eq!(
        first.prepare(&stream).unwrap().value.stick_deadzone,
        Some(1)
    );
    assert_eq!(
        first.prepare(&stream).unwrap().value.stick_deadzone,
        Some(2)
    );
    assert_eq!(first.close().unwrap().outcome, Outcome::Fulfilled);
    assert_eq!(
        second.prepare(&stream).unwrap().value.stick_deadzone,
        Some(1)
    );
    assert_eq!(second.close().unwrap().outcome, Outcome::Fulfilled);
}

#[test]
fn failed_factory_transfers_no_instance() {
    unsafe extern "C" fn unavailable(_: u32, _: usize, _: *mut vs_plugin) -> vs_status {
        VS_UNAVAILABLE
    }

    let mut warning = None;
    // SAFETY: this factory returns a valid failure without touching the table.
    let result = unsafe { Host::create_with(unavailable, |d| warning = Some(d)) };
    assert_eq!(result.err().unwrap().status, Status::Unavailable);
    assert_eq!(warning, None);
}

#[test]
fn rejected_table_keeps_startup_failure_and_reports_cleanup_once() {
    static CLOSES: AtomicUsize = AtomicUsize::new(0);
    struct Rejected;
    impl Plugin for Rejected {
        fn close(&mut self) -> Reply<()> {
            CLOSES.fetch_add(1, Ordering::Relaxed);
            Err(
                Error::new(Status::Failed, "Device busy", "Release unconfirmed")
                    .with_audit_id(8702),
            )
        }
    }

    unsafe extern "C" fn oversized(abi: u32, size: usize, out: *mut vs_plugin) -> vs_status {
        // SAFETY: the runtime supplies writable storage for a full table.
        let status = unsafe { export(abi, size, out, || Ok(Rejected)) };
        if status == VS_OK {
            // Simulate an unsupported size without writing past the table.
            unsafe { (*out).struct_size += 1 };
        }
        status
    }

    let mut warning = None;
    // SAFETY: the fixture supplies a valid context and destructor even
    // though the runtime will reject the advertised table size.
    let result = unsafe { Host::create_with(oversized, |d| warning = Some(d)) };
    assert_eq!(result.err().unwrap().status, Status::Incompatible);
    assert_eq!(CLOSES.load(Ordering::Relaxed), 1);
    assert_eq!(
        warning,
        Some(Diagnostic::new("Device busy", "Release unconfirmed").with_audit_id(8702))
    );
    // Even a panicking logger cannot replace the original startup error.
    let result = unsafe { Host::create_with(oversized, |_| panic!("logger unavailable")) };
    assert_eq!(result.err().unwrap().status, Status::Incompatible);
    assert_eq!(CLOSES.load(Ordering::Relaxed), 2);
}
