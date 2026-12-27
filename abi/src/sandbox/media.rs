//! Dedicated Linux media workers. The host and worker each receive a private
//! socket end. Descriptor handoff stays inside the SDK.
use super::*;
use ::sandbox::{Sandbox, WorkerProcess};
use std::os::{
    fd::{AsRawFd, OwnedFd},
    unix::net::UnixStream,
};

enum Channel {
    Encoder(Box<dyn Endpoint>),
    Processor(Box<dyn Endpoint>),
}

pub(super) struct Media {
    // Close the control transport before the worker's normal Drop retirement.
    channel: Option<Channel>,
    pub worker: WorkerProcess<Supervisor>,
}

impl Media {
    pub fn spawn(
        launch: Sandbox<'_, Supervisor>,
        resources: &resources::Resources,
        approval: Supervisor,
    ) -> Result<Self> {
        let (control, child) = UnixStream::pair()?;
        let pair = resources
            .encoder_channel
            .as_ref()
            .map(|_| UnixStream::pair())
            .transpose()?;
        let mut launch = launch;
        let logger = launch.logger.clone();
        launch.resources.encoder_channel = pair.as_ref().map(|(_, child)| child);
        let input = OwnedFd::from(child.try_clone()?);
        let output = OwnedFd::from(child);
        let worker = launch
            .spawn(input.into(), output.into())
            .map_err(Error::failed)?;
        let channel = if let (Some(encoder), Some((media, child))) =
            (&resources.encoder_channel, pair)
        {
            drop(child);
            let config = json(json!({"provider":"worker","diagnostics":true,"channels":{
                "control_fd":control.as_raw_fd(), "media_fd":media.as_raw_fd(), "timeout_ms":encoder.timeout_ms
            }}))?;
            let diagnostic = Peer::new(move |method, bytes| {
                use host::logging::Diagnostic;
                if method != "encoder.diagnostic" {
                    return Err(Error::unsupported());
                }
                match parse(bytes)? {
                    Diagnostic::Warning(warning) => logger.record_warning(warning)?,
                    Diagnostic::Failure(failure) => logger.record(failure)?,
                    Diagnostic::Log(record) => logger.record_log(record)?,
                }
                Ok(Vec::new())
            });
            Channel::Encoder(crate::encoder::open(&config, Some(diagnostic))?)
        } else {
            let processor = resources
                .processor
                .as_ref()
                .ok_or_else(|| Error::invalid("missing media channel"))?;
            let config = json(json!({
                "socket":control.as_raw_fd(), "format":processor.format, "timeout_ms":processor.timeout_ms
            }))?;
            let gate = Peer::new(move |method, _| match method {
                "processor.active" => json(approval.active()),
                _ => Err(Error::unsupported()),
            });
            let mut endpoint = crate::capture::open(b"{}", Some(gate))?;
            endpoint.call("processor.open", &config)?;
            Channel::Processor(endpoint)
        };
        if !worker.active() {
            return Err(Error::failed("media worker approval withdrawn"));
        }
        worker.confirm();
        Ok(Self {
            worker,
            channel: Some(channel),
        })
    }

    pub fn exchange(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if !self.worker.active() {
            self.channel = None;
            return Err(Error::failed("media worker approval withdrawn"));
        }
        let channel = self
            .channel
            .as_mut()
            .ok_or_else(|| Error::invalid("media channel closed"))?;
        let result = match channel {
            Channel::Encoder(endpoint) => {
                let name = method
                    .strip_prefix("encoder.")
                    .ok_or_else(Error::unsupported)?;
                match name {
                    "descriptor" | "enumerate" | "probe" | "open" | "handoff" | "submit"
                    | "control" | "poll" | "output_due" | "drain" | "shutdown" | "cleanup" => {
                        endpoint.call(name, input)
                    }
                    _ => return Err(Error::unsupported()),
                }
            }
            Channel::Processor(endpoint) if method == "processor.process" => {
                endpoint.call(method, input)
            }
            _ => return Err(Error::unsupported()),
        };
        if !self.worker.active() {
            self.channel = None;
            return Err(Error::failed(
                "media worker approval withdrawn during exchange",
            ));
        }
        let stopped = match (&result, method) {
            (Err(error), _) => error.code == Error::failed("").code,
            (_, "encoder.shutdown" | "encoder.cleanup") => true,
            (Ok(bytes), "processor.process") => parse::<Value>(bytes)?["fence"].is_null(),
            _ => false,
        };
        if stopped {
            self.channel = None;
            self.worker.retire(false);
        }
        result
    }

    pub fn retire(mut self, report_exit: bool, deadline: Option<Instant>) -> Result<Vec<u8>> {
        self.channel = None;
        let status = match deadline {
            Some(at) => self.worker.retire_by(report_exit, at),
            None => self.worker.retire(report_exit),
        };
        json(status.map(|s| json!({"success":s.success(),"code":s.code()})))
    }
}
