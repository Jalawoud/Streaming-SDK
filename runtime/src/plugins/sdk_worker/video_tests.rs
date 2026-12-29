use super::*;

// Each request describes a role-specific operation. No surface or window is
// required, so the same test covers both renderers on either platform.
const CASES: &[(&str, &[u8], usize)] = &[
    ("core.grayscale", &[42], grayscale::TABLE_BYTES),
    ("core.sdl-render", &[renderer::GRAPH], renderer::GRAPH_BYTES),
    (
        "core.video-decoder",
        &[
            decoder::PLAN,
            decoder::DEVICE | decoder::SOFTWARE,
            decoder::AUTO,
        ],
        2,
    ),
    (
        "core.sdl-render",
        &[renderer::VULKAN_IMAGES, 1, 1, 1, 1, 1],
        1,
    ),
    (
        "core.dxgi-render",
        &[
            renderer::DXGI_MODE,
            1,
            1,
            1,
            1,
            1,
            1,
            1,
            116,
            0,
            0,
            0,
            120,
            0,
            0,
            0,
        ],
        3,
    ),
];

#[test]
fn video_workers_reject_unrelated_operations_and_short_buffers() -> Result<()> {
    for &(owner, request, size) in CASES {
        let mut plugin = Builtin::new(owner)?;
        assert_eq!(plugin.request(request, size)?.len(), size);
        assert!(plugin.request(request, size - 1).is_err());
        for &(other, input, _) in CASES {
            if other != owner {
                assert!(plugin.request(input, LIMIT).is_err());
            }
        }
    }
    Ok(())
}

fn check_reused_map(mut decoder: Builtin) -> Result<()> {
    // A failed conversion midway through the map must send nothing and
    // leave no bytes in the next request, even after a large request.
    let bad = decoder.request_with(4, |bytes| {
        bytes.extend_from_slice(&[decoder::PACKET, 0, 1]);
        Err("invalid packet flag".into())
    });
    assert!(bad.is_err());
    for packets in [decoder::MAX_PACKETS, 1, 0, 4] {
        let reply = decoder.request_with(4, |bytes| {
            bytes.extend([decoder::PACKET, 1, 0]);
            bytes.extend((packets as u32).to_le_bytes());
            bytes.extend(0u16.to_le_bytes());
            for _ in 0..packets {
                bytes.extend([1, 0, 0, 0, 2]);
            }
            Ok(())
        })?;
        assert_eq!(&*reply, &[3, 0, 0, 0]);
    }
    Ok(())
}

#[test]
fn native_packet_map_encoding() -> Result<()> {
    check_reused_map(Builtin::new("core.video-decoder")?)
}

