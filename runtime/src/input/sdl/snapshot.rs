//! Host-owned controller snapshots. Only the trusted SDL owner opens devices,
//! allocates slots and applies remote feedback. A plugin can map one state per
//! visible device and optionally veto an authorized scalar effect. It cannot
//! address a device, manufacture a motor command or select a sensor rate.
use super::{Controller, JoystickLock, Mapping, Pads, identity, sys};
use crate::viewer::controls::devices::{Attachment, Directory};
use crate::{
    control::Result,
    input::{
        Contact, Family, Feedback, IndexedPad, Pad, Sample, Touchpad,
        profile::{Approval, Attachments, Hardware, LIMIT, Lease, Plan, Profile},
    },
    plugins::native::{Controllers, Factory, Instance, extra::Details},
};
use std::sync::{Arc, Mutex};
use streaming_client_plugins::native::extra::PadSnapshot;
#[cfg(sdl_controllers)]
pub(crate) mod legacy;
mod mapper;
use mapper::{Action, Mapper, Scope};

const MOTORS: u16 = 2;
const TRIGGERS: u16 = 4;
const TOUCH: u16 = 8;
const ACCEL: u16 = 16;
const POWER: u16 = 64;
const RGB: u16 = 128; // LI_CCAP_RGB_LED. Trusted transport only.
const SECOND: u16 = 256;

#[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
mod tests;

#[derive(Default, Clone, Copy)]
struct Mailbox {
    token: u32,
    capabilities: u16,
    stops: [bool; 2],
    motors: [Option<[u16; 2]>; 2],
    motion: [Option<u16>; 2],
    light: Option<[u8; 3]>,
}

static FEEDBACK: Mutex<Option<[Mailbox; LIMIT]>> = Mutex::new(None);

// A fixed mailbox per destination. Network callbacks never make a plugin
// call, wait on the device owner, or hold a pointer to a controller.
#[unsafe(no_mangle)]
extern "C" fn streaming_controller_effect(slot: u16, kind: u32, low: u16, high: u16) -> i32 {
    let mut mailbox = FEEDBACK.lock().unwrap();
    let Some(devices) = mailbox.as_mut() else {
        return 0;
    };
    let Some(pad) = devices.get_mut(slot as usize) else {
        return 1;
    };
    if pad.token == 0 {
        return 1;
    }
    match kind {
        1 | 2 if pad.capabilities & (1 << kind) != 0 => {
            let i = kind as usize - 1;
            // A later pulse can replace a pending pulse, never a stop.
            if low | high == 0 {
                pad.stops[i] = true;
                pad.motors[i] = None;
            } else {
                pad.motors[i] = Some([low, high]);
            }
        }
        7 if pad.capabilities & RGB != 0 && high <= 255 => {
            let [red, green] = low.to_le_bytes();
            pad.light = Some([red, green, high as u8]);
        }
        6 if matches!(low, 1 | 2) && pad.capabilities & (ACCEL << (low - 1)) != 0 => {
            pad.motion[low as usize - 1] = Some(high.min(1000));
        }
        _ => {}
    }
    1
}

#[derive(Clone, Copy)]
struct Binding {
    id: sys::SDL_JoystickID,
    token: u32,
    telemetry: bool,
    temporary: bool,
    rates: [u16; 2],
    active: [bool; 2],
    local: bool,
}

impl Binding {
    fn shares_samples(&self) -> bool {
        self.telemetry || self.temporary
    }

    fn apply(
        &mut self,
        pad: &Controller,
        slot: usize,
        index: usize,
        motors: [u16; 2],
        duration: u32,
        controls: Option<&crate::viewer::controller::Cursor>,
    ) {
        let [low, high] = controls.map_or(motors, |v| v.motors_at(slot, motors));
        let handle = pad.handle.as_ptr();
        // SAFETY: the SDL owner rechecks the original attachment. A callback
        // cannot replace this handle or redirect a packet to another slot.
        unsafe {
            if sys::SDL_GameControllerGetAttached(handle) != sys::SDL_bool::SDL_TRUE {
                return;
            }
            if index == 0 {
                sys::SDL_GameControllerRumble(handle, low, high, duration);
            } else {
                sys::SDL_GameControllerRumbleTriggers(handle, low, high, duration);
            }
        }
        // A muted host effect still takes priority over local feedback.
        self.active[index] = motors != [0; 2];
        if index == 0 {
            self.local = self.active[0] && duration <= 250;
        }
    }
    fn stop(&mut self, pad: &Controller, slot: usize) {
        for index in 0..2 {
            if self.active[index] {
                self.apply(pad, slot, index, [0, 0], 0, None);
            }
        }
    }
}

