use super::*;
fn invoke(scope: &mut Scope, data: serde_json::Value) -> Option<serde_json::Value> {
    let bytes = scope
        .request(
            &Cancellation::default(),
            2,
            &serde_json::to_vec(&data).unwrap(),
        )
        .ok()??;
    Some(serde_json::from_slice(&bytes).unwrap())
}
fn frame_scope(viewer: &Arc<Viewer>, name: &str) -> Scope {
    scope(
        viewer,
        &[serde_json::from_value(serde_json::json!(name)).unwrap()],
    )
}
#[test]
fn frame_permissions_are_independent_and_revocable() {
    use serde_json::json;
    let mode = Mode::parse("513x259x60").unwrap();
    let profile = Profile::parse("h264").unwrap();
    let source = vec![57; profile.size(mode)];
    for name in [
        "video.frame.read",
        "video.frame.write",
        "video.frame.transform",
        "video.frame.generate",
    ] {
        let viewer = Arc::new(Viewer::default());
        let mut hook = frame_scope(&viewer, name);
        assert!(viewer.picture_download_required());
        viewer.observe_picture(mode, profile, &source);
        let meta = invoke(&mut hook, json!({"op":"frameinfo"})).unwrap();
        assert_eq!(meta["size"], source.len());
        assert_eq!(meta["width"], 513);
        assert!(meta.get("data").is_none());
        let id = meta["sequence"].as_u64().unwrap();
        let read = json!({"op":"frameread","sequence":id,"offset":0,"length":3});
        let bytes = invoke(&mut hook, read.clone());
        if name.ends_with("read") || name.ends_with("transform") {
            assert_eq!(bytes.unwrap()["data"], json!([57, 57, 57]));
        } else {
            assert!(bytes.is_none());
        }
        assert!(
            invoke(
                &mut hook,
                json!({"op":"frameread","sequence":id,"offset":source.len(),"length":1})
            )
            .is_none()
        );
        let write = |seq: u64, kind: &str, len: usize| json!({"op":"framewrite","sequence":seq,"kind":kind,"offset":0,"data":[77],"repeat":len,"commit":true});
        for kind in ["write", "transform", "generate"] {
            assert!(invoke(&mut hook, write(id + 1, kind, source.len())).is_none());
            assert!(invoke(&mut hook, write(id, kind, source.len() - 1)).is_none());
            if !name.ends_with(kind) {
                assert!(invoke(&mut hook, write(id, kind, source.len())).is_none());
            }
        }
        if !name.ends_with("read") {
            let msg = write(id, name.rsplit('.').next().unwrap(), source.len());
            assert!(invoke(&mut hook, msg.clone()).is_some());
            assert!(invoke(&mut hook, msg).is_none());
        }
        let mut out = source.clone();
        viewer.apply_picture_plan(mode, profile, &mut out);
        let replace = name.ends_with("write") || name.ends_with("transform");
        assert!(out.iter().all(|v| *v == if replace { 77 } else { 57 }));
        let mut again = source.clone();
        viewer.apply_picture_plan(mode, profile, &mut again);
        assert_eq!(again, source);
        hook.answer("revoke");
        assert!(invoke(&mut hook, read).is_none());
        assert!(!viewer.picture_download_required());
    }
}
#[test]
fn frame_generation_only_uses_an_extra_slot() {
    use serde_json::json;
    let mode = Mode::parse("513x259x60").unwrap();
    let profile = Profile::parse("h264").unwrap();
    let viewer = Arc::new(Viewer::default());
    let mut hook = frame_scope(&viewer, "video.frame.generate");
    let source = vec![17; profile.size(mode)];
    viewer.observe_picture(mode, profile, &source);
    let seq = invoke(&mut hook, json!({"op":"frameinfo"})).unwrap()["sequence"].clone();
    assert!(invoke(&mut hook,json!({"op":"framewrite","kind":"generate","sequence":seq,"offset":0,"data":[35],"repeat":source.len(),"commit":true})).is_some());
    assert!(viewer.generation_ready(mode, profile));
    assert_eq!(
        viewer.take_generated(mode, profile).unwrap(),
        vec![35; source.len()]
    );
    assert!(viewer.take_generated(mode, profile).is_none());
    assert!(!viewer.generation_ready(mode, profile));
}

