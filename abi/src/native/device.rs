//! Trusted pointers are accepted only from retained C resource registrations.
use super::*;
use std::{num::NonZeroUsize, ptr};
use streaming_client_plugins::native::{Context, Table};

pub(super) fn pointer(r: &Resource) -> Context {
    ptr::with_exposed_provenance_mut(r.address().get())
}
pub(super) fn opaque(name: &str, kind: &str) -> Result<Resource> {
    let r = resource(name, kind)?;
    if r.len() != 0 {
        return Err(Error::invalid("expected opaque resource"));
    }
    Ok(r)
}
pub(super) fn backend(n: u32) -> Result<&'static str> {
    match n {
        1 => Ok("d3d11"),
        2 => Ok("opengl"),
        3 => Ok("vulkan"),
        4 => Ok("gles"),
        5 => Ok("gl21"),
        _ => Err(Error::invalid("unknown draw backend")),
    }
}

#[derive(Default)]
pub(super) struct Pins {
    window: Option<Resource>,
    device: Option<Resource>,
    owner: Option<Resource>,
}
impl Pins {
    pub(super) fn new(slot: Slot, r: &media::Request) -> Result<Self> {
        let mut pins = Self::default();
        match slot {
            Slot::Renderer => {
                if r.device.is_some() || r.detail != 0 {
                    return Err(Error::invalid("renderer takes a window only"));
                }
                pins.window = r
                    .window
                    .as_deref()
                    .map(|name| opaque(name, "video.window"))
                    .transpose()?;
            }
            Slot::VideoDraw | Slot::VideoSource => {
                if r.window.is_some() {
                    return Err(Error::invalid("draw does not accept a window"));
                }
                if let Some(name) = &r.device {
                    pins.device = Some(opaque(
                        name,
                        &format!("draw.{}.device", backend(r.detail)?),
                    )?);
                } else if r.detail != 0 {
                    return Err(Error::invalid("missing draw device"));
                }
            }
            Slot::VideoRepair => {
                if r.window.is_some() {
                    return Err(Error::invalid("repair does not accept a window"));
                }
                if r.flags & 8 != 0 {
                    if r.device.is_some() {
                        return Err(Error::invalid("Vulkan repair has no device"));
                    }
                } else if let Some(name) = &r.device {
                    pins.device = Some(opaque(
                        name,
                        if cfg!(windows) {
                            "repair.d3d11.device"
                        } else {
                            "repair.sdl.device"
                        },
                    )?);
                }
            }
            _ if r.window.is_some() || r.device.is_some() || r.detail != 0 => {
                return Err(Error::invalid("unexpected device resources"));
            }
            _ => (),
        }
        if let Some(name) = &r.owner {
            pins.owner = Some(opaque(name, "video.owner")?)
        }
        Ok(pins)
    }
    pub(super) fn window(&self) -> Context {
        self.window.as_ref().map_or(ptr::null_mut(), pointer)
    }
    pub(super) fn device(&self) -> Context {
        self.device.as_ref().map_or(ptr::null_mut(), pointer)
    }
    pub(super) fn owner(&self) -> Context {
        self.owner.as_ref().map_or(ptr::null_mut(), pointer)
    }
}
pub(super) fn peer(peer: Option<&Peer>) -> Result<&Peer> {
    peer.ok_or_else(|| Error::invalid("trusted application callback required"))
}
pub(super) fn address<T>(p: *const T) -> Result<NonZeroUsize> {
    NonZeroUsize::new(p.expose_provenance()).ok_or_else(|| Error::failed("null provider address"))
}
pub(super) fn borrow(
    peer: &Peer,
    table: *const Table,
    ctx: Context,
    input: &[u8],
) -> Result<Vec<u8>> {
    // SAFETY: Session::get and Module::extensions.table supply validated static tables.
    let size = unsafe { (*table).size } as usize;
    peer.invoke_borrowed(
        "native.media",
        input,
        &[
            View::new("table", "native.media.table", address(table)?, size),
            View::new("context", "native.media.context", address(ctx)?, 0),
        ],
    )
}
impl Native {
    pub(super) fn register(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        #[cfg(feature = "compositor")]
        if self.compositor.is_some() {
            return Err(Error::invalid(
                "register providers before opening the compositor",
            ));
        }
        if self.media.is_some() || self.pacing.is_some() || self.factory.is_some() {
            return Err(Error::invalid(
                "register linked providers before opening sessions",
            ));
        }
        crate::registration::register(&mut self.manager, &mut self.registrations, method, input)
    }
}