pub(crate) struct Broker {
    pads: Pads,
    mapper: Option<Mapper>,
    profile: Option<Profile>,
    approval: Option<Approval>,
    pub(crate) devices: Arc<Directory>,
    slots: [Option<Binding>; LIMIT],
    topology: Vec<sys::SDL_JoystickID>,
    attachments: Attachments,
    next: u32,
}

impl Broker {
    pub(crate) fn refresh_controls(&mut self, bus: &crate::viewer::controller::Bus) {
        self.pads.controls.refresh(bus);
    }

    pub(crate) fn open(
        profile: Option<Profile>,
        factory: Option<Factory<Controllers>>,
    ) -> Result<Self> {
        let pads = Pads::open()?;
        let mapper = factory
            .map(|factory| Mapper::open(factory, Lease::new(profile.as_ref())?))
            .transpose()?;
        let approval = mapper.as_ref().and_then(|m| m.approval.clone());
        let mut owner = FEEDBACK.lock().unwrap();
        if owner.is_some() {
            return Err("controller owner already active".into());
        }
        *owner = Some([Mailbox::default(); LIMIT]);
        Ok(Self {
            pads,
            mapper,
            profile,
            approval,
            devices: Arc::default(),
            slots: [None; LIMIT],
            topology: Vec::new(),
            attachments: Attachments::default(),
            next: 1,
        })
    }

    // Recompute grants on hotplug. Do not migrate player two's held state or
    // pending feedback to a vacated player-one slot.
    fn reconcile(&mut self) -> Result<()> {
        if self
            .pads
            .controllers
            .iter()
            .map(|p| p.id)
            .eq(self.topology.iter().copied())
        {
            return Ok(());
        }
        let mut candidates: Vec<_> = self
            .pads
            .controllers
            .iter()
            .enumerate()
            .map(|(rank, pad)| {
                (
                    pad.id,
                    Plan {
                        rank,
                        visible: true,
                        telemetry: false,
                    },
                )
            })
            .collect();
        if let Some(profile) = self.profile.as_ref() {
            let hardware = {
                let _lock = JoystickLock::acquire();
                self.pads
                    .controllers
                    .iter()
                    .map(|p| (p.id, Hardware::read(p.handle)))
                    .collect::<Vec<_>>()
            };
            let hardware = self.attachments.resolve(hardware);
            for (value, plan) in candidates
                .iter_mut()
                .zip(profile.plan(&hardware, self.approval.as_ref())?)
            {
                value.1 = plan;
            }
        }
        candidates.retain(|(_, plan)| plan.visible);
        candidates.sort_by_key(|(_, plan)| plan.rank);
        for (slot_index, slot) in self.slots.iter_mut().enumerate() {
            let Some(active) = slot else { continue };
            if let Some((_, plan)) = candidates.iter().find(|(id, _)| *id == active.id) {
                active.telemetry = plan.telemetry;
            } else {
                if let Some(device) = self.pads.controllers.iter().find(|d| d.id == active.id) {
                    active.stop(device, slot_index);
                }
                *slot = None;
            }
        }
        for (id, plan) in candidates {
            if self.slots.iter().flatten().any(|b| b.id == id) {
                continue;
            }
            let Some(vacant) = self.slots.iter_mut().find(|s| s.is_none()) else {
                break;
            };
            let token = self.next;
            self.next = self
                .next
                .checked_add(1)
                .ok_or("controller token space exhausted")?;
            *vacant = Some(Binding {
                id,
                token,
                telemetry: plan.telemetry,
                temporary: false,
                rates: [0; 2],
                active: [false; 2],
                local: false,
            });
        }
        if self.mapper.is_none() {
            let classes: Vec<_> = self
                .slots
                .iter()
                .flatten()
                .filter_map(|binding| {
                    self.pads
                        .controllers
                        .iter()
                        .find(|p| p.id == binding.id)
                        .map(Controller::class)
                })
                .collect();
            self.pads.mapping = if classes.is_empty() {
                None
            } else {
                Some(Mapping::request(classes)?)
            };
        }
        // Issue a fresh list on a topology change. A matching token belongs
        // to this attachment only. A reconnect always has a new token, even
        // with the same USB name, serial, SDL index and player position.
        let _lock = JoystickLock::acquire();
        let slots = std::array::from_fn(|i| {
            let binding = self.slots[i]?;
            if let Some(prior) = &self.devices.slots[i]
                && prior.token == binding.token
                && prior.saved == binding.telemetry
            {
                return Some(prior.clone());
            }
            let pad = self.pads.controllers.iter().find(|p| p.id == binding.id)?;
            let handle = pad.handle.as_ptr();
            // SAFETY: the owner holds the live SDL handle and joystick lock.
            // Copy the display label before releasing either.
            let (name, rumble) = unsafe {
                let name = sys::SDL_GameControllerName(handle);
                let label = if name.is_null() {
                    ""
                } else {
                    std::ffi::CStr::from_ptr(name).to_str().unwrap_or("")
                };
                (
                    label,
                    sys::SDL_GameControllerHasRumble(handle) == sys::SDL_bool::SDL_TRUE,
                )
            };
            Some(Arc::new(Attachment::new(
                binding.token,
                binding.telemetry,
                name,
                rumble,
            )))
        });
        self.devices = Arc::new(Directory {
            source: self.approval.as_ref().map(Approval::display_binding),
            slots,
        });
        self.topology = self.pads.controllers.iter().map(|p| p.id).collect();
        Ok(())
    }