// Check the policy replies against explicit outcomes, including modes that
// do not require a real display or decoder to exercise the stock worker.
#[cfg(any(windows, target_os = "linux"))]
fn presentation_choices() -> Result<()> {
    use decoder::{DEVICE, DIRECT, HARDWARE_ONLY, PLAN, SOFTWARE, SOFTWARE_ONLY, VAAPI};
    use renderer::{DXGI_WINDOW, FRAME, GATE, OVERLAY, REPAIR, STATS, VULKAN_SLOTS};
    let cases: &[(&str, &[u8], &[u8])] = &[
        (
            "core.video-decoder",
            &[PLAN, DIRECT | DEVICE | VAAPI | SOFTWARE, HARDWARE_ONLY],
            &[DIRECT, DEVICE, VAAPI],
        ),
        (
            "core.video-decoder",
            &[PLAN, DIRECT | VAAPI | SOFTWARE, SOFTWARE_ONLY],
            &[SOFTWARE],
        ),
        ("core.video-decoder", &[PLAN, DIRECT, SOFTWARE_ONLY], &[0]),
        ("core.video-decoder", &[PLAN, SOFTWARE, HARDWARE_ONLY], &[0]),
        // Slot replacement needs a repair provider that delegates deadlines.
        ("core.sdl-render", &[VULKAN_SLOTS, 1, 1, 1, 1, 1], &[1, 1]),
        ("core.sdl-render", &[VULKAN_SLOTS, 1, 1, 1, 0, 1], &[0, 0]),
        ("core.sdl-render", &[VULKAN_SLOTS, 1, 1, 0, 0, 1], &[0, 1]),
        // A generated frame cannot be repaired. Automatic feedback cannot gate.
        (
            "core.sdl-render",
            &[FRAME, 0, 0, 1, 1, 0, 1, 1],
            &[REPAIR | GATE | OVERLAY | STATS],
        ),
        ("core.sdl-render", &[FRAME, 1, 0, 1, 1, 1, 1, 0], &[OVERLAY]),
        (
            "core.sdl-render",
            &[FRAME, 0, 1, 1, 1, 0, 0, 1],
            &[GATE | STATS],
        ),
        ("core.dxgi-render", &[DXGI_WINDOW, 0, 1, 0, 1, 1], &[1]),
        ("core.dxgi-render", &[DXGI_WINDOW, 0, 1, 0, 1, 0], &[0]),
        (
            "core.dxgi-render",
            &[FRAME, 0, 0, 1, 0, 0, 1, 1],
            &[REPAIR | OVERLAY | STATS],
        ),
        ("core.dxgi-render", &[FRAME, 1, 0, 1, 0, 0, 0, 1], &[STATS]),
    ];
    for role in ["core.video-decoder", "core.sdl-render", "core.dxgi-render"] {
        let mut native = Builtin::new(role)?;
        let mut worker = Builtin::start_user(role)?;
        assert!(matches!(native.mode, Execution::Native(_)));
        assert!(matches!(worker.mode, Execution::User(_)));
        for &(owner, request, expected) in cases {
            if role == owner {
                assert_eq!(native.request(request, expected.len())?, expected);
                assert_eq!(worker.request(request, expected.len())?, expected);
                eprintln!("{owner} native + SDK User {request:?} -> {expected:?}");
            }
        }
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "requires SDK User worker isolation on the test machine"]
fn sdk_video_worker_matches_native() -> Result<()> {
    presentation_choices()?;
    check_reused_map(Builtin::start_user("core.video-decoder")?)?;
    for &(owner, request, size) in CASES {
        let mut native = Builtin::new(owner)?;
        assert!(matches!(native.mode, Execution::Native(_)));
        let mut worker = Builtin::start_user(owner)?;
        assert_eq!(
            worker.request(request, size)?,
            native.request(request, size)?
        );
        let (_, wrong_role, _) = CASES.iter().rev().find(|(id, _, _)| *id != owner).unwrap();
        assert!(worker.request(wrong_role, LIMIT).is_err());
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "requires SDK User worker isolation on the test machine"]
fn sdk_submit_graph_worker_matches_native() -> Result<()> {
    use renderer::{GRAPH, GRAPH_BYTES, GraphScale};
    // Both targets bundle the SDL policy used by SubmitGraph. This checks
    // its scale separately from the active presenter. DXGI must refuse it.
    for isolated in [false, true] {
        let open = if isolated {
            Builtin::start_user
        } else {
            Builtin::new
        };
        let mut sdl = open("core.sdl-render")?;
        let mut dxgi = open("core.dxgi-render")?;
        for role in [&sdl, &dxgi] {
            assert_eq!(matches!(role.mode, Execution::User(_)), isolated);
        }
        let bytes: [u8; GRAPH_BYTES] = sdl.request(&[GRAPH], GRAPH_BYTES)?.try_into().unwrap();
        assert_eq!(bytes.len(), 64 * 4);
        for (index, row) in bytes.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(u32::from_le_bytes(*row), (index as u32 + 1) * 1000);
        }
        let scale = GraphScale::parse(bytes).ok_or("invalid submit graph scale")?;
        for elapsed in (0..=65_000).chain([u32::MAX]) {
            assert_eq!(scale.height(elapsed), (elapsed / 1000).min(64) as u8);
        }
        assert!(sdl.request(&[GRAPH, 0], GRAPH_BYTES).is_err());
        assert!(dxgi.request(&[GRAPH], GRAPH_BYTES).is_err());
        eprintln!(
            "isolated={isolated} stock SDL GRAPH 64 thresholds, 65002 submit heights, malformed request and DXGI refused"
        );
    }
    Ok(())
}
