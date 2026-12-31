//! The focused menu shortcut belongs to the selected overlay's settings.
//! This policy handles one controller. Never combine gestures across pads.
const START: u32 = 0x10;
const BACK: u32 = 0x20;
const CHORD: u32 = START | BACK | 0x300;
pub const MENU_OPEN: u32 = START | 0x8000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuShortcut {
    Four,
    Pair,
    HoldSelect,
    HoldStart,
}

impl MenuShortcut {
    pub fn parse(setting: &str) -> Option<Self> {
        Some(match setting {
            "Start+Select+L1+R1" => Self::Four,
            "Start+Select" => Self::Pair,
            "Hold Select" => Self::HoldSelect,
            "Hold Start" => Self::HoldStart,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Four => "Start+Select+L1+R1",
            Self::Pair => "Start+Select",
            Self::HoldSelect => "Hold Select",
            Self::HoldStart => "Hold Start",
        }
    }

    fn buttons(self) -> u32 {
        match self {
            Self::Four => 0,
            Self::Pair => START | BACK,
            Self::HoldSelect => BACK,
            Self::HoldStart => START,
        }
    }
}

/// Older controller providers signal a local menu request by pulsing
/// Start+Y. Match the start of that pulse against the trusted attachment
/// and its configured shortcut. A physical Start+Y remains ordinary input.
#[derive(Default)]
pub struct MenuPulse {
    owner: u32,
}

impl MenuPulse {
    pub fn translated(
        &mut self,
        shortcut: Option<MenuShortcut>,
        (token, physical): (u32, u32),
        reported: u32,
    ) -> bool {
        if let Some(shortcut) = shortcut
            && token != 0
            && reported == MENU_OPEN
            && physical != MENU_OPEN
            && (self.owner == token
                || physical & CHORD == CHORD
                || (physical != 0 && physical == shortcut.buttons()))
        {
            self.owner = token;
            true
        } else {
            self.owner = 0;
            false
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MenuGesture {
    previous: Option<u32>,
    hidden: u32,
    chord_since: Option<u64>,
    waiting: Option<(u32, u64)>,
    tap: Option<(u32, u64)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MenuPress {
    pub buttons: u32,
    pub toggle: bool,
}

impl MenuGesture {
    /// A slow paint can span multiple input samples. Forget undecided
    /// presses and taps. An opener that we already consumed must not become
    /// a fresh disconnect when the same buttons are still down.
    pub fn after_gap(&mut self, now_ms: u64, raw: u32) -> u32 {
        let held = self.hidden & raw;
        let since = self.chord_since.filter(|_| raw & CHORD == CHORD);
        *self = Self {
            previous: (held != 0).then_some(raw),
            hidden: held,
            chord_since: since,
            ..Default::default()
        };
        if since.is_some_and(|at| now_ms.saturating_sub(at) >= 1500) {
            raw
        } else {
            raw & !held
        }
    }

    /// Keep short ordinary presses visible to the game for 60 ms when
    /// postponing a button to disambiguate a shortcut. The local disconnect
    /// chord remains available by holding it continuously for 1.5 seconds.
    pub fn sample(
        &mut self,
        shortcut: MenuShortcut,
        now_ms: u64,
        raw: u32,
        focused_menu: bool,
    ) -> MenuPress {
        let Some(last) = self.previous.replace(raw) else {
            return MenuPress {
                buttons: raw,
                toggle: false,
            };
        };
        let pressed = raw & !last;
        self.hidden &= raw;
        if raw & CHORD != CHORD {
            self.chord_since = None;
        } else if last & CHORD != CHORD {
            self.chord_since = Some(now_ms);
            self.hide(raw);
            return MenuPress {
                buttons: 0,
                toggle: true,
            };
        } else if self
            .chord_since
            .is_some_and(|at| now_ms.saturating_sub(at) >= 1500)
        {
            return MenuPress {
                buttons: raw,
                toggle: false,
            };
        }
        if focused_menu {
            self.hide(raw);
            // The caller routes raw navigation privately while focused.
            return MenuPress {
                buttons: if self.chord_since.is_some() {
                    raw & !CHORD
                } else {
                    raw
                },
                toggle: false,
            };
        }
        if self.tap.is_some_and(|(_, end)| now_ms >= end) {
            self.tap = None;
        }
        let keys = shortcut.buttons();
        let pair = shortcut == MenuShortcut::Pair;
        if let Some((held, deadline)) = self.waiting {
            if raw & held != held {
                self.waiting = None;
                self.tap = Some((held, now_ms + 60));
            } else if now_ms >= deadline {
                self.waiting = None;
                if !pair && raw == held {
                    self.hide(raw);
                    return MenuPress {
                        buttons: 0,
                        toggle: true,
                    };
                }
            }
        }
        if pressed != 0 {
            let pending = self.waiting.take().map_or(0, |(mask, _)| mask);
            if pair && raw == keys && (pending | pressed) == keys {
                self.hide(raw);
                return MenuPress {
                    buttons: 0,
                    toggle: true,
                };
            }
            if raw == pressed && pressed & keys == pressed && pressed & self.hidden == 0 {
                self.waiting = Some((pressed, now_ms + if pair { 120 } else { 750 }));
            }
        }
        let blocked = self.hidden | self.waiting.map_or(0, |(mask, _)| mask);
        let replay = self.tap.map_or(0, |(mask, _)| mask);
        MenuPress {
            buttons: (raw | replay) & !blocked,
            toggle: false,
        }
    }

    fn hide(&mut self, raw: u32) {
        self.hidden |= raw;
        self.waiting = None;
        self.tap = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_translated_opener_is_local_only_for_the_matching_attachment_and_press() {
        let mut pulse = MenuPulse::default();
        for choice in [
            MenuShortcut::Four,
            MenuShortcut::Pair,
            MenuShortcut::HoldStart,
            MenuShortcut::HoldSelect,
        ] {
            let shortcut = Some(choice);
            let gesture = if choice == MenuShortcut::Four {
                CHORD
            } else {
                choice.buttons()
            };
            assert!(!pulse.translated(None, (7, gesture), MENU_OPEN));
            assert!(!pulse.translated(shortcut, (0, gesture), MENU_OPEN));
            assert!(!pulse.translated(shortcut, (7, gesture), MENU_OPEN | 1));
            assert!(!pulse.translated(shortcut, (7, 0), MENU_OPEN));
            assert!(pulse.translated(shortcut, (7, gesture), MENU_OPEN));
            assert!(pulse.translated(shortcut, (7, 0), MENU_OPEN));
            assert!(!pulse.translated(shortcut, (8, 0), MENU_OPEN));
            assert!(pulse.translated(shortcut, (8, CHORD), MENU_OPEN));
            assert!(!pulse.translated(shortcut, (8, MENU_OPEN), MENU_OPEN));
            assert!(!pulse.translated(shortcut, (8, 0), MENU_OPEN));
            assert!(pulse.translated(shortcut, (7, gesture), MENU_OPEN));
            assert!(!pulse.translated(shortcut, (7, CHORD), CHORD));
            assert!(!pulse.translated(shortcut, (7, 0), MENU_OPEN));
        }
    }
    #[test]
    fn stalls_cannot_turn_opens_into_disconnects_or_replay_old_taps() {
        let mut g = MenuGesture::default();
        g.sample(MenuShortcut::Four, 0, 0, false);
        assert!(g.sample(MenuShortcut::Four, 10, CHORD, false).toggle);
        assert_eq!(g.after_gap(400, CHORD), 0);
        assert_eq!(g.sample(MenuShortcut::Four, 500, CHORD, true).buttons, 0);
        assert_eq!(g.after_gap(1510, CHORD), CHORD);
        assert_eq!(g.after_gap(1600, 0), 0);
        assert_eq!(g.after_gap(2000, CHORD), CHORD);
        g.sample(MenuShortcut::HoldStart, 2010, 0, false);
        assert_eq!(
            g.sample(MenuShortcut::HoldStart, 2020, START, false)
                .buttons,
            0
        );
        assert_eq!(g.after_gap(3060, START), START);
        assert!(!g.sample(MenuShortcut::HoldStart, 3070, START, false).toggle);
    }

    #[test]
    fn four_buttons_are_local_once_and_a_long_hold_can_still_leave() {
        let mut g = MenuGesture::default();
        let mut sample = |ms, raw, focus| g.sample(MenuShortcut::Four, ms, raw, focus);
        assert!(!sample(0, CHORD, true).toggle);
        assert!(!sample(1, 0, false).toggle);
        assert!(sample(10, CHORD, false).toggle);
        assert_eq!(sample(1509, CHORD, true).buttons, 0);
        assert_eq!(sample(1510, CHORD, true).buttons, CHORD);
        assert_eq!(sample(1520, START, false).buttons, 0);
        sample(1530, 0, false);
        assert_eq!(sample(1540, START, false).buttons, START);
        assert!(sample(1550, CHORD, true).toggle);
        assert_eq!(sample(1580, CHORD, false).buttons, 0);
    }
    #[test]
    fn short_taps_are_replayed_but_held_shortcuts_are_consumed_until_release() {
        for how in [MenuShortcut::HoldStart, MenuShortcut::HoldSelect] {
            let key = how.buttons();
            let mut g = MenuGesture::default();
            let mut sample = |ms, raw| g.sample(how, ms, raw, false);
            sample(0, 0);
            assert_eq!(sample(1, key).buttons, 0);
            assert_eq!(sample(50, 0).buttons, key);
            assert_eq!(sample(109, 0).buttons, key);
            assert_eq!(sample(110, 0).buttons, 0);
            sample(111, key);
            assert_eq!(sample(860, key).buttons, 0);
            assert!(sample(861, key).toggle);
            assert_eq!(
                sample(1700, key),
                MenuPress {
                    buttons: 0,
                    toggle: false
                }
            );
            sample(1710, 0);
            sample(1720, key);
            assert_eq!(sample(1721, key | 1).buttons, key | 1);
            assert!(!sample(2471, key).toggle);
        }
    }
    #[test]
    fn the_pair_has_a_deadline_and_needs_both_buttons() {
        let mut g = MenuGesture::default();
        let mut sample = |ms, raw| g.sample(MenuShortcut::Pair, ms, raw, false);
        let pair = START | BACK;
        sample(0, 0);
        assert_eq!(sample(12, START).buttons, 0);
        assert!(sample(131, pair).toggle);
        sample(150, 0);
        sample(160, BACK);
        assert_eq!(
            sample(280, pair),
            MenuPress {
                buttons: pair,
                toggle: false
            }
        );
        sample(300, 0);
        assert!(sample(310, pair).toggle);
        sample(320, 0);
        assert_eq!(sample(330, pair | 1).buttons, pair | 1);
        assert_eq!(MenuShortcut::parse("Other"), None);
    }
}