    fn effects(&mut self, focused: bool) {
        let mut pending = [Mailbox::default(); LIMIT];
        if let Some(boxes) = FEEDBACK.lock().unwrap().as_mut() {
            for (i, entry) in boxes.iter_mut().enumerate() {
                pending[i] = *entry;
                *entry = if focused {
                    Mailbox {
                        token: entry.token,
                        capabilities: entry.capabilities,
                        ..Default::default()
                    }
                } else {
                    Mailbox::default()
                };
            }
        }
        for (index, command) in pending.iter().enumerate() {
            let Some(binding) = self.slots[index].as_mut() else {
                continue;
            };
            let Some(device) = self.pads.controllers.iter().find(|d| d.id == binding.id) else {
                continue;
            };
            if !focused || command.token != binding.token {
                binding.stop(device, index);
                continue;
            }
            if let Some([red, green, blue]) = command.light {
                let handle = device.handle.as_ptr();
                // SAFETY: the focused owner matched both token and live SDL
                // instance. The mapper cannot see or redirect this request.
                unsafe {
                    if sys::SDL_GameControllerGetAttached(handle) == sys::SDL_bool::SDL_TRUE {
                        sys::SDL_GameControllerSetLED(handle, red, green, blue);
                    }
                }
            }
            // Only the durable profile can delegate effect decisions. Live
            // sharing covers the selected pad's input samples exclusively.
            let (approved, token) = (binding.telemetry, binding.token);
            let mut immediate = |kind, values| {
                if approved && let Some(mapper) = &mut self.mapper {
                    mapper.propose(Action::new(index, token, kind, values, 0));
                    return false;
                }
                true
            };
            for axis in 0..2 {
                if command.stops[axis] {
                    binding.apply(device, index, axis, [0; 2], 0, None);
                    let _ = immediate(axis as u32 + 1, [0; 2]);
                }
                if let Some(values) = command.motors[axis]
                    && immediate(axis as u32 + 1, values)
                {
                    binding.apply(
                        device,
                        index,
                        axis,
                        values,
                        30000,
                        Some(&self.pads.controls),
                    );
                }
                if let Some(rate) = command.motion[axis] {
                    let ok = immediate(6, [axis as u16 + 1, rate]);
                    if rate == 0 || ok {
                        binding.rates[axis] = rate;
                    }
                }
            }
        }
        if focused && let Some(mapper) = self.mapper.as_mut() {
            for action in mapper.decisions().into_iter().flatten() {
                let slot = usize::from(action.slot);
                let Some(binding) = self.slots.get_mut(slot).and_then(Option::as_mut) else {
                    continue;
                };
                if !action.current() || !binding.telemetry || action.token != binding.token {
                    continue;
                }
                let Some(device) = self.pads.controllers.iter().find(|p| p.id == binding.id) else {
                    continue;
                };
                let controls = Some(&self.pads.controls);
                match action.kind {
                    1 | 2 => binding.apply(
                        device,
                        slot,
                        action.kind as usize - 1,
                        action.values,
                        30000,
                        controls,
                    ),
                    5 if !binding.active[0] || binding.local => binding.apply(
                        device,
                        slot,
                        0,
                        action.values,
                        u32::from(action.duration),
                        controls,
                    ),
                    6 => binding.rates[usize::from(action.values[0]) - 1] = action.values[1],
                    _ => (),
                }
            }
        }
    }

