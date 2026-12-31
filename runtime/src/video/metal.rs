//! Main-thread Cocoa view. The Rust owner outlives each synchronous submission.
#![allow(unsafe_code)]
use super::{Frame, Result};
use sdl2::{render::WindowCanvas, video::Window};
use std::{ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn streaming_metal_open(window: *mut sdl2::sys::SDL_Window, edr: bool) -> *mut c_void;
    fn streaming_metal_begin(
        view: *mut c_void,
        hdr: bool,
        pixel: *mut c_void,
        channel: *mut c_void,
    ) -> bool;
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
    pub fn open(window: &Window, edr: bool) -> Result<Self> {
        // SAFETY: the canvas retains this live Cocoa window throughout playback.
        NonNull::new(unsafe { streaming_metal_open(window.raw(), edr) })
            .map(Self)
            .ok_or_else(|| "Cannot create the Metal EDR view".into())
    }
    pub fn begin(&mut self, frame: &Frame, canvas: &mut WindowCanvas) -> Result<()> {
        // SAFETY: self uniquely owns the view and the current GL overlay context.
        if unsafe {
            sdl2::sys::SDL_RenderFlush(canvas.raw()) != 0
                || !streaming_metal_begin(
                    self.0.as_ptr(),
                    frame.1.tags[3] != 0,
                    frame.6.as_ref().map_or(std::ptr::null_mut(), |p| p.pixel),
                    frame
                        .6
                        .as_ref()
                        .map_or(std::ptr::null_mut(), |p| p.channel.as_ptr()),
                )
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

/// Keep decoder references local to a picture, including deferred submissions
/// and redraws. Park the spare CPU storage until this frame is recycled.
pub(super) struct Decoded {
    pixel: *mut c_void,
    channel: NonNull<c_void>,
    spare: Vec<u8>,
}
impl Decoded {
    pub fn new(channel: NonNull<c_void>) -> Self {
        Self {
            pixel: std::ptr::null_mut(),
            channel,
            spare: Vec::new(),
        }
    }
    pub fn ready(&self) -> bool {
        !self.pixel.is_null()
    }
    pub fn recycle(mut self, bytes: &mut Vec<u8>) {
        if self.ready() {
            *bytes = std::mem::take(&mut self.spare);
        }
    }
    pub unsafe fn receive(
        &mut self,
        decoder: NonNull<c_void>,
        bytes: &mut Vec<u8>,
        meta: &mut super::FrameMeta,
    ) -> i32 {
        unsafe extern "C" {
            fn ml_decoder_receive_vt(
                d: *mut c_void,
                out: *mut u8,
                len: i32,
                meta: *mut super::FrameMeta,
                pixel: *mut *mut c_void,
            ) -> i32;
        }
        // SAFETY: exclusive borrow of decoder, planar fallback and one retained output handle.
        let status = unsafe {
            ml_decoder_receive_vt(
                decoder.as_ptr(),
                bytes.as_mut_ptr(),
                bytes.len() as i32,
                meta,
                &mut self.pixel,
            )
        };
        if self.ready() {
            self.spare = std::mem::take(bytes);
        }
        status
    }
}
impl Drop for Decoded {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn CVPixelBufferRelease(pixel: *mut c_void);
        }
        // SAFETY: one retain by the linked decoder, released exactly once.
        if self.ready() {
            unsafe { CVPixelBufferRelease(self.pixel) }
        }
    }
}
