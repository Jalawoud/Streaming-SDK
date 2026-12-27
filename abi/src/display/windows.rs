//! Windows desktop modes and virtual displays are separate SDK lease types.
use super::*;
use engine::windows::{self as desktop, virtual_display as vdd};
use host::outcome::Decision;
use serde::Serialize;
use serde_json::Value;
use std::num::NonZeroU64;

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Process {
    DisplayService,
    RemoteHdr,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Mode {
    width: u32,
    height: u32,
    refresh_millihz: u32,
}
impl Mode {
    fn sdk(&self) -> Result<engine::Mode> {
        if self.width == 0 || self.height == 0 || self.refresh_millihz == 0 {
            return Err(Error::invalid(
                "display dimensions and refresh must be positive",
            ));
        }
        Ok(engine::Mode {
            width: self.width,
            height: self.height,
            refresh_millihz: self.refresh_millihz,
        })
    }
}
impl From<engine::Mode> for Mode {
    fn from(mode: engine::Mode) -> Self {
        Self {
            width: mode.width,
            height: mode.height,
            refresh_millihz: mode.refresh_millihz,
        }
    }
}

fn output(value: &desktop::DesktopOutput) -> Value {
    object!({"device_name":value.device_name,"mode":Mode::from(value.mode),"left":value.left,"top":value.top})
}

fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.len() > 1024 || name.chars().any(char::is_control) {
        return Err(Error::invalid("invalid display identifier"));
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Physical {
    device_name: String,
    monitor_interface: Option<String>,
    mode: Mode,
    allow_temporary_mode: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Selection {
    Create,
    CreateIsolated,
    Borrow { monitor_interface: String },
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    display_id: NonZeroU64,
    name: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    scale: Option<u32>,
    quarter_turns: Option<u32>,
    preserve_hdr: bool,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Virtual {
    mode: Mode,
    selection: Selection,
    hdr: bool,
    identity: Option<Identity>,
    layout: Option<Layout>,
}

enum Active {
    Physical(desktop::Session, Decision),
    // The SDK snapshot diagnostic returns a Session without a Decision.
    Virtual(vdd::Session, Option<Decision>),
}
impl Active {
    fn status(&self) -> Value {
        match self {
            Self::Physical(s, d) => object!({
                "route":"physical","output":output(s.output()),"device_name":s.device_name(),
                "mode":Mode::from(s.mode()),"used_mode_fallback":s.used_mode_fallback(),"decision":d,
            }),
            Self::Virtual(s, d) => object!({
                "route":"virtual","device_name":s.device_name(),"monitor_interface":s.monitor_interface(),
                "mode":Mode::from(s.mode()),"ownership":match s.ownership() {
                    vdd::Ownership::Borrowed=>"borrowed",vdd::Ownership::Created=>"created",vdd::Ownership::Remote=>"remote"
                },
                "used_refresh_fallback":s.used_refresh_fallback(),"is_live":s.is_live(),
                "hdr_enabled":s.hdr_enabled(),"decision":d,
            }),
        }
    }
}

pub(super) struct Runtime {
    gate: Gate,
    active: Option<Active>,
    snapshot: Option<vdd::RemoteSnapshot>,
}

impl Runtime {
    pub(super) fn new(gate: Gate) -> Self {
        Self {
            gate,
            active: None,
            snapshot: None,
        }
    }

    fn prepare(&self, method: &str, input: &[u8]) -> Result<Active> {
        if self.active.is_some() {
            return Err(Error::invalid("retire the current Windows display first"));
        }
        let gate = &self.gate;
        let logger = gate.display_log.clone();
        let cancelled = || gate.cancelled();
        match method {
            "windows.prepare" => {
                let spec: Physical = parse(input)?;
                validate_name(&spec.device_name)?;
                if let Some(interface) = &spec.monitor_interface {
                    validate_name(interface)?;
                }
                let mode = spec.mode.sdk()?;
                gate.authorize(method, &spec.device_name, &spec)?;
                gate.check_cancel()?;
                let report = desktop::prepare(
                    desktop::Request {
                        device_name: spec.device_name,
                        expected_monitor_interface: spec.monitor_interface,
                        mode,
                        allow_temporary_mode: spec.allow_temporary_mode,
                    },
                    logger,
                    cancelled,
                );
                confirmed(
                    &gate.display_log,
                    "display_engine.windows.prepare",
                    &report.decision,
                    report.result.is_ok(),
                    report
                        .result
                        .as_ref()
                        .is_ok_and(desktop::Session::used_mode_fallback),
                )?;
                Ok(Active::Physical(
                    report.result.map_err(Error::failed)?,
                    report.decision,
                ))
            }
            "windows.virtual.prepare" => {
                let spec: Virtual = parse(input)?;
                let mode = spec.mode.sdk()?;
                if let Some(id) = &spec.identity {
                    validate_name(&id.name)?;
                }
                let selection = match &spec.selection {
                    Selection::Create => vdd::Selection::Create,
                    Selection::CreateIsolated => vdd::Selection::CreateIsolated,
                    Selection::Borrow { monitor_interface } => {
                        validate_name(monitor_interface)?;
                        vdd::Selection::Borrow {
                            monitor_interface: monitor_interface.clone(),
                        }
                    }
                };
                gate.authorize(method, &spec.selection, &spec)?;
                gate.check_cancel()?;
                let request = vdd::Request {
                    mode,
                    selection,
                    hdr: spec.hdr,
                };
                let identity = spec.identity.map(|id| vdd::MonitorIdentity {
                    display_id: id.display_id,
                    name: id.name,
                });
                let report = match (spec.layout, identity) {
                    (Some(layout), identity) => vdd::prepare_with_layout(
                        request,
                        identity,
                        vdd::RemoteLayout {
                            scale: layout.scale,
                            quarter_turns: layout.quarter_turns,
                            preserve_hdr: layout.preserve_hdr,
                        },
                        logger,
                        cancelled,
                    ),
                    (None, Some(identity)) => {
                        vdd::prepare_with_identity(request, Some(identity), logger, cancelled)
                    }
                    (None, None) => vdd::prepare(request, logger, cancelled),
                };
                confirmed(
                    &gate.display_log,
                    "display_engine.windows.virtual_display.prepare",
                    &report.decision,
                    report.result.is_ok(),
                    report
                        .result
                        .as_ref()
                        .is_ok_and(vdd::Session::used_refresh_fallback),
                )?;
                Ok(Active::Virtual(
                    report.result.map_err(Error::failed)?,
                    Some(report.decision),
                ))
            }
            "windows.remote.prepare_hdr" => {
                let snapshot = self
                    .snapshot
                    .as_ref()
                    .ok_or_else(|| Error::invalid("pin a remote snapshot first"))?;
                let spec: Mode = parse(input)?;
                let mode = spec.sdk()?;
                gate.authorize(method, "pinned_remote_monitor", spec)?;
                gate.check_cancel()?;
                Ok(Active::Virtual(
                    snapshot.prepare_hdr(mode, logger).map_err(Error::failed)?,
                    None,
                ))
            }
            _ => Err(Error::unsupported()),
        }
    }

    fn retire(&mut self) {
        if let Some(Active::Virtual(mut session, _)) = self.active.take() {
            session.retire();
        }
        // Keep the private baseline for a post-release restoration check.
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.retire();
    }
}

impl Display {
    pub(super) fn platform(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let rt = &mut self.runtime;
        if let Some(role) = self.process {
            empty(input)?;
            let source = match (role, method) {
                (Process::DisplayService, "windows.service.run") => "service_control_manager",
                (Process::RemoteHdr, "windows.remote.activate_hdr") => "inherited_remote_binding",
                _ => return Err(Error::unsupported()),
            };
            rt.gate.authorize(method, source, ())?;
            match role {
                Process::DisplayService => vdd::run_display_service()?,
                Process::RemoteHdr => vdd::activate_remote_hdr().map_err(Error::failed)?,
            }
            return Ok(vec![]);
        }
        match method {
            "windows.prepare" | "windows.virtual.prepare" | "windows.remote.prepare_hdr" => {
                let lease = rt.prepare(method, input)?;
                rt.gate.check_cancel()?;
                let reply = json(lease.status())?;
                rt.active = Some(lease);
                return Ok(reply);
            }
            "retire" => {
                empty(input)?;
                rt.retire();
                return Ok(vec![]);
            }
            "status" => {
                empty(input)?;
                let active = rt
                    .active
                    .as_ref()
                    .ok_or_else(|| Error::invalid("no Windows display session"))?;
                rt.gate.authorize(method, "prepared_display", ())?;
                return json(active.status());
            }
            "windows.outputs"
            | "windows.bindings"
            | "windows.driver.inspect"
            | "windows.driver.supports_owned_leases"
            | "windows.remote.active"
            | "windows.remote.snapshot"
            | "windows.remote.matches" => {
                empty(input)?;
                rt.gate.authorize(method, "current_windows_session", ())?;
            }
            _ => return Err(Error::unsupported()),
        }
        match method {
            "windows.outputs" => {
                let outputs = desktop::active_outputs().map_err(Error::failed)?;
                json(outputs.iter().map(output).collect::<Vec<_>>())
            }
            "windows.bindings" => {
                let pairs = desktop::active_monitor_bindings().map_err(Error::failed)?;
                let bindings = pairs.iter().map(|(desktop,path)| {
                    object!({"output": output(desktop), "monitor_interface": path})
                });
                json(bindings.collect::<Vec<_>>())
            }
            "windows.driver.supports_owned_leases" => json(vdd::supports_owned_leases()),
            "windows.driver.inspect" => {
                vdd::inspect_driver().map_err(Error::failed)?;
                Ok(vec![])
            }
            "windows.remote.active" => json(vdd::in_remote_session().map_err(Error::failed)?),
            "windows.remote.snapshot" => {
                if rt.active.is_some() {
                    return Err(Error::invalid("retire the current display first"));
                }
                rt.snapshot.take();
                rt.snapshot = Some(vdd::remote_snapshot().map_err(Error::failed)?);
                Ok(vec![])
            }
            "windows.remote.matches" => {
                let pinned = rt
                    .snapshot
                    .as_ref()
                    .ok_or_else(|| Error::invalid("pin a remote snapshot first"))?;
                json(pinned == &vdd::remote_snapshot().map_err(Error::failed)?)
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targeted_grants_precede_mutation_or_service_dispatch() {
        let deny = Peer::new(|m, b| {
            assert_eq!(m, "display.authorize");
            let data: Value = parse(b)?;
            if data["method"] == "windows.virtual.prepare" {
                assert_eq!(data["request"]["identity"]["display_id"], 11);
                assert_eq!(data["request"]["layout"]["quarter_turns"], 2);
            }
            json(false)
        });
        let mut regular = open(b"{}", Some(deny.clone())).unwrap();
        let spec=br#"{"mode":{"width":800,"height":600,"refresh_millihz":60000},"selection":"create","hdr":false,"identity":{"display_id":11,"name":"A"},"layout":{"quarter_turns":2,"preserve_hdr":true}}"#;
        assert_eq!(
            regular
                .call("windows.virtual.prepare", spec)
                .unwrap_err()
                .code,
            2
        );
        assert_eq!(
            regular.call("windows.service.run", &[]).unwrap_err().code,
            3
        );
        assert!(regular.call("status", &[]).is_err());
        let mut helper = open(br#"{"process":"remote_hdr"}"#, Some(deny)).unwrap();
        assert_eq!(helper.call("windows.service.run", &[]).unwrap_err().code, 3);
        assert_eq!(
            helper
                .call("windows.remote.activate_hdr", &[])
                .unwrap_err()
                .code,
            2
        );
        assert_eq!(
            helper
                .call("windows.remote.activate_hdr", b"binding")
                .unwrap_err()
                .code,
            1
        );
    }
}
