//! Exercise the real session bus protocols without touching the user's desktop.
#![cfg(target_os = "linux")]
use std::{collections::HashMap, process::Command, sync::mpsc, thread, time::Duration};
use streaming_desktop::{Notification, Notifications, Response, TextInput, tray::*};
use zbus::{
    Connection,
    zvariant::{OwnedValue, Value},
};

const PATH: &str = "/org/freedesktop/Notifications";
const SERVICE: &str = "org.freedesktop.Notifications";
struct Server(mpsc::Sender<u32>, u32);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    fn get_capabilities(&self) -> Vec<&str> {
        vec!["actions", "inline-reply"]
    }
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &mut self,
        app: &str,
        replaces: u32,
        icon: &str,
        title: &str,
        body: &str,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expiration: i32,
    ) -> u32 {
        assert_eq!(
            (app, replaces, icon, title, body, expiration),
            ("Host", 0, "", "Pair", "A &amp; &lt;B&gt;", -1)
        );
        assert_eq!(actions, ["default", "", "0", "Open", "inline-reply", "Use"]);
        assert_eq!(
            <&str>::try_from(&hints["x-kde-reply-placeholder-text"]).unwrap(),
            "Name"
        );
        self.1 += 1;
        self.1
    }
    fn close_notification(&self, n: u32) {
        self.0.send(n).unwrap();
    }
}

#[test]
fn native_desktop_on_private_bus() {
    if std::env::var_os("STREAMING_DESKTOP_TEST_CHILD").is_none() {
        let result = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "native_desktop_on_private_bus"])
            .env("STREAMING_DESKTOP_TEST_CHILD", "1")
            .status();
        match result {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("dbus-run-session unavailable")
            }
            other => assert!(other.unwrap().success()),
        }
        return;
    }
    let (tx, rx) = mpsc::channel();
    let (ready, wait) = mpsc::channel();
    let (fire, events) = mpsc::channel();
    let rt = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let service = thread::spawn(move || {
        rt().block_on(async move {
            let bus = zbus::connection::Builder::session()
                .unwrap()
                .name(SERVICE)
                .unwrap()
                .serve_at(PATH, Server(tx, 0))
                .unwrap()
                .build()
                .await
                .unwrap();
            ready.send(()).unwrap();
            loop {
                match events.try_recv() {
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Ok((name, number, text)) => bus
                        .emit_signal(None::<&str>, PATH, SERVICE, name, &(number, text))
                        .await
                        .unwrap(),
                    _ => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        })
    });
    let timeout = Duration::from_secs(3);
    wait.recv_timeout(timeout).unwrap();
    let mut center = Notifications::open("org.test.host", "Host").unwrap();
    let note = Notification {
        title: "Pair",
        body: "A & <B>",
        actions: &["Open"],
        input: Some(TextInput {
            placeholder: "Name",
            submit: "Use",
        }),
    };
    let stale = center.show(note).unwrap();
    let second = center.show(note).unwrap();
    let third = center.show(note).unwrap();
    center.close(stale);
    assert_eq!(rx.recv_timeout(timeout).unwrap(), 1);
    for signal in [
        ("NotificationReplied", 1u32, "old"),
        ("ActionInvoked", 2, "5"),
        ("ActionInvoked", 2, "0"),
        ("NotificationReplied", 2, "again"),
        ("NotificationReplied", 3, "café"),
    ] {
        fire.send(signal).unwrap();
    }
    let mut next = || {
        (0..100).find_map(|_| {
            thread::sleep(Duration::from_millis(10));
            center.poll()
        })
    };
    assert!(next() == Some((second, Response::Action(0))));
    assert!(next() == Some((third, Response::Reply("café".into()))));
    drop(center);
    assert_eq!(rx.recv_timeout(timeout).unwrap(), 2);
    assert_eq!(rx.recv_timeout(timeout).unwrap(), 3);
    drop(fire);
    service.join().unwrap();

    let (tx, rx) = mpsc::channel();
    let icon = Icon::from_rgba(1, 1, vec![255; 4]).unwrap();
    let tray =
        Tray::new(TrayConfig::new(icon).menu(Menu::new().item(MenuItem::button(42, "Open"))))
            .unwrap();
    let handle = tray.handle();
    let runner = thread::spawn(move || {
        tray.run(move |event| {
            let _ = tx.send(event);
        })
        .unwrap()
    });
    rt().block_on(async {
        let bus = Connection::session().await.unwrap();
        let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        bus.call_method(
            Some(name.as_str()),
            "/MenuBar",
            Some("com.canonical.dbusmenu"),
            "Event",
            &(1i32, "clicked", Value::from(0i32), 0u32),
        )
        .await
        .unwrap();
    });
    assert_eq!(rx.recv_timeout(timeout).unwrap(), Event::Menu(MenuId(42)));
    handle.quit().unwrap();
    runner.join().unwrap();
    assert!(handle.set_tooltip("gone").is_err());
}
