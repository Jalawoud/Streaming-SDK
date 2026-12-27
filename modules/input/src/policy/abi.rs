/// One primary pad sample. All flags use 0 or 1. The caller owns the hold
/// timer and sends u64::MAX when there is no previous button press.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Frame {
    pub held_ns: u64,
    pub buttons: u32,
    pub mapped: u32,
    pub lx: i16,
    pub ly: i16,
    pub enabled: u8,
    pub mouse: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Motion {
    pub x: i16,
    pub y: i16,
    pub hold: u8,
    pub mouse: u8,
    pub left: u8,
    pub right: u8,
    pub stats: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Motors {
    pub low: u16,
    pub high: u16,
    pub duration_ms: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Table {
    pub version: u32,
    pub size: u32,
    pub disconnect: Option<extern "C" fn(u32) -> u8>,
    pub controller: Option<extern "C" fn(Frame) -> Motion>,
    pub shortcut: Option<extern "C" fn(i32) -> u8>,
    pub button: Option<extern "C" fn(u8, u8) -> u8>,
    pub wheel: Option<extern "C" fn(i32, u8) -> i8>,
    pub motors: Option<extern "C" fn(u32, u16, u16, u16) -> Motors>,
    pub waveform: Option<extern "C" fn(u32, u16, u32) -> u32>,
}