    pub(crate) fn local(&mut self, motors: [u16; 2], duration: u16) {
        let Some(binding) = self.slots[0].as_mut() else {
            return;
        };
        if (binding.active[0] && !binding.local) || !(1..=250).contains(&duration) {
            return;
        }
        let Some(device) = self.pads.controllers.iter().find(|d| d.id == binding.id) else {
            return;
        };
        if binding.telemetry
            && let Some(mapper) = self.mapper.as_mut()
        {
            mapper.propose(Action::new(0, binding.token, 5, motors, duration));
        } else {
            binding.apply(
                device,
                0,
                0,
                motors,
                duration.into(),
                Some(&self.pads.controls),
            );
        }
    }

    pub(crate) fn read(
        &mut self,
        enabled: bool,
        focused: bool,
    ) -> Result<(Sample, Option<&'static str>)> {
        let result = self.read_devices(enabled, focused);
        // The profile owns slot assignment. A worker cannot redirect a grab
        // to a hidden attachment, a different player or an external mapper.
        #[cfg(target_os = "linux")]
        {
            if !enabled || !focused || self.mapper.is_some() || result.is_err() {
                self.pads.release_guards();
            }
            let active = enabled
                && focused
                && self.mapper.is_none()
                && self
                    .pads
                    .mapping
                    .as_ref()
                    .is_some_and(|map| map.primary == 0)
                && result.as_ref().is_ok_and(|(s, _)| s.touchpad.is_some());
            self.pads
                .update_pointer(self.slots[0].filter(|_| active).map(|b| b.id));
        }
        result
    }

