//! Broker-only, per-child send right. No global IOSurface IDs.
#![allow(unsafe_code)]
use super::{ChildGuard, Command, Result};
use std::{ffi::c_void, sync::Mutex};

unsafe extern "C" {
    fn streaming_port_prepare() -> *mut c_void;
    fn streaming_port_restore(token: *mut c_void) -> bool;
    fn streaming_port_finish(token: *mut c_void, pid: i32) -> u32;
    fn streaming_port_close(port: u32);
    fn streaming_port_send(peer: u32, port: u32, generation: u32) -> bool;
}
pub(in crate::plugins::external) struct Port(u32);
impl Port {
    pub(in crate::plugins::external) fn available(&self) -> bool {
        self.0 != 0
    }
    pub(in crate::plugins::external) fn offer(&self, handle: usize, generation: u32) -> Result<()> {
        // SAFETY: a presenter-owned send right borrowed for this transfer.
        if unsafe { streaming_port_send(self.0, u32::try_from(handle)?, generation) } {
            Ok(())
        } else {
            Err("Apple surface channel closed".into())
        }
    }
}
impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: this instance is the sole owner of the returned send right.
        unsafe { streaming_port_close(self.0) }
    }
}

pub(super) fn spawn(cmd: &mut Command, enabled: bool) -> Result<(ChildGuard, Port)> {
    static LOCK: Mutex<()> = Mutex::new(());
    let lock = LOCK.lock().map_err(|_| "Apple worker spawn lock")?;
    if !enabled {
        return Ok((ChildGuard(cmd.spawn()?), Port(0)));
    }
    // SAFETY: only a one-use rendezvous is inherited. Restore the original
    // slots even on spawn failure, then check the kernel-supplied sender PID
    // before starting the reaper. Never retain a raw pointer beyond finish.
    unsafe {
        let token = streaming_port_prepare();
        if !token.is_null() {
            cmd.env("STREAMING_SURFACE_HANDSHAKE", "1");
        }
        let child = cmd.spawn().map(ChildGuard);
        let restored = streaming_port_restore(token);
        drop(lock);
        let pid = child.as_ref().map_or(0, |p| p.0.id() as i32);
        let port = Port(streaming_port_finish(token, pid));
        if !restored {
            return Err("Apple rendezvous cleanup failed".into());
        }
        Ok((child?, port))
    }
}
