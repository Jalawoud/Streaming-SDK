//! Main-thread Cocoa view. The Rust owner outlives each synchronous submission.
#![allow(unsafe_code)]
use super::{Frame, Result};
use sdl2::{render::WindowCanvas, video::Window};
use std::{ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn streaming_metal_open(window: *mut sdl2::sys::SDL_Window) -> *mut c_void;
    fn streaming_metal_begin(view: *mut c_void, hdr: bool) -> bool;
    fn streaming_metal_present(
        view: *mut c_void,
        data: *const u8,
        len: usize,
        w: u32,
        h: u32,
        full_chroma: bool,
        full_range: bool,
        hud: bool,
    ) -> bool;
    fn streaming_metal_close(view: *mut c_void);
}

pub(super) struct Presenter(NonNull<c_void>);

impl Presenter {
    pub fn open(window: &Window) -> Result<Self> {
        // SAFETY: the canvas retains this live Cocoa window throughout playback.
        NonNull::new(unsafe { streaming_metal_open(window.raw()) })
            .map(Self)
            .ok_or_else(|| "Cannot create the Metal EDR view".into())
    }
    pub fn begin(&mut self, frame: &Frame, canvas: &mut WindowCanvas) -> Result<()> {
        // SAFETY: self uniquely owns the view and the current GL overlay context.
        if unsafe {
            sdl2::sys::SDL_RenderFlush(canvas.raw()) != 0
                || !streaming_metal_begin(self.0.as_ptr(), frame.1.tags[3] != 0)
        } {
            return Err("Cannot prepare the Metal overlay".into());
        }
        Ok(())
    }
    pub fn present(&mut self, frame: &Frame, canvas: &mut WindowCanvas, hud: bool) -> Result<()> {
        // SAFETY: the layout is checked against len before copying. No CPU
        // pointers are retained beyond this call, including on GPU timeout.
        if unsafe {
            sdl2::sys::SDL_RenderFlush(canvas.raw()) != 0
                || !streaming_metal_present(
                    self.0.as_ptr(),
                    frame.0.as_ptr(),
                    frame.0.len(),
                    frame.3.width,
                    frame.3.height,
                    frame.2.full(),
                    frame.1.tags[2] & 2 != 0,
                    hud,
                )
        } {
            return Err("Metal EDR presentation failed".into());
        }
        Ok(())
    }
}
impl Drop for Presenter {
    fn drop(&mut self) {
        // SAFETY: paired with the sole successful open.
        unsafe { streaming_metal_close(self.0.as_ptr()) }
    }
}
