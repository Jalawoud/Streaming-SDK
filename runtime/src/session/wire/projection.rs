//! Two installed declarations and two hooks on one paired loopback session.
use super::*;
use crate::{control::protocol_tests::Peer, plugins::packaged::Slot};
use serde_json::json;
use std::{fs, path::Path, process::Command};
use streaming_client_plugins::{Manager, Paths};

fn build(dir: &Path, name: &str, first: bool) -> Result<()> {
    for role in ["client-protocol", "session-hooks"] {
        let binding = json!({
            "id":format!("core.{role}.{name}"), "name":name, "contract":format!("{role}/1"),
        });
        fs::write(
            dir.join(format!("{role}.{name}.json")),
            serde_json::to_vec(&binding)?,
        )?;
    }
    let (id, field, route) = if first {
        (6000, "FieldA", "read-a")
    } else {
        (6001, "FieldB", "read-b")
    };
    let declaration = json!({"extensions":{
        "server_fields":[field],
        "routes":[{"operation":route,"path":route,"scope":"connected","method":"GET",
                   "write":false,"max_reply":256}],
        "transport":{"samples":true,"units":first,"poll_ms":5,
            "channels":[{"offer":format!("x-{name}"),"value":1,"messages":[
                {"id":id,"max":2,"send":true,"receive":true,"reliable":true}
            ]}]}
    }});
    fs::write(
        dir.join(format!("core.client-protocol.{name}.json")),
        serde_json::to_vec(&declaration)?,
    )?;
    let filename = format!(
        "core.session-hooks.{name}.{}",
        std::env::consts::DLL_EXTENSION
    );
    let mut cc = Command::new(
        std::env::var_os("CC").unwrap_or_else(|| if cfg!(windows) { "gcc" } else { "cc" }.into()),
    );
    cc.current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-shared",
            "-I../client/include",
        ])
        .arg(if cfg!(windows) {
            "-static-libgcc"
        } else {
            "-fPIC"
        });
    if first {
        cc.arg("-DFIRST");
    }
    assert!(
        cc.arg("native/tests/hook_scope.c")
            .arg("-o")
            .arg(dir.join(filename))
            .status()?
            .success()
    );
    Ok(())
}

#[test]
#[ignore = "requires actual SDK User workers, paired loopback TLS and a C compiler; run alone"]
fn isolated_hook_projection() -> Result<()> {
    let _guard = super::super::tests::TRANSPORT.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let package = root.join("core-plugins");
    fs::create_dir(&package)?;
    build(&package, "first", true)?;
    build(&package, "second", false)?;
    let manager = Manager::new(
        "test.hooks",
        "1.0.0",
        Paths {
            private_data: Some(root.into()),
            bundled_plugins: Some(package),
        },
    )?;
    for sandbox in [true, false] {
        let (peer, host) = Peer::paired()?;
        let mut prefs = manager.preferences();
        let protocol = Protocol::select(&mut prefs)?;
        let selections = prefs.arrange(Slot::SessionHooks)?.plugins;
        assert_eq!(selections.len(), 2);
        let viewer = crate::viewer::Viewer::test_reviewable();
        let mut session = Session::start_with(
            selections,
            Default::default(),
            crate::video::Profile::H264,
            Arc::new(protocol),
            Arc::new(host),
            42,
            None,
            viewer.clone(),
            if sandbox {
                Instance::<Stream>::isolated_fixture
            } else {
                Instance::<Stream>::start
            },
        )?;
        describe("a=x-first:1\na=x-second:1", &[], false);
        let live = session.connected(json!({
            "app":42, "prepared":"unselected", "server":{"fields":{
                "FieldA":["firstSample"], "FieldB":["secondSample"], "other":["unselected"]
            }}
        }))?;
        let units = ACTIVE
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .listeners
            .iter()
            .map(|listener| listener.units.clone())
            .collect::<Vec<_>>();
        assert!(units.iter().all(|gate| !gate.load(Ordering::Acquire)));
        viewer.test_confirm_video("core.session-hooks.first");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !units.iter().any(|gate| gate.load(Ordering::Acquire)) {
            assert!(Instant::now() < deadline, "video approval was not applied");
            thread::sleep(Duration::from_millis(2));
        }
        message(6000, &[10]);
        message(6001, &[11]);
        arrival(12, 42, true, 2, 3, b"ab");
        // Both try the other declaration's route before sending anything
        // legitimate. Only one request can reach this paired host.
        peer.reply("serverinfo", "<hostname>test</hostname><uniqueid>fixture</uniqueid><PairStatus>1</PairStatus><appversion>7.1.0.0</appversion><state>TEST_SERVER_BUSY</state><currentgame>42</currentgame>")?;
        peer.reply("read-a", "pass")?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut outgoing = Vec::new();
        while outgoing.len() < 2 && Instant::now() < deadline {
            session.drain_with(|id, bytes, delivery| {
                assert!(delivery.reliable);
                outgoing.push((id, bytes.to_vec()));
                true
            });
            thread::sleep(Duration::from_millis(2));
        }
        outgoing.sort();
        assert_eq!(outgoing, [(6000, vec![10, 3]), (6001, vec![11, 2])]);
        drop(live);
        drop(session);
        eprintln!(
            "sandbox={sandbox}: connected route result and peer-specific projections passed, sibling fields, units, messages and route denied"
        );
    }
    Ok(())
}
