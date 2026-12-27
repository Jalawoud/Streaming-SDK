#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Hover,
    Down,
    Up,
    Move,
    Cancel,
    Buttons,
    Leave,
    CancelAll,
}

impl Phase {
    pub fn ends(self) -> bool {
        matches!(
            self,
            Self::Up | Self::Cancel | Self::Leave | Self::CancelAll
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Sample {
    pub x: u16,
    pub y: u16,
    pub pressure: u16,
    pub rotation: Option<u16>,
    pub tilt: Option<u8>,
    pub major: u16,
    pub minor: u16,
}

impl Sample {
    /// Convert the azimuth and inclination into signed pen tilt per axis.
    pub fn tilt_axes(self) -> Option<[i32; 2]> {
        let rotation = f64::from(self.rotation?).to_radians();
        let angle = f64::from(self.tilt?).to_radians();
        let tilt = |axis: f64| (axis * angle.sin()).atan2(angle.cos()).to_degrees().round() as i32;
        Some([tilt(-rotation.sin()), tilt(rotation.cos())])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Touch(u32),
    Pen { eraser: bool, buttons: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub tool: Tool,
    pub sample: Sample,
    pub touching: bool,
}
