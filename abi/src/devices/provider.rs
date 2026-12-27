use super::*;
use host::{
    lifecycle::{CleanupFailure, CleanupResult},
    logging::{FailureAction, Warning},
    outcome::{Decision, report_violation},
    stream::{GamepadFeedback, InputProvider, ProviderResult},
};

#[derive(Deserialize, Serialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    Usbip {
        profile: Option<portable::Profile>,
        #[serde(default)]
        audio: usb::Audio,
        #[serde(default)]
        desktop_callback: bool,
    },
    #[cfg(target_os = "linux")]
    Linux {
        #[serde(default)]
        gamepad: host::client::GamepadMode,
        #[serde(default)]
        pcm_negotiated: bool,
        player_one: Option<linux::Player>,
    },
    #[cfg(any(windows, target_os = "macos"))]
    Desktop { member: String },
    #[cfg(target_os = "macos")]
    Macusbip {
        member: String,
        profile: Option<portable::Profile>,
        #[serde(default)]
        xbox_route: portable::XboxRoute,
        #[serde(default)]
        audio: usb::Audio,
    },
    #[cfg(target_os = "macos")]
    MacusbipCallback {
        profile: Option<portable::Profile>,
        #[serde(default)]
        xbox_route: portable::XboxRoute,
        #[serde(default)]
        audio: usb::Audio,
    },
}

// Optional downstream desktop provider for the SDK's controller wrapper.
struct Desktop {
    host: Host,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    ok: bool,
    result: Option<Vec<GamepadFeedback>>,
    #[serde(default)]
    decision: Decision,
}

impl Desktop {
    fn invoke(
        &self,
        method: &str,
        input: &[u8],
        d: &mut Decision,
    ) -> ProviderResult<Vec<GamepadFeedback>> {
        let reply = self
            .host
            .peer
            .invoke(method, input)
            .and_then(|data| parse::<Reply>(&data));
        if let Ok(reply) = reply {
            if let Err(reason) = reply.decision.check_result(reply.ok) {
                report_violation(
                    &self.host.logger,
                    method,
                    reason,
                    "The desktop callback result was rejected",
                );
            } else if !reply.ok && reply.result.is_none() {
                *d = reply.decision;
                return Err("desktop operation failed".into());
            } else if reply.ok
                && reply.result.is_some() == (method == "devices.desktop.feedback")
                && reply
                    .result
                    .as_ref()
                    .is_none_or(|batch| batch.iter().all(|f| f.pad < 16))
            {
                *d = reply.decision;
                return Ok(reply.result.unwrap_or_default());
            }
        }
        *d = Decision::explained(
            &self.host.logger,
            Warning::new(
                "Desktop input unavailable",
                "The desktop callback failed or supplied an invalid result",
                "The requested operation could not be confirmed",
            )
            .for_operation(method, FailureAction::FailOperation),
        );
        Err("invalid desktop response".into())
    }
}

impl InputProvider for Desktop {
    fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
        if !self.enabled {
            *d = Decision::explained(
                &self.host.logger,
                Warning::new(
                    "Desktop input skipped",
                    "No desktop provider was configured",
                    "Only USB/IP controllers can receive input",
                )
                .for_operation("devices.desktop.apply", FailureAction::Degrade),
            );
            return Ok(());
        }
        self.invoke("devices.desktop.apply", &json(event)?, d)
            .map(|_| ())
    }

    fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
        if !self.enabled {
            return Ok(d.fulfill(vec![]));
        }
        self.invoke("devices.desktop.feedback", &[], d)
    }

    fn cleanup(&mut self) -> CleanupResult {
        if self.enabled {
            self.host
                .peer
                .invoke("devices.desktop.cleanup", &[])
                .and_then(|bytes| empty(&bytes))
                .map_err(|_| CleanupFailure::new("Desktop input cleanup failed"))?;
        }
        Ok(())
    }
}

pub(super) struct Session {
    host: Host,
    source: Source,
    provider: Option<Box<dyn InputProvider>>,
    usb: usb::Usb,
}

impl Session {
    fn reply<T: Serialize>(
        &self,
        method: &str,
        result: ProviderResult<T>,
        decision: Decision,
    ) -> Result<Vec<u8>> {
        if let Err(reason) = decision.check_result(result.is_ok()) {
            report_violation(
                &self.host.logger,
                method,
                reason,
                "The input result was not confirmed",
            );
            return Err(Error::failed(reason));
        }
        json(object!({"ok":result.is_ok(),"decision":decision,"result":result.ok()}))
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let mut decision = Decision::default();
        match method {
            "provider.apply" => {
                let event = event(input)?;
                #[cfg(target_os = "linux")]
                if matches!(
                    &self.source,
                    Source::Linux {
                        gamepad: host::client::GamepadMode::Disabled,
                        ..
                    }
                ) && event.controller_slot().is_some()
                {
                    return Err(Error::failed("controllers disabled on this Linux provider"));
                }
                self.host.authorize(method, &self.source, event)?;
                let result = self.provider.as_mut().unwrap().apply(event, &mut decision);
                self.reply(method, result, decision)
            }
            "provider.feedback" => {
                empty(input)?;
                self.host.authorize(method, &self.source, ())?;
                let result = self.provider.as_mut().unwrap().poll_feedback(&mut decision);
                self.reply(method, result, decision)
            }
            _ => self.usb.call(&self.host, method, input),
        }
    }

