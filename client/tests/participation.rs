use std::collections::BTreeMap;
use streaming_client_sdk::{
    cooperative::*,
    participation::*,
    plugins::{Plan, Plugin},
};

// This type belongs entirely to an independent publisher. The public API
// lets dependents register edits without giving them the dispatch handle.
mod publisher {
    use super::*;
    #[derive(Default)]
    pub struct Captions {
        lines: Transform<u8, String>,
    }
    impl Captions {
        pub fn edit(
            &mut self,
            binding: Binding<u8>,
            edit: impl Fn(&str) -> String + Send + Sync + 'static,
        ) -> Registration {
            self.lines
                .transform(binding, move |_, line| Some(edit(line)))
        }
        pub fn render(&self, track: u8, line: &str) -> String {
            let mut line = line.to_owned();
            self.lines
                .apply(&track, &mut line, |_, new| new.len() <= 128);
            line
        }
    }
}
#[test]
fn plugin_published_hook_uses_direct_imports_and_resolved_claims() {
    let mut packages = BTreeMap::new();
    let source = "https://github.com/demo/captions";
    for name in ["outsider", "uppercase", "captions", "prefix"] {
        let mut package: Plugin = serde_json::from_value(serde_json::json!({
            "source":format!("https://github.com/demo/{name}"),"version":"1.0.0"
        }))
        .unwrap();
        if name == "captions" {
            package
                .provides
                .insert("demo.captions".into(), "1.0.0".into());
        } else {
            if name != "outsider" {
                package.dependencies.insert(source.into(), "^1".into());
            }
            package.claims.insert(
                "demo.captions.edit".into(),
                streaming_client_sdk::plugins::Mode::Stackable,
            );
        }
        packages.insert(name.into(), package);
    }
    let plan = Plan::resolve(&packages).unwrap();
    let mut captions = publisher::Captions::default();
    let mut leases = vec![];
    for binding in plan.bindings("demo.captions.edit", Some("captions")) {
        let edit: fn(&str) -> String = match binding.id() {
            "prefix" => |s| format!("say {s}"),
            "uppercase" => str::to_uppercase,
            _ => panic!("missing direct import"),
        };
        leases.push(captions.edit(binding.only(2), edit).unwrap());
    }
    assert_eq!(captions.render(2, "hello"), "SAY HELLO");
    assert_eq!(captions.render(1, "hello"), "hello");
    leases[0].revoke();
    assert_eq!(captions.render(2, "hello"), "HELLO");
}

