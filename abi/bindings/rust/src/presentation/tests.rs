use super::*;
use std::{cell::RefCell, rc::Rc};
use timing_feed::StatsLayout;

struct Tag<'log>(&'log RefCell<String>, char);

impl<'frame> PresentHook<&'frame mut String, Rc<()>> for Tag<'_> {
    fn submit(
        &mut self,
        frame: &'frame mut String,
        next: impl FnOnce(&'frame mut String) -> Result<Submission, Rc<()>>,
    ) -> Result<Submission, Rc<()>> {
        self.0.borrow_mut().push(self.1);
        frame.push(self.1);
        let result = next(frame);
        self.0.borrow_mut().push(self.1.to_ascii_lowercase());
        result
    }
}

#[test]
fn nested_callbacks_borrow_frames_and_preserve_errors() {
    let mut frame = String::new();
    let log = RefCell::new(String::new());
    let error = Rc::new(());
    {
        let sink = |frame: &mut String| {
            assert_eq!(frame, "AB");
            log.borrow_mut().push('!');
            Err(error.clone())
        };
        let mut submit = with_present_hook(with_present_hook(sink, Tag(&log, 'B')), Tag(&log, 'A'));
        assert!(Rc::ptr_eq(&error, &submit(&mut frame).unwrap_err()));
    }
    assert_eq!(frame, "AB");
    assert_eq!(log.into_inner(), "AB!ba");
    assert_eq!(Rc::strong_count(&error), 1);
}

struct Control;
impl PresentHook<u8, u8> for Control {
    fn submit(
        &mut self,
        frame: u8,
        next: impl FnOnce(u8) -> Result<Submission, u8>,
    ) -> Result<Submission, u8> {
        match frame {
            0 => Ok(Submission::Skipped),
            1 => {
                assert_eq!(next(frame), Err(1));
                Ok(Submission::Accepted)
            }
            2 => panic!("hook"),
            3 => {
                let panic = catch_unwind(AssertUnwindSafe(|| next(frame))).unwrap_err();
                assert_eq!(panic.downcast_ref::<&str>(), Some(&"downstream"));
                Err(3)
            }
            _ => next(frame),
        }
    }
}

#[test]
fn callbacks_can_skip_recover_or_propagate_panics_and_be_reused() {
    let calls = Cell::new(0);
    let sink = |frame| {
        calls.set(calls.get() + 1);
        match frame {
            1 => Err(1),
            3 | 4 => panic!("downstream"),
            _ => Ok(Submission::Accepted),
        }
    };
    let mut submit = with_present_hook(sink, Control);
    assert_eq!(submit(0), Ok(Submission::Skipped));
    assert_eq!(calls.get(), 0);
    assert_eq!(submit(1), Ok(Submission::Accepted));
    let hook_panic = catch_unwind(AssertUnwindSafe(|| submit(2))).unwrap_err();
    assert_eq!(hook_panic.downcast_ref::<&str>(), Some(&"hook"));
    assert_eq!(submit(3), Err(3));
    let sink_panic = catch_unwind(AssertUnwindSafe(|| submit(4))).unwrap_err();
    assert_eq!(sink_panic.downcast_ref::<&str>(), Some(&"downstream"));
    assert_eq!(submit(5), Ok(Submission::Accepted));
    assert_eq!(calls.get(), 4);
}

#[test]
fn layout_distinguishes_default_from_empty_document() {
    assert!(StatsLayout::parse(b"").is_err());
    assert_eq!(
        StatsLayout::default().renderer_bytes(),
        &[100, 6, 10, 11, 0, 0]
    );
    let layout = br#"{"contract":"stats-layout/1","scale_percent":125,"rows":["glass_estimate","cpu_prepare"]}"#;
    assert_eq!(
        StatsLayout::parse(layout).unwrap().renderer_bytes(),
        &[125, 11, 4, 0, 0, 0]
    );
    let invalid = br#"{"contract":"stats-layout/1","scale_percent":125,"rows":["glass_estimate","capture_latency_estimate"]}"#;
    assert_eq!(
        StatsLayout::parse(invalid).unwrap_err(),
        "duplicate stats row"
    );
}

#[cfg(feature = "json")]
#[test]
fn timing_snapshot_round_trips_through_the_sdk() {
    use timing_feed::{CONTRACT, CaptureEndpoint, StreamStats, TimingSnapshot};
    let mut viewer = crate::Endpoint::open("viewer", b"{}").unwrap();
    let contract = viewer.call_json_empty::<String>("timing.contract").unwrap();
    assert_eq!(contract, CONTRACT);
    let snapshot = serde_json::json!({
        "contract": contract, "observed_us": u64::MAX, "epoch": 7, "presenter": "dxgi",
        "stream_fps": 60, "output_mode_hz": 120, "buffer_busy_skips": 0,
        "capture_latency": {
            "endpoint":"dxgi_refresh_estimate", "median_us":42, "p95_us":49,
            "uncertainty_us":3, "eligible":99, "displayed":98
        }
    });
    let mut snapshot: TimingSnapshot = viewer.call_json("timing.snapshot", &snapshot).unwrap();
    assert_eq!(snapshot.observed_us, u64::MAX);
    assert_eq!(
        snapshot.capture_latency.as_ref().unwrap().endpoint,
        CaptureEndpoint::DxgiRefreshEstimate
    );
    assert!(snapshot.graph_frames.is_empty());
    snapshot.stream_stats = Some(StreamStats {
        gpu_draw_us: 1,
        ..Default::default()
    });
    let json: serde_json::Value = viewer.call_json("timing.snapshot", &snapshot).unwrap();
    assert!(json["stream_stats"].get("gpu_draw_us").is_none());
    assert!(json.get("fixed_refresh").is_none());
}
