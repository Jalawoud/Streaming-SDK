//! Test-only serial inputs for the legacy SDL output test. SDL's virtual
//! API provides no serial field. Restrict these values to one policy and
//! two exact virtual attachments in an otherwise empty SDL session.
use super::*;
use crate::plugins::native::{Controllers, Instance};
use std::ffi::c_void;

type Id = sys::SDL_JoystickID;

/// The test and the legacy enumerator hold the SDL joystick lock.
pub(in crate::input) fn pair() -> Option<[Id; 2]> {
    // SAFETY: the dedicated process has initialized SDL and holds its lock.
    unsafe {
        if sys::SDL_NumJoysticks() != 2
            || !(0..2).all(|i| sys::SDL_JoystickIsVirtual(i) == sys::SDL_bool::SDL_TRUE)
        {
            return None;
        }
        let ids = [
            sys::SDL_JoystickGetDeviceInstanceID(0),
            sys::SDL_JoystickGetDeviceInstanceID(1),
        ];
        (ids[0] >= 0 && ids[1] >= 0 && ids[0] != ids[1]).then_some(ids)
    }
}

fn device(id: Id) -> Hardware {
    Hardware::new(0x054c, 0x0ce6, Family::PlayStation, &id.to_le_bytes(), b"")
}

pub(super) fn identify(ids: [Id; 2], pads: &mut [(Id, Hardware)]) -> bool {
    if pair() != Some(ids)
        || pads.len() != 2
        || !ids.iter().all(|id| pads.iter().any(|p| &p.0 == id))
    {
        return false;
    }
    for (id, pad) in pads {
        *pad = device(*id);
    }
    true
}

pub(in crate::input) fn install(
    source: &mut Instance<Controllers>,
    root: &Path,
    second: bool,
) -> Result<()> {
    unsafe extern "C" {
        fn streaming_external_pad_policy(context: *mut c_void, policy: *mut c_void);
    }
    let ids = pair().ok_or("expected two virtual controllers")?;
    assert!(
        source.image_digest().is_some() && source.module().extensions.extra.snapshots.map.is_none()
    );
    let approval = Approval::for_source(source).ok_or("no active controller telemetry grant")?;
    let devices = ids.map(device);
    let mut profile = Profile::fresh()?;
    let views = profile.views(&devices, Some(&approval))?;
    let controllers = views
        .iter()
        .enumerate()
        .map(|(i, (view, _))| Edit {
            id: view.id.clone(),
            visible: true,
            telemetry: i == 0 || second,
        })
        .collect();
    profile.apply(Request { controllers }, &devices, Some(&approval))?;
    profile.write(root)?;
    let lease = Lease::at(root.to_owned(), &profile)?;
    let policy = Box::new(LegacyPolicy {
        profile,
        approval: Some(approval),
        lease: Some(lease),
        attachments: Default::default(),
        virtual_ids: Some(ids),
    });
    // SAFETY: the selected isolated legacy controller is live. As in
    // install_legacy, its trusted C++ owner adopts and drops this policy.
    unsafe { streaming_external_pad_policy(source.raw().as_ptr(), Box::into_raw(policy).cast()) };
    Ok(())
}