fn packet(op: u8, commit: u8, seq: u64, offset: u32, size: u32, bytes: &[u8]) -> Vec<u8> {
    let mut out = b"FRM1".to_vec();
    out.extend([op, commit]);
    out.extend(seq.to_le_bytes());
    out.extend(offset.to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(bytes);
    out
}

#[test]
fn frame_binary_roundtrip_and_rejection() {
    let mode = Mode::parse("1280x720x60").unwrap();
    let profile = Profile::parse("h264").unwrap();
    let source: Vec<u8> = (0..profile.size(mode)).map(|i| (i % 251) as u8).collect();
    let stop = Cancellation::default();
    let viewer = Arc::new(Viewer::default());
    let mut hook = frame_scope(&viewer, "video.frame.transform");
    viewer.observe_picture(mode, profile, &source);
    let meta = invoke(&mut hook, serde_json::json!({"op":"frameinfo"})).unwrap();
    assert_eq!(meta["version"], 1);
    assert_eq!(meta["full"], false);
    let id = meta["sequence"].as_u64().unwrap();
    for bad in [
        packet(0, 0, id, 0, 1_048_577, &[]),
        packet(0, 1, id, 0, 1, &[]),
        packet(0, 0, id, 0, 1, &[1]),
        packet(2, 0, id, 0, 2, &[1]),
        packet(1, 0, id, 0, 1, &[1]),
        packet(3, 0, id, 0, 1, &[1]),
    ] {
        assert!(hook.request(&stop, 7, &bad).is_err());
    }
    let mut expected = source.clone();
    for (index, chunk) in expected.chunks_mut(1 << 20).enumerate() {
        let offset = index << 20;
        let read = packet(0, 0, id, offset as u32, chunk.len() as u32, &[]);
        let result = hook.request(&stop, 7, &read).unwrap().unwrap();
        assert_eq!(result, chunk);
        for v in chunk.iter_mut() {
            *v = !*v;
        }
        let submit = packet(
            2,
            (offset + chunk.len() == source.len()) as u8,
            id,
            offset as u32,
            chunk.len() as u32,
            chunk,
        );
        assert!(hook.request(&stop, 8, &submit).unwrap().is_some());
    }
    let mut out = source.clone();
    viewer.apply_picture_plan(mode, profile, &mut out);
    assert_eq!(out, expected);
    let mut blind = frame_scope(&viewer, "video.frame.write");
    viewer.observe_picture(mode, profile, &source);
    let meta = invoke(&mut blind, serde_json::json!({"op":"frameinfo"})).unwrap();
    assert!(
        blind
            .request(
                &stop,
                7,
                &packet(0, 0, meta["sequence"].as_u64().unwrap(), 0, 3, &[])
            )
            .is_err()
    );
}

#[test]
fn frame_format_change_and_incomplete_input_retire_pins() {
    use serde_json::json;
    let mode = Mode::parse("513x259x60").unwrap();
    let profile = Profile::parse("hevc10").unwrap();
    let viewer = Arc::new(Viewer::default());
    let mut hook = frame_scope(&viewer, "video.frame.transform");
    let source = vec![0; profile.size(mode)];
    viewer.observe_picture(mode, profile, &source);
    let id = invoke(&mut hook, json!({"op":"frameinfo"})).unwrap()["sequence"].clone();
    let read = json!({"op":"frameread","sequence":id,"offset":0,"length":2});
    assert!(invoke(&mut hook, read.clone()).is_some());
    assert!(
        invoke(
            &mut hook,
            json!({"op":"framewrite","kind":"transform","sequence":id,
        "offset":0,"data":[0,4],"repeat":source.len()/2,"commit":true})
        )
        .is_none()
    );
    viewer.observe_picture(mode, profile, &source[1..]);
    assert!(invoke(&mut hook, read).is_none());
    viewer.observe_picture(mode, profile, &source);
    let id = invoke(&mut hook, json!({"op":"frameinfo"})).unwrap()["sequence"].clone();
    let msg = json!({"op":"framewrite","kind":"transform","sequence":id,
        "offset":0,"data":[255,3],"repeat":source.len()/2,"commit":true});
    assert!(invoke(&mut hook, msg.clone()).is_some());
    invoke(&mut hook, json!({"op":"frameinfo"}));
    assert!(invoke(&mut hook, msg).is_none());
    viewer.observe_picture(mode, Profile::H264, &vec![0; Profile::H264.size(mode)]);
    viewer.observe_picture(mode, profile, &source);
    let mut out = source.clone();
    viewer.apply_picture_plan(mode, profile, &mut out);
    assert_eq!(out, source);
}

#[test]
fn frame_queued_outputs_expire_and_cannot_survive_revocation() {
    use serde_json::json;
    let mode = Mode::parse("513x259x60").unwrap();
    let profile = Profile::H264;
    let source = vec![42; profile.size(mode)];
    for revoke in [true, false] {
        let viewer = Arc::new(Viewer::default());
        let mut hook = scope(&viewer, &[Grant::FrameWrite, Grant::FrameGenerate]);
        viewer.observe_picture(mode, profile, &source);
        let seq = invoke(&mut hook, json!({"op":"frameinfo"})).unwrap()["sequence"].clone();
        let write = json!({"op":"framewrite","sequence":seq,"kind":"write",
            "offset":0,"data":[3],"repeat":source.len(),"commit":true});
        assert!(invoke(&mut hook, write).is_some());
        assert!(!viewer.generation_ready(mode, profile));
        assert!(viewer.take_generated(mode, profile).is_none());
        if revoke {
            hook.answer("revoke");
        } else {
            std::thread::sleep(Duration::from_millis(120));
        }
        let mut out = source.clone();
        viewer.apply_picture_plan(mode, profile, &mut out);
        assert_eq!(source, out);
    }
}

#[test]
fn conflicting_ready_outputs_are_drained_and_revoked_media_leases_are_reusable() {
    use serde_json::json;
    fn independent_scope(slot: u8, viewer: &Arc<Viewer>, grants: &[Grant]) -> Scope {
        let mut scope = Scope::new(
            viewer.clone(),
            format!("core.session-hooks.meter{slot}"),
            Some([slot; 32]),
            grants.iter().copied().collect(),
            BTreeSet::new(),
            Arc::new(|| true),
        );
        scope.launcher = Some(Arc::default());
        scope.answer("hello 0123456789abcdef0123456789abcdef");
        let stop = Cancellation::default();
        assert!(
            scope
                .request(&stop, 1, br#"{"op":"snapshot"}"#)
                .unwrap()
                .is_none()
        );
        scope.answer("1 allow");
        assert!(scope.complete(&stop).unwrap().1.is_some());
        scope
    }

    let mode = Mode::parse("256x256x60").unwrap();
    let profile = Profile::parse("h264").unwrap();
    let source = vec![50; profile.size(mode)];
    for kind in ["transform", "generate"] {
        for values in [[71u8, 83u8], [83, 71]] {
            let viewer = Arc::new(Viewer::default());
            let mut a = independent_scope(
                1,
                &viewer,
                &[if kind == "transform" {
                    Grant::FrameTransform
                } else {
                    Grant::FrameGenerate
                }],
            );
            let mut b = independent_scope(
                2,
                &viewer,
                &[if kind == "transform" {
                    Grant::FrameTransform
                } else {
                    Grant::FrameGenerate
                }],
            );
            viewer.observe_picture(mode, profile, &source);
            for (s, v) in [(&mut b, values[1]), (&mut a, values[0])] {
                let seq = invoke(s, json!({"op":"frameinfo"})).unwrap()["sequence"].clone();
                assert!(invoke(s,json!({"op":"framewrite","kind":kind,"sequence":seq,"offset":0,"data":[v],"repeat":source.len(),"commit":true})).is_some());
            }
            for _ in 0..2 {
                if kind == "generate" {
                    assert!(viewer.take_generated(mode, profile).is_none());
                } else {
                    let mut out = source.clone();
                    viewer.apply_picture_plan(mode, profile, &mut out);
                    assert_eq!(out, source);
                }
            }
        }
    }
    let viewer = Arc::new(Viewer::default());
    let mut retired = vec![];
    for _ in 0..100 {
        let a = frame_scope(&viewer, "video.frame.read");
        a.answer("revoke");
        retired.push(a);
    }
    let mut b = Scope::new(
        viewer.clone(),
        "core.session-hooks.sound".into(),
        Some([2; 32]),
        [Grant::AudioLevels].into_iter().collect(),
        BTreeSet::new(),
        Arc::new(|| true),
    );
    b.launcher = Some(Arc::default());
    b.answer("hello 0123456789abcdef0123456789abcdef");
    assert!(b.grant_media());
    assert!(retired.iter().all(|s| s.media_lease().is_none()));
}

#[test]
fn disjoint_frame_edits_compose_in_either_order() {
    let mode = Mode::parse("256x256x60").unwrap();
    let profile = Profile::parse("h264").unwrap();
    let src = vec![50; profile.size(mode)];
    for indices in [[11, 17], [17, 11]] {
        let viewer = Arc::new(Viewer::default());
        let hooks = [
            frame_scope(&viewer, "video.frame.transform"),
            frame_scope(&viewer, "video.frame.transform"),
        ];
        viewer.observe_picture(mode, profile, &src);
        for (s, i) in hooks.iter().zip(indices) {
            let seq: serde_json::Value = serde_json::from_slice(&s.frame_info().unwrap()).unwrap();
            let mut data = src.clone();
            data[i] = i as u8;
            assert!(s.media_lease().unwrap().frames.as_ref().unwrap().write(
                seq["sequence"].as_u64().unwrap(),
                "transform",
                0,
                &data,
                1,
                true
            ));
        }
        let mut output = src.clone();
        viewer.apply_picture_plan(mode, profile, &mut output);
        let mut expected = src.clone();
        expected[11] = 11;
        expected[17] = 17;
        assert_eq!(output, expected);
    }
}
