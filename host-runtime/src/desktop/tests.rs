use super::*;
use streaming_desktop::tray::MenuId;

fn idle() -> Snapshot {
    Snapshot {
        name: "Example",
        supervised: false,
        session: SessionStatus::default(),
        request: None,
        updates: 0,
        muted: false,
    }
}

#[test]
fn notices_follow_transitions_without_repeating_the_poll() {
    let ready = idle();
    assert!(bundled(&ready, None).notices.is_empty());
    let mut live = ready.clone();
    live.session = SessionStatus {
        active_sessions: 1,
        application: Some("Chess".into()),
    };
    let streaming = bundled(&live, Some(&ready));
    assert!(streaming.title.contains("Streaming · Chess"));
    assert_eq!(streaming.notices.len(), 1);
    assert!(bundled(&live, Some(&live)).notices.is_empty());
    let mut paused = live.clone();
    paused.session.active_sessions = 0;
    let view = bundled(&paused, Some(&live));
    assert!(view.title.contains("Paused"));
    assert_ne!(streaming.icon.rgba(), view.icon.rgba());
    assert!(
        bundled(&ready, Some(&paused)).notices[0]
            .body
            .contains("stopped")
    );
    let mut update = ready.clone();
    update.updates = 2;
    assert!(bundled(&update, Some(&ready)).notices[0].page == Page::Updates);
    assert!(bundled(&update, Some(&update)).notices.is_empty());
}

#[test]
fn pairing_actions_only_open_the_current_console_draft() {
    let mut state = idle();
    state.request = Some((42, [127, 0, 0, 1].into()));
    let view = bundled(&state, None);
    let notice = &view.notices[0];
    assert!(notice.input.is_some());
    let page = notice.page;
    assert_eq!(
        route(page, Response::Activated, Some(42)).as_deref(),
        Some("/pair#ticket=42")
    );
    assert_eq!(
        route(page, Response::Action(0), Some(42)).as_deref(),
        Some("/pair#ticket=42")
    );
    assert_eq!(
        route(page, Response::Reply(" A&B #/☕ ".into()), Some(42)).as_deref(),
        Some("/pair#ticket=42&name=A%26B%20%23%2F%E2%98%95")
    );
    assert_eq!(
        route(page, Response::Reply("0123".into()), Some(42)).as_deref(),
        Some("/pair#ticket=42")
    );
    assert!(route(page, Response::Reply("Old".into()), Some(43)).is_none());
    assert!(route(page, Response::Activated, None).is_none());
    assert!(route(page, Response::Closed, Some(42)).is_none());
    assert!(route(page, Response::Action(5), Some(42)).is_none());
    assert!(route(Page::Home, Response::Reply("bad".into()), None).is_none());
}

#[test]
fn replacement_and_supervision_cannot_be_bypassed_by_stale_menu_events() {
    let mut controls = Controls::default();
    let replacement: Provider = |current, last| {
        let mut view = bundled(current, last);
        view.menu
            .retain(|(command, _)| *command != Command::Restart);
        view
    };
    let view = replacement(&idle(), None);
    let event = |c: Command| Event::Menu(MenuId(c as u32));
    let confirm = Event::Menu(MenuId(CONFIRM));
    assert!(
        controls
            .command(&view, event(Command::Restart), false)
            .is_none()
    );
    assert!(controls.command(&view, confirm, false).is_none());
    assert!(
        controls
            .command(&view, event(Command::Quit), true)
            .is_none()
    );
    assert!(controls.command(&view, confirm, true).is_none());
    assert!(
        controls
            .command(&view, event(Command::Quit), false)
            .is_none()
    );
    controls.confirm.as_mut().unwrap().1 -= CONFIRM_FOR;
    assert!(controls.command(&view, confirm, false).is_none());
    assert!(
        controls
            .command(&view, event(Command::Quit), false)
            .is_none()
    );
    assert!(controls.command(&view, confirm, false) == Some(Command::Quit));
    assert!(controls.command(&view, confirm, false).is_none());
    assert!(controls.command(&view, event(Command::Hide), false) == Some(Command::Hide));
}
