//! A single retained delegate owns the notification categories. No foreign
//! callbacks enter Rust or hold pointers into an application or provider.
use super::*;
use std::ffi::{CString, c_char, c_void};
use std::ptr::NonNull;

unsafe extern "C" {
    fn streaming_notices_open() -> *mut c_void;
    fn streaming_notices_post(
        owner: *mut c_void,
        id: u64,
        strings: *const *const c_char,
        n: usize,
    ) -> bool;
    fn streaming_notices_poll(
        owner: *mut c_void,
        id: *mut u64,
        buffer: *mut u8,
        size: usize,
    ) -> i32;
    fn streaming_notices_close(owner: *mut c_void, id: u64);
    fn streaming_notices_release(owner: *mut c_void);
}

pub(super) struct Native(NonNull<c_void>);

impl Native {
    pub fn open(_: &str, _: &str) -> Result<Self> {
        // SAFETY: transfers one retained delegate on success.
        NonNull::new(unsafe { streaming_notices_open() })
            .map(Self)
            .ok_or_else(|| {
                "macOS notifications require an app bundle and an unclaimed notification center"
                    .into()
            })
    }
    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            actions: true,
            text_input: true,
        }
    }

    pub fn show(&mut self, id: Id, note: Notification<'_>) -> Result<()> {
        let input = note.input;
        let strings = [
            note.title,
            note.body,
            input.map_or("", |i| i.placeholder),
            input.map_or("", |i| i.submit),
        ]
        .into_iter()
        .chain(note.actions.iter().copied())
        .map(CString::new)
        .collect::<std::result::Result<Vec<_>, _>>()?;
        let pointers: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        // SAFETY: the delegate copies all four fields and n actions before return.
        if unsafe {
            streaming_notices_post(self.0.as_ptr(), id.0, pointers.as_ptr(), note.actions.len())
        } {
            Ok(())
        } else {
            Err("macOS notifications unavailable".into())
        }
    }

    pub fn poll(&mut self) -> Option<(Id, Response)> {
        let mut id = 0;
        let mut bytes = [0; MAX_REPLY + 1];
        // SAFETY: both out parameters are live and writable for this call.
        let code = unsafe {
            streaming_notices_poll(self.0.as_ptr(), &mut id, bytes.as_mut_ptr(), bytes.len())
        };
        let response = match code {
            -3 => Response::Closed,
            -2 => Response::Activated,
            -1 => Response::Reply(
                String::from_utf8(bytes[..bytes.iter().position(|b| *b == 0)?].to_vec()).ok()?,
            ),
            0..=2 => Response::Action(code as usize),
            _ => return None,
        };
        Some((Id(id), response))
    }

    pub fn close(&mut self, id: Id) {
        // SAFETY: self retains the delegate for the whole call.
        unsafe { streaming_notices_close(self.0.as_ptr(), id.0) }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: exactly balances open, after all requests were withdrawn.
        unsafe { streaming_notices_release(self.0.as_ptr()) }
    }
}