    fn close(&mut self) -> Result<()> {
        if let Some(mut provider) = self.provider.take()
            && let Err(e) = provider.cleanup()
        {
            e.warn(
                &self.host.logger,
                "Input cleanup was incomplete",
                "The provider was retired",
            );
            return Err(Error::failed(e.reason()));
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl Devices {
    fn start(&mut self, source: Source) -> Result<Session> {
        let host = self.host()?.clone();
        host.authorize("provider.open", "input", &source)?;
        let mut usb = usb::Usb::default();
        let provider: Box<dyn InputProvider> = match &source {
            Source::Usbip {
                profile,
                audio,
                desktop_callback,
            } => {
                let desktop = Desktop {
                    host: host.clone(),
                    enabled: *desktop_callback,
                };
                usb.start(&host, desktop, *profile, *audio)
            }
            #[cfg(target_os = "linux")]
            Source::Linux {
                gamepad,
                pcm_negotiated,
                player_one,
            } => self
                .linux
                .start(&host, *gamepad, *pcm_negotiated, *player_one)?,
            #[cfg(any(windows, target_os = "macos"))]
            Source::Desktop { member } => Box::new(
                self.desktop
                    .attach(member, host.logger.clone())
                    .map_err(Error::failed)?,
            ),
            #[cfg(target_os = "macos")]
            Source::Macusbip {
                profile,
                xbox_route,
                audio,
                ..
            }
            | Source::MacusbipCallback {
                profile,
                xbox_route,
                audio,
            } => {
                use sdk::usbip::{MacGamepadOptions, SessionPcm, with_macusbip_options};
                use std::sync::Mutex;
                if matches!(audio, usb::Audio::Composite) {
                    return Err(Error::invalid(
                        "MacUSBIP requires application or native audio",
                    ));
                }
                let wave = Mutex::new(None);
                let receive = |handle| *wave.lock().unwrap() = Some(handle);
                let on_pcm: Option<&(dyn Fn(SessionPcm) + Send + Sync)> =
                    if matches!(audio, usb::Audio::Application) {
                        Some(&receive)
                    } else {
                        None
                    };
                let negotiated = !matches!(audio, usb::Audio::Off);
                let options = MacGamepadOptions {
                    profile: profile.map(|p| p.0),
                    xbox_route: (*xbox_route).into(),
                };
                // Only a named member may attach to the native desktop.
                let provider: Box<dyn InputProvider> =
                    if let Source::Macusbip { member, .. } = &source {
                        let desktop = self
                            .desktop
                            .attach(member, host.logger.clone())
                            .map_err(Error::failed)?;
                        Box::new(with_macusbip_options(
                            desktop,
                            host.logger.clone(),
                            negotiated,
                            on_pcm,
                            options,
                        ))
                    } else {
                        let desktop = Desktop {
                            host: host.clone(),
                            enabled: true,
                        };
                        Box::new(with_macusbip_options(
                            desktop,
                            host.logger.clone(),
                            negotiated,
                            on_pcm,
                            options,
                        ))
                    };
                usb.pcm = wave.into_inner().unwrap();
                provider
            }
        };
        Ok(Session {
            host,
            source,
            provider: Some(provider),
            usb,
        })
    }

    pub(super) fn provider_call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "provider.open" => {
                if self.provider.is_some() {
                    return Err(Error::invalid("close the current provider first"));
                }
                self.provider = Some(self.start(parse(input)?)?);
                Ok(vec![])
            }
            "provider.close" => {
                empty(input)?;
                #[cfg(target_os = "linux")]
                self.linux.retire();
                if let Some(mut session) = self.provider.take() {
                    session.close()?;
                }
                Ok(vec![])
            }
            #[cfg(not(target_os = "macos"))]
            "provider.desktop_available" | "provider.macusbip_available" | "provider.position" => {
                Err(Error::unsupported())
            }
            #[cfg(target_os = "macos")]
            "provider.desktop_available" | "provider.macusbip_available" => {
                empty(input)?;
                self.host()?.authorize(method, "macos", ())?;
                json(if method == "provider.desktop_available" {
                    sdk::desktop_input_available()
                } else {
                    sdk::usbip::macusbip_available()
                })
            }
            #[cfg(target_os = "macos")]
            "provider.position" => {
                #[derive(Deserialize, Serialize)]
                #[serde(deny_unknown_fields)]
                struct Position {
                    display_id: u32,
                    x: u16,
                    y: u16,
                }
                let position: Position = parse(input)?;
                let source = &self
                    .provider
                    .as_ref()
                    .ok_or_else(|| Error::invalid("no desktop provider"))?
                    .source;
                if !matches!(source, Source::Desktop { .. } | Source::Macusbip { .. }) {
                    return Err(Error::invalid("a native desktop is required"));
                }
                self.host()?.authorize(method, source, &position)?;
                sdk::position_on_display(position.display_id, position.x, position.y)?;
                Ok(vec![])
            }
            _ => self
                .provider
                .as_mut()
                .ok_or_else(|| Error::invalid("no input provider"))?
                .call(method, input),
        }
    }
}