    fn read_devices(
        &mut self,
        enabled: bool,
        focused: bool,
    ) -> Result<(Sample, Option<&'static str>)> {
        // SAFETY: this is the owner of the active SDL game controller subsystem.
        unsafe { sys::SDL_GameControllerUpdate() };
        let retired = {
            let _lock = JoystickLock::acquire();
            // Never pulse real hardware in a virtual integration fixture,
            // including if another device appears during the test.
            #[cfg(test)]
            unsafe {
                for index in 0..sys::SDL_NumJoysticks() {
                    assert!(sys::SDL_JoystickIsVirtual(index) == sys::SDL_bool::SDL_TRUE);
                }
            }
            self.pads.discover(|_| true, false)
        };
        drop(retired);
        self.reconcile()?;
        for (binding, row) in self.slots.iter_mut().zip(&self.devices.slots) {
            if let Some(binding) = binding {
                binding.temporary = row.as_ref().is_some_and(|row| {
                    row.token == binding.token
                        && !row.saved
                        && row.telemetry()
                        && self.approval.is_some()
                });
            }
        }
        if let Some(mapper) = self.mapper.as_mut() {
            let mut scope = Scope {
                focused,
                ..Scope::default()
            };
            if enabled {
                for (i, slot) in self.slots.iter().enumerate() {
                    if let Some(binding) = slot {
                        scope.tokens[i] = binding.token;
                        if focused && binding.shares_samples() {
                            scope.approved |= 1 << i;
                        }
                    }
                }
            }
            mapper.scope(scope)?;
        }
        self.effects(focused);
        if enabled && focused {
            // Local identification cannot be created, redirected or
            // extended by a provider. Never interrupt remote rumble.
            for (index, row) in self.devices.slots.iter().enumerate() {
                if let Some(row) = row
                    && row.take_pulse()
                    && let Some(binding) = &mut self.slots[index]
                    && binding.token == row.token
                    && (!binding.active[0] || binding.local)
                    && let Some(pad) = self.pads.controllers.iter().find(|p| p.id == binding.id)
                {
                    binding.apply(
                        pad,
                        index,
                        0,
                        [12000, 18000],
                        180,
                        Some(&self.pads.controls),
                    );
                }
            }
        }

        let mut snapshots = [PadSnapshot::default(); LIMIT];
        let mut dualsense = 0;
        let mut count = 0;
        {
            let _lock = JoystickLock::acquire();
            #[cfg(target_os = "linux")]
            {
                let selected = self.slots[0].filter(|_| {
                    enabled
                        && focused
                        && self.mapper.is_none()
                        && self
                            .pads
                            .mapping
                            .as_ref()
                            .is_some_and(|m| m.primary == 0 && m.guard)
                });
                for device in &mut self.pads.controllers {
                    device
                        .guard
                        .update(selected.is_some_and(|b| b.id == device.id), device.handle);
                }
            }
            for (index, binding) in self.slots.iter().enumerate() {
                let Some(binding) = binding else { continue };
                let Some(device) = self
                    .pads
                    .controllers
                    .iter_mut()
                    .find(|p| p.id == binding.id)
                else {
                    continue;
                };
                if device.model == super::SdlModel::DualSense {
                    dualsense |= 1 << index;
                }
                snapshots[count] = capture(
                    device,
                    binding,
                    index as u8,
                    self.pads.mapping.as_ref(),
                    enabled,
                );
                if enabled && let Some(row) = &self.devices.slots[index] {
                    let state = &snapshots[count];
                    row.update_power(state.battery_state, state.battery_percent);
                }
                count += 1;
            }
        }
        let snapshots = &snapshots[..count];
        // Observe the host's admitted controls, never a second plugin's
        // proposed axes (which might have been derived from protected data).
        self.pads.controls.observe_players(|slot| {
            (enabled && focused)
                .then(|| snapshots.iter().find(|p| usize::from(p.slot) == slot))
                .flatten()
                .map(|p| [p.lx, p.ly, p.rx, p.ry])
        });
        let mut sample = self.map(snapshots, enabled, focused)?;
        sample.dualsense = dualsense;
        if enabled && focused {
            if let Some(p) = &mut sample.primary {
                self.pads
                    .controls
                    .sticks_at(0, &mut p.lx, &mut p.ly, &mut p.rx, &mut p.ry);
            }
            for (slot, pad) in sample.additional.iter_mut().enumerate() {
                if let Some(p) = pad {
                    self.pads.controls.sticks_at(
                        slot + 1,
                        &mut p.state.lx,
                        &mut p.state.ly,
                        &mut p.state.rx,
                        &mut p.state.ry,
                    );
                }
            }
        }
        {
            // Retain the trusted player-one PCM, speaker and adaptive-trigger
            // endpoint even with a mapper. No device or PCM endpoint crosses
            // the worker boundary. Never call it under the joystick lock.
            let primary = self.slots[0].filter(|_| focused).and_then(|binding| {
                self.pads
                    .controllers
                    .iter()
                    .find(|device| device.id == binding.id)
            });
            let handle = primary.map_or(std::ptr::null_mut(), |device| device.handle.as_ptr());
            let dualsense =
                primary.is_some_and(|device| device.model == super::SdlModel::DualSense);
            let mut caps = 0;
            // SAFETY: the broker retains the selected handle through the call
            // and removes it via Controller::drop before ever closing it.
            unsafe {
                super::ml_pad_feedback_select(
                    handle,
                    dualsense.into(),
                    &mut caps,
                    &mut sample.feedback.speaker_owner,
                )
            };
            sample.feedback.caps |= caps;
            if self.mapper.is_none()
                && let Some(device) = primary
            {
                sample.feedback.buttons = device.supported_buttons;
            }
        }
        if let Some(boxes) = FEEDBACK.lock().unwrap().as_mut() {
            for item in boxes.iter_mut() {
                if !focused || !snapshots.iter().any(|p| p.token == item.token) {
                    *item = Mailbox::default();
                }
            }
            if focused {
                for p in snapshots {
                    let entry = &mut boxes[p.slot as usize];
                    entry.token = p.token;
                    entry.capabilities = p.capabilities;
                }
            }
        }
        Ok((sample, (count > 0).then_some("brokered controller")))
    }

