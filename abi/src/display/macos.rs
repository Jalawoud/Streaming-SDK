//! Keep the private Core Graphics identity in the SDK snapshot. No ID from
//! the wire can substitute a different display between selection and opening.
use super::*;
use engine::macos::{self as screen, CaptureOutput, MacCapture};
use host::{lifecycle::ProviderScope, stream::CaptureProvider};
use serde::Serialize;
use serde_json::Value;
use std::{sync::mpsc, thread, time::Duration};

fn describe(output: CaptureOutput) -> Value {
    object!({"display_id":output.display_id,"width":output.width,"height":output.height})
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scale {
    width: u32,
    height: u32,
    fps: u32,
}

struct Running {
    capture: MacCapture,
    scope: ProviderScope,
}

pub(super) struct Runtime {
    gate: Gate,
    selected: Option<CaptureOutput>,
    running: Option<Running>,
}

impl Runtime {
    pub(super) fn new(gate: Gate) -> Self {
        Self {
            gate,
            selected: None,
            running: None,
        }
    }

    fn output(&self) -> Result<CaptureOutput> {
        self.selected
            .ok_or_else(|| Error::invalid("select a macOS output first"))
    }

    fn close(&mut self) -> Result<()> {
        let mut failed = None;
        if let Some(mut running) = self.running.take() {
            running.scope.finish_with(|| {
                running.capture.cleanup().inspect_err(|failure| {
                    failed = Some(Error::failed(failure.reason()));
                })
            });
        }
        failed.map_or(Ok(()), Err)
    }

    fn start(&mut self, input: &[u8]) -> Result<()> {
        if self.running.is_some() {
            return Err(Error::invalid("macOS capture already open"));
        }
        let output = self.output()?;
        let scale: Scale = parse(input)?;
        let gate = &self.gate;
        gate.authorize("macos.open", describe(output), &scale)?;
        gate.check_cancel()?;
        let scope = ProviderScope::new(gate.display_log.clone());
        let start = || {
            MacCapture::open_pinned(
                &output,
                scale.width,
                scale.height,
                scale.fps,
                &scope.context(),
            )
            .map_err(Error::failed)
        };
        let capture = if gate.watch_cancel {
            // ScreenCaptureKit polls the SDK's cancellation token during startup.
            let stop = scope.stop_handle();
            thread::scope(|threads| -> Result<MacCapture> {
                let (finish, waiting) = mpsc::channel::<()>();
                thread::Builder::new().spawn_scoped(threads, move || {
                    while waiting.recv_timeout(Duration::from_millis(20))
                        == Err(mpsc::RecvTimeoutError::Timeout)
                    {
                        if gate.cancelled() {
                            stop.cancel();
                            return;
                        }
                    }
                })?;
                let result = start();
                drop(finish);
                result
            })?
        } else {
            start()?
        };
        if scope.context().cancellation().is_cancelled() {
            return Err(Error::failed("macOS capture startup cancelled"));
        }
        gate.check_cancel()?;
        scope.started();
        self.running = Some(Running { capture, scope });
        Ok(())
    }

    fn next(&mut self) -> Result<Vec<u8>> {
        let output = describe(self.output()?);
        let active = self
            .running
            .as_mut()
            .ok_or_else(|| Error::invalid("macOS capture is closed"))?;
        self.gate.poll(
            output,
            &mut active.capture,
            std::convert::identity,
            Error::failed,
        )
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl Display {
    pub(super) fn platform(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let rt = &mut self.runtime;
        match method {
            "macos.select" => {
                if rt.running.is_some() {
                    return Err(Error::invalid("close macOS capture before selecting again"));
                }
                let id: Option<u32> = parse(input)?;
                rt.selected.take();
                rt.gate.authorize(method, id, ())?;
                let selected = CaptureOutput::select(id).map_err(Error::failed)?;
                rt.selected = Some(selected);
                return json(describe(selected));
            }
            "macos.open" => rt.start(input)?,
            _ => {
                empty(input)?;
                match method {
                    "macos.input" => return json(MacCapture::input()),
                    "macos.clock_ns" => return json(screen::capture_clock_ns()),
                    "macos.access" => {
                        rt.gate.authorize(method, "screen_recording", ())?;
                        return json(screen::has_screen_capture_access());
                    }
                    "macos.outputs" => {
                        rt.gate.authorize(method, "active_displays", ())?;
                        return json(
                            screen::active_outputs()
                                .map_err(Error::failed)?
                                .into_iter()
                                .map(describe)
                                .collect::<Vec<_>>(),
                        );
                    }
                    "capture.next" => {
                        let result = rt.next();
                        if result.is_err() {
                            let _ = rt.close();
                        }
                        return result;
                    }
                    "capture.close" => rt.close()?,
                    "retire" => {
                        rt.selected.take();
                        rt.close()?;
                    }
                    _ => return Err(Error::unsupported()),
                }
            }
        }
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_approval_and_a_pinned_selection() {
        let mut e = open(
            b"{}",
            Some(Peer::new(|m, input| {
                assert_eq!(m, "display.authorize");
                let data: Value = parse(input)?;
                assert_eq!(data["method"], "macos.select");
                assert_eq!(data["source"], 5);
                json(false)
            })),
        )
        .unwrap();
        assert_eq!(
            e.call("macos.input", &[]).unwrap(),
            json(MacCapture::input()).unwrap()
        );
        assert_eq!(e.call("macos.select", b"5").unwrap_err().code, 2);
        assert_eq!(
            e.call("macos.open", br#"{"width":800,"height":600,"fps":60}"#)
                .unwrap_err()
                .code,
            1
        );
        e.call("retire", &[]).unwrap();
    }
}
