//! Verified application handoff or launch through a pinned owner. No
//! profile selector, PID, command or native handle is accepted on the wire.
use super::*;
mod owner;
use host::{
    application::windows::{Activity, ActivityReader, JobLimiter},
    frame_limiter::FrameRate,
};
use std::{
    num::NonZeroUsize,
    os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle},
    sync::Arc,
};

#[derive(Default)]
enum Handoff {
    #[default]
    Ready,
    Unconfirmed,
    Accepted {
        process: Option<WeakResource>,
        job: WeakResource,
    },
}

#[derive(Default)]
pub(super) struct Desktop {
    activity: Activity,
    handoff: Handoff,
    managed: Option<owner::Running>,
    used: Option<WeakResource>,
}

fn registered(name: &str, kind: &str) -> Result<Resource> {
    let handle = resource(name, kind)?;
    if handle.len() != 0 || handle.address().get() == usize::MAX {
        return Err(Error::invalid("expected an opaque verified Windows handle"));
    }
    Ok(handle)
}

fn limit(peer: Peer) -> JobLimiter {
    Arc::new(move |context, job, activity, rate| {
        let current = activity
            .generation()
            .ok_or_else(|| io::Error::other("desktop inactive"))?;
        let handle = job
            .upgrade()
            .ok_or_else(|| io::Error::other("desktop job retired"))?;
        let address = NonZeroUsize::new(handle.as_raw_handle().expose_provenance())
            .ok_or_else(|| io::Error::other("invalid job handle"))?;
        let input = serde_json::to_vec(&serde_json::json!({
            "generation":current,
            "millihertz":rate.millihertz(),
        }))?;
        if context.cancellation().is_cancelled() {
            return Err(io::Error::other("provider retired"));
        }
        let response = peer
            .invoke_borrowed(
                "application.windows.limit",
                &input,
                &[View::new("job", "win32.job", address, 0)],
            )
            .map_err(|_| io::Error::other("desktop limiter callback failed"))?;
        serde_json::from_slice::<()>(&response)
            .map_err(|_| io::Error::other("invalid desktop limiter acknowledgement"))
    })
}

// Observe one launch from other threads without keeping a job, controller,
// peer, or provider scope alive. Dropping the attempt cancels its request.
#[derive(Clone)]
pub(super) struct Observer {
    activity: ActivityReader,
    request: LaunchRequest,
}

impl Endpoint for Observer {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "windows.generation" => {
                parse::<Empty>(input)?;
                // The owner may already be starting a different application.
                // Check this attempt after reading the shared generation.
                let generation = self.activity.generation();
                json(generation.filter(|_| !self.request.is_cancelled()))
            }
            "is_cancelled" => {
                parse::<Empty>(input)?;
                json(self.request.is_cancelled())
            }
            _ => Err(Error::unsupported()),
        }
    }
}

impl Desktop {
    pub(super) fn observer(&self, request: &LaunchRequest) -> Shared {
        Shared::new(Observer {
            activity: self.activity.reader(),
            request: request.clone(),
        })
    }

    pub(super) fn launch(
        &mut self,
        attempt: &control::Attempt,
        scope: &ProviderScope,
        provider: &Provider,
        decision: &mut Decision,
    ) -> Result<ProviderResult<()>> {
        let request = attempt.request();
        let job = registered("application.job", "win32.job")?;
        let registration = resource("application.launch", "win32.launch")?;
        if self
            .used
            .as_ref()
            .is_some_and(|entry| entry.matches(&registration))
        {
            return Err(Error::invalid("desktop launch registration already used"));
        }
        self.used = Some(registration.identity());
        self.handoff = Handoff::Unconfirmed;
        let running = self.managed.insert(owner::start(
            registration,
            request,
            &scope.context(),
            &provider.peer,
        )?);
        if request.is_cancelled() {
            return Err(io::Error::other("desktop startup cancelled").into());
        }
        let process = NonZeroUsize::new(running.process.as_raw_handle().expose_provenance())
            .ok_or_else(|| io::Error::other("invalid process handle"))?;
        let reply = provider.peer.invoke_with(
            "application.windows.created",
            &json(serde_json::json!({"app_id":request.app_id}))?,
            &[
                View::new("process", "win32.process", process, 0),
                View::new("job", "win32.job", job.address(), 0),
            ],
            |method, input| owner::cancelled(request, method, input),
        );
        let result = provider.accept(
            "application.windows.created",
            reply,
            decision,
            |_: &(), _| true,
        );
        if result.is_ok() {
            self.handoff = Handoff::Accepted {
                process: None,
                job: job.identity(),
            };
        }
        Ok(result)
    }

