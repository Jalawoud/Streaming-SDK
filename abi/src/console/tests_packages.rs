//! Inert package bytes shared by the console unit and isolated utility tests.
pub(super) fn web_package() -> Vec<u8> {
    let mut bytes = b"WEB01\n".to_vec();
    for (name, data) in [
        (
            "index.html",
            br#"<script src="/assets/main.js"></script>"#.as_slice(),
        ),
        ("assets/main.js", b"start()"),
        ("assets/icon.png", &[0, 255, 1]),
    ] {
        bytes.extend((name.len() as u16).to_le_bytes());
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(name.as_bytes());
        bytes.extend(data);
    }
    bytes
}

pub(super) fn seat_package() -> Vec<u8> {
    // Inert format fixtures, matching the headers required by the seat SDK.
    let mut exe = [0; 112];
    exe[..2].copy_from_slice(b"MZ");
    exe[60] = 64;
    exe[64..70].copy_from_slice(b"PE\0\0\x64\x86");
    exe[88..90].copy_from_slice(&[11, 2]);
    let mut addon = exe;
    addon[87] = 0x20;
    let mut bytes = b"SEAT01\n".to_vec();
    for data in [
        b"fixture".as_slice(),
        b"controller",
        b"child",
        b"worker",
        &exe,
        &addon,
        &[4, 5, 6, 80, 93, 15],
    ] {
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
    }
    bytes
}