    fn map(&mut self, snapshots: &[PadSnapshot], enabled: bool, focused: bool) -> Result<Sample> {
        let mut mapped = [Pad::default(); LIMIT];
        if enabled {
            if let Some(mapper) = self.mapper.as_mut() {
                let mut projected = [PadSnapshot::default(); LIMIT];
                for (output, p) in projected.iter_mut().zip(snapshots) {
                    *output = *p;
                    output.capabilities &= !RGB;
                    let approved = focused
                        && self.slots[usize::from(p.slot)]
                            .is_some_and(|s| s.token == p.token && s.shares_samples());
                    if !approved {
                        output.capabilities = 0;
                        output.battery_state = 0;
                        output.battery_percent = 0;
                        output.fingers = [0; 2];
                        output.motion = 0;
                        output.sensor = [[0.0; 3]; 2];
                        output.contact = [[[0.0; 3]; 2]; 2];
                    }
                }
                mapped = mapper.submit(projected, snapshots.len());
            } else {
                for (dst, p) in mapped.iter_mut().zip(snapshots) {
                    *dst = state(p);
                }
            }
        }

        let mut sample = Sample::default();
        for (p, mut result) in snapshots.iter().zip(mapped) {
            // Keep the reserved shortcuts under the physical owner's control.
            // Neither synthesizing nor remapping away a chord is permitted.
            const RESERVED: u32 = 0x4330;
            let chord = |mask: u32| mask & 0x330 == 0x330 || mask & 0x4320 == 0x4320;
            if chord(p.buttons) || chord(result.buttons) {
                result.buttons = (result.buttons & !RESERVED) | (p.buttons & RESERVED);
            }
            let family = match p.family {
                1 => Family::Xbox,
                2 => Family::PlayStation,
                3 => Family::Nintendo,
                4 => Family::Steam,
                _ => Family::Unknown,
            };
            let reading =
                (p.capabilities & POWER != 0).then_some((p.battery_state, p.battery_percent));
            if p.slot != 0 {
                sample.disconnect |= crate::input::policy::disconnect(result.buttons);
                sample.additional[p.slot as usize - 1] = Some(IndexedPad {
                    state: result,
                    family: p.family,
                    battery_supported: true,
                    battery: reading,
                    snapshot: Some(*p),
                });
                continue;
            }
            sample.add(result, family, true);
            sample.controls_source = (p.token, p.buttons);
            let surface = |index: usize| Touchpad {
                device: p.token as i32,
                fingers: std::array::from_fn(|i| {
                    let [x, y, pressure] = p.contact[index][i];
                    (p.fingers[index] & (1 << i) != 0).then_some(Contact { x, y, pressure })
                }),
            };
            sample.touchpad = (p.capabilities & TOUCH != 0).then(|| surface(0));
            sample.second = (p.capabilities & SECOND != 0).then(|| surface(1));
            sample.feedback = Feedback {
                attachment: p.token,
                caps: p.capabilities | POWER,
                battery: reading,
                motion: std::array::from_fn(|i| (p.motion & (1 << i) != 0).then_some(p.sensor[i])),
                details: Some(Details {
                    device: p.token,
                    capabilities: p.capabilities,
                    fingers: p.fingers[0],
                    motion: p.motion,
                    contact: p.contact[0],
                    sensor: p.sensor,
                    ..Default::default()
                }),
                ..Default::default()
            };
        }
        Ok(sample)
    }
}

fn state(p: &PadSnapshot) -> Pad {
    Pad {
        buttons: p.buttons,
        lt: p.lt,
        rt: p.rt,
        lx: p.lx,
        ly: p.ly,
        rx: p.rx,
        ry: p.ry,
    }
}