#[test]
fn format_and_slot_boundaries_survive_stacked_edits() {
    let mut h = ViewerHooks::default();
    let mut pad = Controller::default();
    h.controller_transform
        .decorate(Binding::new("left").only(1), |_, p| p.lt = 80)
        .unwrap();
    h.controller_transform
        .decorate(Binding::new("right").only(1), |_, p| p.rt = p.lt)
        .unwrap();
    h.controller(0, &mut pad);
    assert_eq!(pad, Controller::default());
    h.controller(1, &mut pad);
    assert_eq!((pad.lt, pad.rt), (80, 80));
    h.audio_filter
        .decorate(Binding::new("volume"), |_, v| v[0] /= 2)
        .unwrap();
    let bad = h
        .audio_filter
        .transform(Binding::new("short"), |_, _| Some(vec![]))
        .unwrap();
    let mut pcm = vec![12, 4];
    h.audio(
        PcmFormat {
            channels: 2,
            rate: 48000,
            speaker_mask: 3,
        },
        &mut pcm,
    );
    assert_eq!(pcm, [6, 4]);
    assert_eq!(bad.failures(), 1);
}
#[test]
fn frames_and_mappings_commit_together_before_composition() {
    let mut h = ViewerHooks::default();
    let info = Picture {
        width: 2,
        height: 2,
        format: 1,
        hdr: false,
        frame: 1,
        rtp: 0,
    };
    let view = View {
        source: [0., 0., 0.5, 1.],
        destination: [0., 0., 1., 1.],
    };
    h.video_transform
        .decorate(Binding::new("contrast"), |_, v| v[0] += 1)
        .unwrap();
    h.viewport_transform
        .contribute(Binding::new("bad"), move |_, _| {
            Some((
                vec![0; 4],
                View {
                    source: [f32::NAN; 4],
                    ..view
                },
            ))
        })
        .unwrap();
    h.viewport_transform
        .contribute(Binding::new("zoom"), move |_, v| {
            Some((vec![v[0]; 4], view))
        })
        .unwrap();
    h.video_compose
        .decorate(Binding::new("badge"), |_, v| v[0] = 9)
        .unwrap();
    let mut pixels = vec![1, 2, 3, 4];
    let mut maps = vec![];
    h.picture(info, &mut pixels, |m| maps.push(m));
    assert_eq!(maps, [view]);
    assert_eq!(pixels, [9, 2, 2, 2]);
}
#[test]
fn limits_respect_user_ceiling_and_discrete_rates() {
    let mut h = ViewerHooks::default();
    h.transport_constraints
        .constrain(Binding::new("a"), |_, _| Limits::new(6100, 6900))
        .unwrap();
    h.transport_constraints
        .constrain(Binding::new("b"), |_, _| Limits::new(6110, 6200))
        .unwrap();
    assert_eq!(h.bitrate_kbps(2, 500, 8000), 6500);
    assert_eq!(h.bitrate_kbps(2, 500, 6000), 6000);
    h.pacing_constraints
        .constrain(Binding::new("a"), |_, _| Limits::new(2000, 5000))
        .unwrap();
    let bad = h
        .pacing_constraints
        .constrain(Binding::new("b"), |_, _| Limits::new(6000, 7000))
        .unwrap();
    assert_eq!(h.horizon_us(8000), 5000);
    assert_eq!(bad.failures(), 1);
}
#[test]
fn secondary_limits_keep_primary_bounds_and_priority() {
    let mut app = ViewerHooks::default();
    app.transport_constraints
        .constrain(Binding::new("app"), |_, _| Limits::new(30_000, 42_000))
        .unwrap();
    app.pacing_constraints
        .constrain(Binding::new("app"), |_, _| {
            Some(Limits {
                min: 2000,
                max: 9000,
                preferred: Some(4000),
            })
        })
        .unwrap();
    let mut peer = ViewerHooks::default();
    peer.transport_constraints
        .constrain(Binding::new("peer"), |_, _| Limits::new(500, 26_000))
        .unwrap();
    peer.pacing_constraints
        .constrain(Binding::new("peer"), |_, _| {
            Some(Limits {
                min: 3500,
                max: 8000,
                preferred: Some(7500),
            })
        })
        .unwrap();
    assert_eq!(app.bitrate_kbps_with(8, 5000, 80_000, Some(&peer)), 40_000);
    assert_eq!(app.horizon_us_with(8000, Some(&peer)), 4000);
    assert_eq!(peer.horizon_us(8000), 7500);
}
#[test]
fn presentation_contributions_are_scoped() {
    let mut h = ViewerHooks::default();
    h.library_enrich
        .decorate(Binding::new("title"), |_, item| item.title.push('!'))
        .unwrap();
    h.library_filter
        .contribute(Binding::new("hide").only(10), |_, _| Some(false))
        .unwrap();
    assert!(h.listing(10, "hidden".into()).is_none());
    assert_eq!(h.listing(2, "shown".into()).unwrap().title, "shown!");
    for id in ["a", "b"] {
        h.ui_contribute
            .contribute(Binding::new(id).only("menu".to_owned()), |_, _| {
                Some(Element {
                    id: "show".into(),
                    label: "Show".into(),
                })
            })
            .unwrap();
    }
    assert_eq!(
        h.elements("menu")
            .iter()
            .map(|v| v.id.as_str())
            .collect::<Vec<_>>(),
        ["a/show", "b/show"]
    );
    assert!(h.elements("other").is_empty());
}

#[test]
fn actions_are_delivered_only_to_the_publisher_and_recheck_visibility() {
    let mut h = ViewerHooks::default();
    let visible = h
        .ui_contribute
        .contribute(Binding::new("owner"), |_, _| {
            Some(Element {
                id: "pin".into(),
                label: "Pin".into(),
            })
        })
        .unwrap();
    let (sender, recv) = std::sync::mpsc::channel();
    for id in ["owner", "other"] {
        let tx = sender.clone();
        h.ui_action
            .contribute(Binding::new(id), move |_, _| {
                tx.send(id).unwrap();
                Some(())
            })
            .unwrap();
    }
    assert!(h.activate("menu", "owner/pin"));
    assert!(!h.activate("menu", "other/pin"));
    assert!(!h.activate("menu", "owner/unpin"));
    visible.revoke();
    assert!(!h.activate("menu", "owner/pin"));
    assert_eq!(recv.try_iter().collect::<Vec<_>>(), ["owner"]);
}

#[test]
fn motor_filters_cannot_restart_a_stopped_channel() {
    let mut h = ViewerHooks::default();
    let bad = h
        .feedback_transform
        .transform(Binding::new("a"), |_, _| Some([20, 20]))
        .unwrap();
    h.feedback_transform
        .decorate(Binding::new("b").only(1), |_, values| values[1] /= 2)
        .unwrap();
    assert_eq!(h.motors(1, [0, 0]), [0, 0]);
    assert_eq!(h.motors(1, [0, 90]), [0, 45]);
    assert_eq!(bad.failures(), 1);
}
