//! The older provider ABI has a separate trusted SDL owner in C++. Keep the
//! device list and the user's per-attachment decisions on the viewer side.
use super::{Approval, Arc, Attachment, Controllers, Directory, Instance, LIMIT};
use std::ffi::c_void;

#[derive(Clone, Copy)]
#[repr(C)]
struct DeviceView {
    token: u32,
    saved: u8,
    rumble: u8,
    power: u8,
    percent: u8,
    name: [u8; 64],
}

const _: () = assert!(std::mem::size_of::<DeviceView>() == 72 && LIMIT == 16);
unsafe extern "C" {
    fn streaming_external_input_choices(
        context: *mut c_void,
        tokens: *const u32,
        identify: u16,
        share: u16,
    );
    fn streaming_external_input_devices(context: *mut c_void, rows: *mut DeviceView) -> bool;
}

pub(crate) struct Review {
    owner: std::ptr::NonNull<c_void>,
    pub(crate) directory: Arc<Directory>,
    source: Option<(String, String)>,
}

impl Review {
    pub(crate) fn open(provider: &Instance<Controllers>) -> Option<Self> {
        // The context of an in-process extension is private to its author.
        // Only a verified isolated legacy source owns external::Pads.
        provider.image_digest()?;
        if provider.module().extensions.extra.snapshots.map.is_some() {
            return None;
        }
        Some(Self {
            owner: provider.raw(),
            directory: Arc::default(),
            source: Approval::for_source(provider).map(|a| a.display_binding()),
        })
    }

    fn matches(&self, provider: &Instance<Controllers>) -> bool {
        self.owner == provider.raw()
            && provider.image_digest().is_some()
            && provider.module().extensions.extra.snapshots.map.is_none()
    }

    pub(crate) fn prepare(&self, provider: &mut Instance<Controllers>) {
        if !self.matches(provider) {
            return;
        }
        let (mut tokens, mut identify, mut share) = ([0; LIMIT], 0u16, 0u16);
        for (i, row) in self.directory.slots.iter().enumerate() {
            let Some(row) = row else { continue };
            tokens[i] = row.token;
            if row.take_pulse() {
                identify |= 1 << i;
            }
            if self.directory.source.is_some()
                && !row.saved
                && row.telemetry()
                && provider.module().allows("telemetry")
            {
                share |= 1 << i;
            }
        }
        if (share | identify) != 0 {
            // SAFETY: open checked the external instance which LocalPads
            // retains unchanged. The owner copies the fixed array immediately.
            unsafe {
                streaming_external_input_choices(
                    provider.raw().as_ptr(),
                    tokens.as_ptr(),
                    identify,
                    share,
                );
            }
        }
    }

    pub(crate) fn observe(&mut self, provider: &mut Instance<Controllers>) {
        if !self.matches(provider) {
            self.directory = Arc::default();
            return;
        }
        let mut rows = [DeviceView {
            token: 0,
            saved: 0,
            rumble: 0,
            power: 0,
            percent: 255,
            name: [0; 64],
        }; LIMIT];
        // SAFETY: the same trusted context writes exactly 16 plain records
        // synchronously. No provider-supplied device handle or slot is used.
        let opted_in =
            unsafe { streaming_external_input_devices(provider.raw().as_ptr(), rows.as_mut_ptr()) };
        let source = self.source.as_ref().filter(|_| opted_in);
        let mut changed = None;
        for (i, view) in rows.iter().enumerate() {
            let prior = self.directory.slots[i].as_ref();
            let saved = source.is_some() && view.saved != 0;
            if let Some(prior) = prior
                && prior.token == view.token
                && prior.saved == saved
            {
                prior.update_power(view.power, view.percent);
                continue;
            }
            if prior.is_none() && view.token == 0 {
                continue;
            }
            let slots = changed.get_or_insert_with(|| self.directory.slots.clone());
            slots[i] = (view.token != 0).then(|| {
                let name = view.name.split(|c| *c == 0).next().unwrap_or_default();
                let pad = Attachment::new(
                    view.token,
                    saved,
                    &String::from_utf8_lossy(name),
                    view.rumble != 0,
                );
                pad.update_power(view.power, view.percent);
                Arc::new(pad)
            });
        }
        if let Some(slots) = changed {
            self.directory = Arc::new(Directory {
                source: source.cloned(),
                slots,
            });
        }
    }
}