fn capture(
    device: &mut Controller,
    binding: &Binding,
    slot: u8,
    mapping: Option<&Mapping>,
    enabled: bool,
) -> PadSnapshot {
    use sys::{SDL_SensorType::*, SDL_bool::SDL_TRUE};
    let handle = device.handle.as_ptr();
    let mut report = PadSnapshot {
        token: binding.token,
        slot,
        family: identity(device.model).0 as u8,
        ..Default::default()
    };
    // SAFETY: trusted code holds the joystick lock and has a live reference.
    unsafe {
        if sys::SDL_GameControllerHasLED(handle) == SDL_TRUE {
            report.capabilities |= RGB;
        }
        if sys::SDL_GameControllerHasRumble(handle) == SDL_TRUE {
            report.capabilities |= MOTORS;
        }
        if sys::SDL_GameControllerHasRumbleTriggers(handle) == SDL_TRUE {
            report.capabilities |= TRIGGERS;
        }
        for (index, sensor) in [SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO].into_iter().enumerate() {
            if sys::SDL_GameControllerHasSensor(handle, sensor) == SDL_TRUE {
                report.capabilities |= ACCEL << index;
                let rate = if enabled { binding.rates[index] } else { 0 };
                if let Some(value) = device.sensors[index]
                    .read_at(handle, index, rate)
                    .filter(|v| v.iter().all(|x| x.is_finite()))
                {
                    report.motion |= 1 << index;
                    report.sensor[index] = value;
                }
            }
        }
        if enabled && let Some((state, percent)) = device.battery().filter(|(state, _)| *state != 0)
        {
            report.capabilities |= POWER;
            report.battery_state = state;
            report.battery_percent = percent;
        }
    }
    for index in 0..2 {
        if index == 1 && (report.family != 4 || report.capabilities & TOUCH == 0) {
            break;
        }
        let surface = device.touchpad(index as i32);
        #[cfg(target_os = "linux")]
        let surface = if enabled
            && index == 0
            && let Some((click, fallback)) = device.raw_surface(surface.is_none())
        {
            if click {
                report.buttons |= crate::input::TOUCHPAD_CLICK;
            }
            Some(fallback)
        } else {
            surface
        };
        if let Some(touch) = surface {
            report.capabilities |= if index == 0 { TOUCH } else { SECOND };
            if enabled {
                for (finger, c) in touch.fingers.iter().enumerate() {
                    if let Some(c) = c {
                        let point = [c.x, c.y, c.pressure];
                        if point.iter().all(|n| (0.0..=1.0).contains(n)) {
                            report.fingers[index] |= 1 << finger;
                            report.contact[index][finger] = point;
                        }
                    }
                }
            }
        }
    }
    if enabled {
        let raw = device.raw_sample();
        let p = match mapping {
            Some(mapping) => mapping.apply(raw),
            None => {
                let normal = raw.moonlight();
                let [lx, ly, rx, ry] = normal.sticks;
                let [lt, rt] = normal.triggers;
                Pad {
                    buttons: normal.buttons,
                    lx,
                    ly,
                    rx,
                    ry,
                    lt,
                    rt,
                }
            }
        };
        report.buttons |= p.buttons;
        report.lx = p.lx;
        report.ly = p.ly;
        report.rx = p.rx;
        report.ry = p.ry;
        report.lt = p.lt;
        report.rt = p.rt;
    }
    report
}

impl Drop for Broker {
    fn drop(&mut self) {
        FEEDBACK.lock().unwrap().take();
        for (slot, binding) in self
            .slots
            .iter_mut()
            .enumerate()
            .filter_map(|(slot, b)| b.as_mut().map(|v| (slot, v)))
        {
            if let Some(device) = self.pads.controllers.iter().find(|p| p.id == binding.id) {
                binding.stop(device, slot);
                for (index, sensor) in [
                    sys::SDL_SensorType::SDL_SENSOR_ACCEL,
                    sys::SDL_SensorType::SDL_SENSOR_GYRO,
                ]
                .into_iter()
                .enumerate()
                {
                    if device.sensors[index].rate != 0 {
                        // SAFETY: the broker still owns the attached handle.
                        unsafe {
                            sys::SDL_GameControllerSetSensorEnabled(
                                device.handle.as_ptr(),
                                sensor,
                                sys::SDL_bool::SDL_FALSE,
                            );
                        }
                    }
                }
            }
        }
    }
}
