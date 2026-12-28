//! The viewer and its plugins must sample the same runtime clocks.
use super::*;

#[derive(Default, serde::Serialize)]
#[repr(C)]
struct CaptureClock {
    offset_us: i64,
    uncertainty_us: u64,
    generation: u64,
}

unsafe extern "C" {
    fn ml_frame_clock() -> u64;
    fn ml_capture_clock(host: u64, out: *mut CaptureClock) -> std::ffi::c_int;
}

pub(super) struct Clock;

impl Endpoint for Clock {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            // SAFETY: transport.c reads the process monotonic clock without arguments.
            "frame_clock" => json(unsafe { ml_frame_clock() }),
            "capture_clock" => {
                let host: u64 = parse(input)?;
                let mut clock = CaptureClock::default();
                // SAFETY: StreamingCaptureClock layout matches capture_clock.h and the
                // runtime locks its tracker while writing the borrowed output.
                let ready = unsafe { ml_capture_clock(host, &mut clock) };
                json((ready != 0).then_some(clock))
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
#[test]
fn clock_only_needs_no_application() {
    let mut clock = open(br#"{"clock":true}"#, None).unwrap();
    assert!(clock.call("main", b"").is_err());
    let before: u64 = parse(&clock.call("frame_clock", b"").unwrap()).unwrap();
    assert!(clock.call("capture_clock", b"-1").is_err());
    assert_eq!(clock.call("capture_clock", b"0").unwrap(), b"null");
    let after: u64 = parse(&clock.call("frame_clock", b"").unwrap()).unwrap();
    assert!(after >= before && after > 0);
}
