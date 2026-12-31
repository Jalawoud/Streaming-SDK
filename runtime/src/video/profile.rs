//! One negotiated profile drives the wire, decoder, frame layout and presenter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile(pub i32, pub bool);
impl Profile {
    pub const H264: Self = Self(1, false);
    const NAMES: &'static [(&'static str, i32)] = &[
        ("pyrowave", 0x10000),
        ("pyrowave-444", 0x20000),
        ("pyrowave10", 0x40000),
        ("pyrowave10-444", 0x80000),
        ("h264", 1),
        ("h264-444", 4),
        ("hevc", 0x100),
        ("hevc10", 0x200),
        ("hevc-444", 0x400),
        ("hevc10-444", 0x800),
        ("av1", 0x1000),
        ("av110", 0x2000),
        ("av1-444", 0x4000),
        ("av110-444", 0x8000),
    ];
    pub fn parse(s: &str) -> Option<Self> {
        let (s, hdr) = s.strip_suffix("-hdr").map_or((s, false), |s| (s, true));
        let &(_, f) = Self::NAMES.iter().find(|&&(name, _)| name == s)?;
        let profile = Self(f, hdr);
        (!hdr || profile.ten()).then_some(profile)
    }
    #[cfg(target_os = "linux")]
    pub(crate) fn pacing_name(self) -> Option<String> {
        let &(name, _) = Self::NAMES.iter().find(|&&(_, f)| f == self.0)?;
        (!self.1 || self.ten()).then(|| {
            if self.1 {
                format!("{name}-hdr")
            } else {
                name.to_owned()
            }
        })
    }
    pub fn scm(self) -> u32 {
        match self.0 {
            0x10000 => 0x800000,
            0x20000 => 0x1000000,
            0x40000 => 0x2000000,
            0x80000 => 0x4000000,
            1 => 1,
            4 => 0x40000,
            0x100 => 0x100,
            0x200 => 0x200,
            0x400 => 0x80000,
            0x800 => 0x100000,
            0x1000 => 0x10000,
            0x2000 => 0x20000,
            0x4000 => 0x200000,
            0x8000 => 0x400000,
            _ => 0,
        }
    }
    pub fn ten(self) -> bool {
        self.0 & 0xcaa00 != 0
    }
    pub fn full(self) -> bool {
        self.0 & 0xacc04 != 0
    }
    pub fn size(self, mode: super::Mode) -> usize {
        let y = mode.pixels();
        let uv = mode.width.div_ceil(2) as usize * mode.height.div_ceil(2) as usize;
        (if self.full() { 3 * y } else { y + 2 * uv }) * (if self.ten() { 2 } else { 1 })
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn pacing_names_only_come_from_negotiated_profiles() {
    for &(name, code) in Profile::NAMES {
        for hdr in [false, true] {
            let profile = Profile(code, hdr);
            if hdr && !profile.ten() {
                assert_eq!(profile.pacing_name(), None);
                assert_eq!(Profile::parse(&format!("{name}-hdr")), None);
            } else {
                assert_eq!(
                    Profile::parse(&profile.pacing_name().unwrap()),
                    Some(profile)
                );
            }
        }
    }
    assert_eq!(Profile(0, false).pacing_name(), None);
    assert_eq!(Profile::parse("hevc10\0--stats"), None);
}