    fn live_job(&self) -> Result<Resource> {
        let Handoff::Accepted {
            process,
            job: expected,
        } = &self.handoff
        else {
            return Err(Error::invalid("application handoff required"));
        };
        let job = registered("application.job", "win32.job")?;
        if let Some(process) = process
            && !process.matches(&registered("application.process", "win32.process")?)
        {
            return Err(Error::invalid("application process changed"));
        }
        if !expected.matches(&job) {
            return Err(Error::invalid("application registration changed"));
        }

        if self.managed.is_some()
            && !self.used.as_ref().is_some_and(|registration| {
                resource("application.launch", "win32.launch")
                    .is_ok_and(|current| registration.matches(&current))
            })
        {
            return Err(Error::invalid("desktop launch authority changed"));
        }
        Ok(job)
    }

    pub(super) fn retire(&mut self) {
        self.managed = None;
        self.activity.set_connected(false);
        self.handoff = Handoff::Ready;
    }

    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        active: Option<&(control::Attempt, ProviderScope)>,
        launched: bool,
        provider: Option<&Provider>,
    ) -> Result<Vec<u8>> {
        let (attempt, scope) = active.ok_or_else(|| Error::invalid("no application scope"))?;
        let provider = provider.ok_or_else(|| Error::invalid("application provider required"))?;
        if !launched || attempt.request().is_cancelled() {
            return Err(Error::invalid("no active application"));
        }
        match method {
            "windows.connected" => {
                self.activity.set_connected(parse(input)?);
                json(self.activity.reader().generation())
            }
            "windows.generation" => {
                parse::<Empty>(input)?;
                json(self.activity.reader().generation())
            }
            "windows.handoff" => {
                parse::<Empty>(input)?;
                if !matches!(self.handoff, Handoff::Ready) {
                    return Err(Error::invalid("application already handed off"));
                }
                let process = registered("application.process", "win32.process")?;
                let job = registered("application.job", "win32.job")?;
                // Do not replay an effect if the peer failed after taking action.
                self.handoff = Handoff::Unconfirmed;
                let reply = provider
                    .peer
                    .invoke_borrowed(
                        "application.windows.handoff",
                        &json(serde_json::json!({"app_id":attempt.request().app_id}))?,
                        &[
                            View::new("process", "win32.process", process.address(), 0),
                            View::new("job", "win32.job", job.address(), 0),
                        ],
                    )
                    .map_err(|_| Error::failed("application handoff failed"))?;
                parse::<()>(&reply)
                    .map_err(|_| Error::failed("invalid application handoff acknowledgement"))?;
                self.handoff = Handoff::Accepted {
                    process: Some(process.identity()),
                    job: job.identity(),
                };
                json(())
            }
            "windows.input" | "windows.feedback" => {
                let _job = self.live_job()?;
                if self.activity.reader().generation().is_none() {
                    return Err(Error::invalid("desktop disconnected"));
                }
                self.managed
                    .as_mut()
                    .ok_or_else(Error::unsupported)?
                    .filter(
                        if method == "windows.input" {
                            "input"
                        } else {
                            "feedback"
                        },
                        input,
                    )
            }
            "windows.limit" => {
                let rate = FrameRate::from_millihertz(parse(input)?)
                    .ok_or_else(|| Error::invalid("invalid frame rate"))?;
                let job = self.live_job()?;
                // SAFETY: the registered win32.job contract requires a valid
                // duplicable HANDLE to this application's verified job, held by
                // the trusted owner until the last registration clone drops.
                let borrowed = unsafe {
                    BorrowedHandle::borrow_raw(std::ptr::with_exposed_provenance_mut(
                        job.address().get(),
                    ))
                };
                let owned: Arc<OwnedHandle> = Arc::new(borrowed.try_clone_to_owned()?);
                let limiter = self
                    .managed
                    .as_ref()
                    .map(|m| m.limiter.clone())
                    .unwrap_or_else(|| limit(provider.peer.clone()));
                limiter(
                    &scope.context(),
                    Arc::downgrade(&owned),
                    self.activity.reader(),
                    rate,
                )?;
                json(())
            }
            _ => Err(Error::unsupported()),
        }
    }
}
