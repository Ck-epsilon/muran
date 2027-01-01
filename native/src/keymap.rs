//! One keyboard map for listening shortcuts and the shortcut-help dialog.
//!
//! The bindings are deliberately data, not a chain of `key_pressed` checks.
//! The legacy browser handler rejected only Ctrl/Alt/Meta and then tested
//! individual keys, so incidental Shift+letter presses also matched. Here a
//! chord has an exact modifier set: an undocumented Ctrl/Alt/Shift variant is
//! never an alias for its plain key.

use eframe::egui::{Context, Event, InputState, Key, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Modifier {
    None,
    Shift,
    Ctrl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub key: Key,
    pub modifier: Modifier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HelpCommand {
    Close,
    FocusNext,
    FocusPrevious,
    SectionPrevious,
    SectionNext,
    Activate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMode {
    /// The listening screens' normal shortcuts.
    Listening,
    /// The shortcut sheet owns the keyboard. No listening action exists here.
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiCommand {
    Shortcut(Shortcut),
    Help(HelpCommand),
}

/// A resolved, parameterised action rather than a raw key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shortcut {
    TogglePlay,
    StepTrack(i32),
    StepSentence(i32),
    SeekBy(i32),
    SeekStart,
    SeekBeforeEnd,
    VolumeBy(i32),
    ToggleMute,
    CycleTone,
    ToggleSentenceLoop,
    TogglePinned,
    ToggleFloating,
    ChooseSubtitle,
    ReplayFromStart,
    NudgeOffset(i32),
    ResetOffset,
    Rescan,
    StepWork(i32),
    SelectTrack(usize),
    OpenTracksDetail,
    OpenArtworkDetail,
    OpenLibrary,
    OpenHelp,
    ChooseFolder,
    RetryPlayback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HelpTopic {
    TogglePlay,
    StepTrack,
    StepSentence,
    SeekBy,
    SeekStart,
    SeekBeforeEnd,
    VolumeBy,
    ToggleMute,
    CycleTone,
    ToggleSentenceLoop,
    TogglePinned,
    ToggleFloating,
    ChooseSubtitle,
    ReplayFromStart,
    NudgeOffset,
    ResetOffset,
    Rescan,
    StepWork,
    SelectTrack,
    OpenTracksDetail,
    OpenArtworkDetail,
    OpenLibrary,
    OpenHelp,
    ChooseFolder,
    RetryPlayback,
}

impl Shortcut {
    /// Window-level and file-picking actions remain useful before a library is
    /// selected. Everything else follows the legacy requirement that a
    /// library, playing work and track are loaded.
    pub const fn needs_listening_target(self) -> bool {
        !matches!(
            self,
            Self::OpenHelp | Self::ChooseFolder | Self::TogglePinned | Self::ToggleFloating
        )
    }

    pub const fn help_topic(self) -> HelpTopic {
        match self {
            Self::TogglePlay => HelpTopic::TogglePlay,
            Self::StepTrack(_) => HelpTopic::StepTrack,
            Self::StepSentence(_) => HelpTopic::StepSentence,
            Self::SeekBy(_) => HelpTopic::SeekBy,
            Self::SeekStart => HelpTopic::SeekStart,
            Self::SeekBeforeEnd => HelpTopic::SeekBeforeEnd,
            Self::VolumeBy(_) => HelpTopic::VolumeBy,
            Self::ToggleMute => HelpTopic::ToggleMute,
            Self::CycleTone => HelpTopic::CycleTone,
            Self::ToggleSentenceLoop => HelpTopic::ToggleSentenceLoop,
            Self::TogglePinned => HelpTopic::TogglePinned,
            Self::ToggleFloating => HelpTopic::ToggleFloating,
            Self::ChooseSubtitle => HelpTopic::ChooseSubtitle,
            Self::ReplayFromStart => HelpTopic::ReplayFromStart,
            Self::NudgeOffset(_) => HelpTopic::NudgeOffset,
            Self::ResetOffset => HelpTopic::ResetOffset,
            Self::Rescan => HelpTopic::Rescan,
            Self::StepWork(_) => HelpTopic::StepWork,
            Self::SelectTrack(_) => HelpTopic::SelectTrack,
            Self::OpenTracksDetail => HelpTopic::OpenTracksDetail,
            Self::OpenArtworkDetail => HelpTopic::OpenArtworkDetail,
            Self::OpenLibrary => HelpTopic::OpenLibrary,
            Self::OpenHelp => HelpTopic::OpenHelp,
            Self::ChooseFolder => HelpTopic::ChooseFolder,
            Self::RetryPlayback => HelpTopic::RetryPlayback,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Binding {
    pub chord: Chord,
    pub shortcut: Shortcut,
}

const NONE: Modifier = Modifier::None;
const SHIFT: Modifier = Modifier::Shift;
const CTRL: Modifier = Modifier::Ctrl;

const fn on(key: Key, modifier: Modifier, shortcut: Shortcut) -> Binding {
    Binding {
        chord: Chord { key, modifier },
        shortcut,
    }
}

/// The single list consulted both by input dispatch and by the help sheet's
/// coverage test. Order is presentation-independent; duplicate chords are
/// rejected in tests.
pub const BINDINGS: &[Binding] = &[
    on(Key::Space, NONE, Shortcut::TogglePlay),
    on(Key::PageUp, NONE, Shortcut::StepTrack(-1)),
    on(Key::PageDown, NONE, Shortcut::StepTrack(1)),
    on(Key::ArrowLeft, NONE, Shortcut::SeekBy(-5000)),
    on(Key::ArrowRight, NONE, Shortcut::SeekBy(5000)),
    on(Key::ArrowUp, NONE, Shortcut::VolumeBy(5)),
    on(Key::ArrowDown, NONE, Shortcut::VolumeBy(-5)),
    on(Key::Home, NONE, Shortcut::SeekStart),
    on(Key::End, NONE, Shortcut::SeekBeforeEnd),
    on(Key::Enter, NONE, Shortcut::RetryPlayback),
    on(Key::M, NONE, Shortcut::ToggleMute),
    on(Key::E, NONE, Shortcut::CycleTone),
    on(Key::S, NONE, Shortcut::ToggleSentenceLoop),
    on(Key::T, NONE, Shortcut::TogglePinned),
    on(Key::B, NONE, Shortcut::ToggleFloating),
    on(Key::V, NONE, Shortcut::ChooseSubtitle),
    on(Key::R, NONE, Shortcut::ReplayFromStart),
    on(Key::L, NONE, Shortcut::OpenTracksDetail),
    on(Key::C, NONE, Shortcut::OpenArtworkDetail),
    on(Key::O, NONE, Shortcut::OpenLibrary),
    on(Key::H, NONE, Shortcut::OpenHelp),
    on(Key::Comma, NONE, Shortcut::NudgeOffset(-100)),
    on(Key::Period, NONE, Shortcut::NudgeOffset(100)),
    on(Key::Backspace, NONE, Shortcut::ResetOffset),
    on(Key::OpenBracket, NONE, Shortcut::StepWork(-1)),
    on(Key::CloseBracket, NONE, Shortcut::StepWork(1)),
    on(Key::F5, NONE, Shortcut::Rescan),
    on(Key::Num0, NONE, Shortcut::SelectTrack(9)),
    on(Key::Num1, NONE, Shortcut::SelectTrack(0)),
    on(Key::Num2, NONE, Shortcut::SelectTrack(1)),
    on(Key::Num3, NONE, Shortcut::SelectTrack(2)),
    on(Key::Num4, NONE, Shortcut::SelectTrack(3)),
    on(Key::Num5, NONE, Shortcut::SelectTrack(4)),
    on(Key::Num6, NONE, Shortcut::SelectTrack(5)),
    on(Key::Num7, NONE, Shortcut::SelectTrack(6)),
    on(Key::Num8, NONE, Shortcut::SelectTrack(7)),
    on(Key::Num9, NONE, Shortcut::SelectTrack(8)),
    on(Key::PageUp, SHIFT, Shortcut::StepSentence(-1)),
    on(Key::PageDown, SHIFT, Shortcut::StepSentence(1)),
    on(Key::Comma, SHIFT, Shortcut::NudgeOffset(-20)),
    on(Key::Period, SHIFT, Shortcut::NudgeOffset(20)),
    on(Key::O, CTRL, Shortcut::ChooseFolder),
];

pub fn binding_for(chord: Chord) -> Option<Shortcut> {
    BINDINGS
        .iter()
        .find(|binding| binding.chord == chord)
        .map(|binding| binding.shortcut)
}

/// Normalise one real egui key event. The browser used `event.code` for Space,
/// commas/periods and digits, and `event.key` for everything else. Keep that
/// distinction so keyboard layouts do not move the comma/period nudges.
fn is_code_key(key: Key) -> bool {
    matches!(
        key,
        Key::Space
            | Key::Comma
            | Key::Period
            | Key::Num0
            | Key::Num1
            | Key::Num2
            | Key::Num3
            | Key::Num4
            | Key::Num5
            | Key::Num6
            | Key::Num7
            | Key::Num8
            | Key::Num9
    )
}

fn chord_from_event(key: Key, physical_key: Option<Key>, modifiers: Modifiers) -> Option<Chord> {
    // Exactly the families the browser read from `event.code`: use physical
    // locations even when a layout (or Shift) changes the produced character.
    // If a physical non-code key produces a comma/digit, the browser's code
    // check would not match it either, so it must not become a stray binding.
    let layout_key = match physical_key {
        Some(physical) if is_code_key(physical) => physical,
        Some(_) if is_code_key(key) => return None,
        _ => key,
    };
    // `command` mirrors Ctrl on Windows/Linux. A genuinely separate Command
    // key (mac_cmd, or command without Ctrl) is not one of our chords.
    if modifiers.alt || modifiers.mac_cmd || (modifiers.command && !modifiers.ctrl) {
        return None;
    }
    let modifier = match (modifiers.ctrl, modifiers.shift) {
        (false, false) => Modifier::None,
        (false, true) => Modifier::Shift,
        (true, false) => Modifier::Ctrl,
        // Ctrl+Shift has no binding; never fall through to the plain chord.
        (true, true) => return None,
    };
    Some(Chord {
        key: layout_key,
        modifier,
    })
}

fn help_command(chord: Chord) -> Option<HelpCommand> {
    match (chord.key, chord.modifier) {
        (Key::Escape, NONE) => Some(HelpCommand::Close),
        (Key::Tab, NONE) => Some(HelpCommand::FocusNext),
        (Key::Tab, SHIFT) => Some(HelpCommand::FocusPrevious),
        (Key::ArrowLeft, NONE) => Some(HelpCommand::SectionPrevious),
        (Key::ArrowRight, NONE) => Some(HelpCommand::SectionNext),
        (Key::Enter | Key::Space, NONE) => Some(HelpCommand::Activate),
        _ => None,
    }
}

pub fn route(mode: InputMode, chord: Chord) -> Option<UiCommand> {
    match mode {
        InputMode::Listening => binding_for(chord)
            // The handler rejects Ctrl/Alt/Meta at the top, but does not reject
            // Shift for its other keys: Shift+M, Shift+Enter and the physical
            // Shift+digit/Space keys still reach the same action. Bindings that
            // have a distinct Shift meaning (sentences and fine subtitle
            // nudges) are matched first above and must not fall back.
            // This is listening routing only: Shift+Tab and Shift+letter must
            // not become help-navigation commands.
            .or_else(|| {
                (chord.modifier == Modifier::Shift)
                    .then(|| {
                        binding_for(Chord {
                            modifier: Modifier::None,
                            ..chord
                        })
                    })
                    .flatten()
            })
            .map(UiCommand::Shortcut),
        InputMode::Help => help_command(chord).map(UiCommand::Help),
    }
}

/// Remove only key events this mode owns. Text, pointer and unrelated keys
/// remain for the widget (or modal) that is legitimately focused. Repeats
/// keep working for listening controls, but cannot race through help focus.
pub fn take_commands(input: &mut InputState, mode: InputMode) -> Vec<UiCommand> {
    let mut commands = Vec::new();
    input.events.retain(|event| {
        let Event::Key {
            key,
            physical_key,
            pressed: true,
            repeat,
            modifiers,
        } = event
        else {
            return true;
        };
        let Some(chord) = chord_from_event(*key, *physical_key, *modifiers) else {
            return true;
        };
        let Some(command) = route(mode, chord) else {
            return true;
        };
        if mode == InputMode::Listening || !*repeat {
            commands.push(command);
        }
        false
    });
    commands
}

/// A focused text field owns every listening key so typing never triggers a
/// shortcut. Ordinary focused controls (buttons, sliders) keep their arrows
/// and Enter, but Space still toggles playback: the listening-room help says
/// so, and losing the only play/pause key while a button happens to keep
/// focus is a worse surprise. `global_keys` reserves Space for playback before
/// the page builds its widgets, so the focused control never sees the key.
pub fn key_input_available(ctx: &Context, modal_open: bool) -> bool {
    !modal_open && !ctx.egui_wants_keyboard_input()
}

/// True when a non-text egui control (an ordinary button, slider, ...) holds
/// keyboard focus. Text fields are excluded: they own Space for typing.
pub fn control_has_focus(ctx: &Context) -> bool {
    ctx.egui_wants_keyboard_input() && !ctx.text_edit_focused()
}

/// Reserve one pressed Space for play/pause while a non-text control holds
/// focus. The event is removed before any widget is built this frame, so egui
/// cannot also synthesize a click on the focused button. Returns true when a
/// listening Space chord was found and consumed. Other keys stay untouched for
/// the focused widget (Enter still activates it).
pub fn take_space_play(input: &mut InputState) -> bool {
    let mut found = false;
    input.events.retain(|event| {
        let Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return true;
        };
        let Some(chord) = chord_from_event(*key, *physical_key, *modifiers) else {
            return true;
        };
        if chord.key == Key::Space
            && route(InputMode::Listening, chord) == Some(UiCommand::Shortcut(Shortcut::TogglePlay))
        {
            found = true;
            false
        } else {
            true
        }
    });
    found
}

/// Same inclusive `[0, duration - 60]` clamp as the earlier handler.
pub const fn seek_target(position_ms: u64, duration_ms: u64, delta_ms: i32) -> u64 {
    let upper = if duration_ms > 60 {
        duration_ms - 60
    } else {
        0
    };
    let target = position_ms as i64 + delta_ms as i64;
    if target < 0 {
        0
    } else if target as u64 > upper {
        upper
    } else {
        target as u64
    }
}

/// End goes 1.2 s before the end only for a track longer than 1.3 s.
pub const fn end_target(duration_ms: u64) -> Option<u64> {
    if duration_ms > 1300 {
        Some(duration_ms - 1200)
    } else {
        None
    }
}

/// Round to whole percent, add the step, clamp, and return 0..1 volume.
pub fn volume_target(volume: f32, step: i32) -> f32 {
    let current = (volume * 100.0).round() as i32;
    (current + step).clamp(0, 100) as f32 / 100.0
}

/// Work selection moves exactly one index and does not wrap at either end.
pub const fn step_index(current: usize, len: usize, delta: i32) -> Option<usize> {
    if current >= len {
        return None;
    }
    let target = current as i64 + delta as i64;
    if target >= 0 && target < len as i64 {
        Some(target as usize)
    } else {
        None
    }
}

/// Direct track selection supports 0..len only; a missing 10th track or 11th
/// key is a no-op rather than a clamp to the last track.
pub const fn track_index(index: usize, len: usize) -> Option<usize> {
    if index < len {
        Some(index)
    } else {
        None
    }
}

pub const fn next_tone(tone: &str) -> &'static str {
    if matches!(tone.as_bytes(), b"original") {
        "tuned"
    } else {
        "original"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn key_event(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn every_published_chord_has_exactly_one_documented_action() {
        assert_eq!(BINDINGS.len(), 42);
        let mut seen = HashSet::new();
        for binding in BINDINGS {
            assert!(
                seen.insert(binding.chord),
                "duplicate chord {:?}",
                binding.chord
            );
            assert_eq!(binding_for(binding.chord), Some(binding.shortcut));
            assert_eq!(
                route(InputMode::Listening, binding.chord),
                Some(UiCommand::Shortcut(binding.shortcut))
            );
        }
        assert_eq!(
            binding_for(Chord {
                key: Key::O,
                modifier: CTRL
            }),
            Some(Shortcut::ChooseFolder)
        );
        assert_eq!(
            binding_for(Chord {
                key: Key::O,
                modifier: NONE
            }),
            Some(Shortcut::OpenLibrary)
        );
        assert_eq!(
            binding_for(Chord {
                key: Key::PageUp,
                modifier: SHIFT
            }),
            Some(Shortcut::StepSentence(-1))
        );
        assert_eq!(
            binding_for(Chord {
                key: Key::PageUp,
                modifier: NONE
            }),
            Some(Shortcut::StepTrack(-1))
        );
        assert_eq!(
            binding_for(Chord {
                key: Key::Num0,
                modifier: NONE
            }),
            Some(Shortcut::SelectTrack(9))
        );
        assert_eq!(
            binding_for(Chord {
                key: Key::Num5,
                modifier: NONE
            }),
            Some(Shortcut::SelectTrack(4))
        );
        assert_eq!(
            binding_for(Chord {
                key: Key::Comma,
                modifier: SHIFT
            }),
            Some(Shortcut::NudgeOffset(-20))
        );
        assert_eq!(
            binding_for(Chord {
                key: Key::Period,
                modifier: SHIFT
            }),
            Some(Shortcut::NudgeOffset(20))
        );
    }

    #[test]
    fn every_bound_shortcut_is_described_by_the_help_sheet_once_per_row_topic() {
        use crate::shortcuts_help::HELP_SECTIONS;
        let mut covered: HashSet<HelpTopic> = HashSet::new();
        for section in HELP_SECTIONS {
            for entry in section.entries {
                for topic in entry.topics {
                    if *topic != HelpTopic::NudgeOffset {
                        assert!(covered.insert(*topic), "duplicate help topic {topic:?}");
                    }
                }
            }
        }
        for binding in BINDINGS {
            let topic = binding.shortcut.help_topic();
            assert!(
                covered.contains(&topic) || topic == HelpTopic::NudgeOffset,
                "no help row explains {topic:?} via {:?}",
                binding.chord
            );
        }
        // A row exists for both directions of the old comma/period help, not
        // just one of the two values the enum carries.
        let nudge_rows = HELP_SECTIONS
            .iter()
            .flat_map(|section| section.entries)
            .filter(|entry| entry.topics.contains(&HelpTopic::NudgeOffset))
            .count();
        assert_eq!(nudge_rows, 2);
    }

    #[test]
    fn modifiers_are_exact_and_ctrl_alt_b_is_not_an_app_binding() {
        let modifiers = |alt, ctrl, shift, mac_cmd, command| Modifiers {
            alt,
            ctrl,
            shift,
            mac_cmd,
            command,
        };
        for binding in BINDINGS {
            let (ctrl, shift) = match binding.chord.modifier {
                NONE => (false, false),
                SHIFT => (false, true),
                CTRL => (true, false),
            };
            let exact = modifiers(false, ctrl, shift, false, ctrl);
            assert_eq!(
                chord_from_event(binding.chord.key, None, exact),
                Some(binding.chord)
            );
            // Alt, Command and Ctrl are never aliases for the plain chord.
            assert_eq!(
                chord_from_event(
                    binding.chord.key,
                    None,
                    modifiers(true, ctrl, shift, false, ctrl)
                ),
                None
            );
            assert_eq!(
                chord_from_event(
                    binding.chord.key,
                    None,
                    modifiers(false, ctrl, shift, true, ctrl)
                ),
                None
            );
            // Ctrl+Shift is never a fallback to either plain chord.
            if matches!(binding.chord.modifier, SHIFT | CTRL) {
                assert_eq!(
                    chord_from_event(
                        binding.chord.key,
                        None,
                        modifiers(false, true, true, false, true)
                    ),
                    None
                );
            }
            // Adding another modifier must not turn a plain chord into itself.
            // (Ctrl+O is its own documented folder action, not a plain O.)
            for extra in [
                modifiers(false, false, true, false, false),
                modifiers(false, true, false, false, true),
            ] {
                if binding.chord.modifier == NONE {
                    let changed = chord_from_event(binding.chord.key, None, extra);
                    assert_ne!(
                        changed.and_then(binding_for),
                        Some(binding.shortcut),
                        "{:?} with extra modifiers was treated as its plain chord",
                        binding.chord.key
                    );
                }
            }
            // A Command flag on its own is not Ctrl either.
            assert_eq!(
                chord_from_event(
                    binding.chord.key,
                    None,
                    modifiers(false, false, shift, false, true)
                ),
                None
            );
        }
        assert_eq!(
            route(
                InputMode::Listening,
                Chord {
                    key: Key::B,
                    modifier: CTRL
                }
            ),
            None
        );
        assert_eq!(
            chord_from_event(Key::O, None, modifiers(true, true, false, false, true)),
            None
        );
        assert_eq!(
            chord_from_event(Key::O, None, modifiers(false, true, true, false, true)),
            None
        );
    }

    #[test]
    fn shifted_letters_digits_space_and_enter_keep_the_legacy_plain_action() {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        for (key, plain) in [
            (Key::M, Shortcut::ToggleMute),
            (Key::E, Shortcut::CycleTone),
            (Key::S, Shortcut::ToggleSentenceLoop),
            (Key::T, Shortcut::TogglePinned),
            (Key::B, Shortcut::ToggleFloating),
            (Key::V, Shortcut::ChooseSubtitle),
            (Key::R, Shortcut::ReplayFromStart),
            (Key::L, Shortcut::OpenTracksDetail),
            (Key::C, Shortcut::OpenArtworkDetail),
            (Key::O, Shortcut::OpenLibrary),
            (Key::H, Shortcut::OpenHelp),
            (Key::Space, Shortcut::TogglePlay),
            (Key::Enter, Shortcut::RetryPlayback),
            (Key::Num1, Shortcut::SelectTrack(0)),
            (Key::Num0, Shortcut::SelectTrack(9)),
        ] {
            assert_eq!(
                binding_for(Chord {
                    key,
                    modifier: NONE
                }),
                Some(plain)
            );
            let shifted = chord_from_event(key, None, shift).expect("Shift is a valid modifier");
            assert_eq!(binding_for(shifted), None, "the binding table stays exact");
            assert_eq!(
                route(InputMode::Listening, shifted),
                Some(UiCommand::Shortcut(plain)),
                "Shift+{key:?} must still reach the legacy listening action"
            );
            assert_eq!(
                route(InputMode::Help, shifted),
                None,
                "the fallback must never leak into help navigation"
            );
        }
    }

    #[test]
    fn physical_space_comma_period_and_digits_follow_the_legacy_event_code_rule() {
        for (logical, physical, expected) in [
            (Key::M, Key::Space, Shortcut::TogglePlay),
            (Key::Space, Key::Comma, Shortcut::NudgeOffset(-100)),
            (Key::Period, Key::Period, Shortcut::NudgeOffset(100)),
            (Key::Num0, Key::Num7, Shortcut::SelectTrack(6)),
            (Key::Num7, Key::Num0, Shortcut::SelectTrack(9)),
        ] {
            let chord = chord_from_event(logical, Some(physical), Modifiers::NONE).unwrap();
            assert_eq!(binding_for(chord), Some(expected));
        }
        for (key, expected) in [
            (Key::Space, Shortcut::TogglePlay),
            (Key::Comma, Shortcut::NudgeOffset(-100)),
            (Key::Num0, Shortcut::SelectTrack(9)),
        ] {
            let chord = chord_from_event(key, None, Modifiers::NONE).unwrap();
            assert_eq!(binding_for(chord), Some(expected));
        }
        // Letters and Backspace keep using the logical key.
        assert_eq!(
            chord_from_event(Key::M, Some(Key::N), Modifiers::NONE)
                .unwrap()
                .key,
            Key::M
        );
        assert_eq!(
            chord_from_event(Key::Backspace, Some(Key::Delete), Modifiers::NONE)
                .unwrap()
                .key,
            Key::Backspace
        );
        // A physical key outside the code families does not become a comma
        // just because a layout produced that character.
        assert_eq!(
            chord_from_event(Key::Comma, Some(Key::M), Modifiers::NONE),
            None
        );
    }

    #[test]
    fn input_consumption_collects_exact_actions_and_leaves_unowned_events() {
        let events = vec![
            key_event(Key::Space, Modifiers::NONE),
            key_event(Key::PageUp, Modifiers::SHIFT),
            key_event(
                Key::Enter,
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
            ),
            key_event(
                Key::O,
                Modifiers {
                    ctrl: true,
                    command: true,
                    ..Modifiers::NONE
                },
            ),
            key_event(Key::X, Modifiers::NONE),
            key_event(
                Key::B,
                Modifiers {
                    ctrl: true,
                    alt: true,
                    command: true,
                    ..Modifiers::NONE
                },
            ),
        ];
        let ctx = Context::default();
        let mut input = eframe::egui::RawInput::default();
        input.screen_rect = Some(eframe::egui::Rect::from_min_size(
            eframe::egui::Pos2::ZERO,
            eframe::egui::Vec2::new(640.0, 480.0),
        ));
        input.events = events;
        let mut commands = Vec::new();
        let mut keys_left = Vec::new();
        let output = ctx.run_ui(input, |ui| {
            commands = ui
                .ctx()
                .input_mut(|state| take_commands(state, InputMode::Listening));
            keys_left = ui.ctx().input(|state| {
                state
                    .events
                    .iter()
                    .filter_map(|event| {
                        if let Event::Key { key, .. } = event {
                            Some(*key)
                        } else {
                            None
                        }
                    })
                    .collect()
            });
        });
        output.drop_without_applying_deltas();
        assert_eq!(
            commands,
            vec![
                UiCommand::Shortcut(Shortcut::TogglePlay),
                UiCommand::Shortcut(Shortcut::StepSentence(-1)),
                UiCommand::Shortcut(Shortcut::RetryPlayback),
                UiCommand::Shortcut(Shortcut::ChooseFolder),
            ]
        );
        assert_eq!(keys_left, vec![Key::X, Key::B]);
    }

    #[test]
    fn help_mode_only_routes_its_own_commands_and_never_a_listening_action() {
        for binding in BINDINGS {
            let command = route(InputMode::Help, binding.chord);
            assert!(
                !matches!(command, Some(UiCommand::Shortcut(_))),
                "{:?} leaked a listening action into the help sheet",
                binding.chord
            );
        }
        assert_eq!(
            route(
                InputMode::Help,
                Chord {
                    key: Key::Escape,
                    modifier: NONE
                }
            ),
            Some(UiCommand::Help(HelpCommand::Close))
        );
        assert_eq!(
            route(
                InputMode::Help,
                Chord {
                    key: Key::Tab,
                    modifier: NONE
                }
            ),
            Some(UiCommand::Help(HelpCommand::FocusNext))
        );
        assert_eq!(
            route(
                InputMode::Help,
                Chord {
                    key: Key::Tab,
                    modifier: SHIFT
                }
            ),
            Some(UiCommand::Help(HelpCommand::FocusPrevious))
        );
        assert_eq!(
            route(
                InputMode::Help,
                Chord {
                    key: Key::ArrowLeft,
                    modifier: NONE
                }
            ),
            Some(UiCommand::Help(HelpCommand::SectionPrevious))
        );
        assert_eq!(
            route(
                InputMode::Help,
                Chord {
                    key: Key::ArrowRight,
                    modifier: NONE
                }
            ),
            Some(UiCommand::Help(HelpCommand::SectionNext))
        );
        assert_eq!(
            route(
                InputMode::Help,
                Chord {
                    key: Key::Space,
                    modifier: NONE
                }
            ),
            Some(UiCommand::Help(HelpCommand::Activate))
        );
        for key in [Key::M, Key::PageUp, Key::Num3, Key::F5, Key::O, Key::Comma] {
            for modifier in [NONE, SHIFT, CTRL] {
                assert_eq!(
                    route(InputMode::Help, Chord { key, modifier }),
                    None,
                    "{key:?} {modifier:?}"
                );
            }
        }
        // Plain listening mode does not close or tab a non-existent modal.
        assert_eq!(
            route(
                InputMode::Listening,
                Chord {
                    key: Key::Escape,
                    modifier: NONE
                }
            ),
            None
        );
        assert_eq!(
            route(
                InputMode::Listening,
                Chord {
                    key: Key::Tab,
                    modifier: NONE
                }
            ),
            None
        );
    }

    #[test]
    fn help_key_repeats_are_consumed_but_do_not_move_focus_repeatedly() {
        let ctx = Context::default();
        let raw_input = || {
            let mut input = eframe::egui::RawInput::default();
            input.screen_rect = Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::Vec2::new(640.0, 480.0),
            ));
            input.events = vec![key_event(Key::Tab, Modifiers::NONE)];
            input
        };
        // egui derives `repeat` from the held key set: the first frame is the
        // initial Tab press, the second is the auto-repeat the handler sees.
        let first = ctx.run_ui(raw_input(), |_ui| {});
        first.drop_without_applying_deltas();
        let mut commands = Vec::new();
        let mut keys_left = 0;
        let output = ctx.run_ui(raw_input(), |ui| {
            commands = ui
                .ctx()
                .input_mut(|state| take_commands(state, InputMode::Help));
            keys_left = ui.ctx().input(|state| {
                state
                    .events
                    .iter()
                    .filter(|event| matches!(event, Event::Key { .. }))
                    .count()
            });
        });
        output.drop_without_applying_deltas();
        assert!(commands.is_empty());
        assert_eq!(keys_left, 0);
    }

    #[test]
    fn seek_and_end_boundaries_match_the_old_playback_arithmetic() {
        assert_eq!(seek_target(10_000, 60_000, -5000), 5000);
        assert_eq!(seek_target(2_000, 60_000, -5000), 0);
        assert_eq!(seek_target(58_000, 60_000, 5000), 59_940);
        assert_eq!(seek_target(500, 60, 5000), 0);
        assert_eq!(seek_target(0, 0, -1), 0);
        assert_eq!(seek_target(0, 0, 1), 0);
        assert_eq!(seek_target(59_930, 60_000, 1), 59_931);
        assert_eq!(seek_target(59_940, 60_000, 1), 59_940);
        assert_eq!(end_target(60_000), Some(58_800));
        assert_eq!(end_target(1301), Some(101));
        assert_eq!(end_target(1300), None);
        assert_eq!(end_target(0), None);
    }

    #[test]
    fn volume_rounding_and_clamping_match_whole_percent_steps() {
        assert_eq!(volume_target(0.5, 5), 0.55);
        assert_eq!(volume_target(0.543, 5), 0.59);
        assert_eq!(volume_target(0.546, -5), 0.5);
        assert_eq!(volume_target(1.0, 5), 1.0);
        assert_eq!(volume_target(0.0, -5), 0.0);
        assert_eq!(volume_target(0.02, -5), 0.0);
        assert_eq!(volume_target(0.98, 5), 1.0);
    }

    #[test]
    fn tone_cycles_only_the_two_legacy_tone_values() {
        assert_eq!(next_tone("original"), "tuned");
        assert_eq!(next_tone("tuned"), "original");
        // Native runtime accepts "asmr" as another name for tuned, but the
        // legacy cycle's only next value from anything except original is original.
        assert_eq!(next_tone("asmr"), "original");
        assert_eq!(next_tone(""), "original");
    }

    #[test]
    fn work_steps_and_direct_track_selection_never_wrap_or_clamp() {
        assert_eq!(step_index(0, 3, -1), None);
        assert_eq!(step_index(0, 3, 1), Some(1));
        assert_eq!(step_index(2, 3, 1), None);
        assert_eq!(step_index(2, 3, -1), Some(1));
        assert_eq!(step_index(0, 3, -9), None);
        assert_eq!(step_index(0, 0, 1), None);
        assert_eq!(step_index(4, 3, 0), None);
        assert_eq!(track_index(0, 10), Some(0));
        assert_eq!(track_index(9, 10), Some(9));
        assert_eq!(track_index(10, 10), None);
        assert_eq!(track_index(0, 0), None);
    }

    #[test]
    fn focused_widget_gate_stays_closed_until_focus_is_surrendered() {
        use eframe::egui::{Id, Pos2, RawInput, Rect, Vec2};
        let ctx = Context::default();
        let screen = || {
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0)));
            input
        };
        let mut text = "草稿".to_owned();
        let mut edit_id = None;
        let output = ctx.run_ui(screen(), |ui| {
            let response = ui.text_edit_singleline(&mut text);
            edit_id = Some(response.id);
        });
        output.drop_without_applying_deltas();
        let id: Id = edit_id.expect("text field should have a stable id");
        ctx.memory_mut(|memory| memory.request_focus(id));
        assert!(ctx.egui_wants_keyboard_input());
        assert!(!key_input_available(&ctx, false));
        assert!(
            !key_input_available(&ctx, true),
            "a modal also closes the gate"
        );

        // While focused, a listening key remains an event for that widget;
        // the app does not call take_commands at all. Calling the gate is the
        // exact decision global_keys makes before consuming anything.
        let mut commands = Vec::new();
        let mut events = screen();
        events.events = vec![key_event(Key::M, Modifiers::NONE)];
        let output = ctx.run_ui(events, |ui| {
            let _ = ui.text_edit_singleline(&mut text);
            if key_input_available(ui.ctx(), false) {
                commands = ui
                    .ctx()
                    .input_mut(|state| take_commands(state, InputMode::Listening));
            }
            assert!(ui.ctx().memory(|memory| memory.has_focus(id)));
        });
        output.drop_without_applying_deltas();
        assert!(commands.is_empty());

        ctx.memory_mut(|memory| memory.surrender_focus(id));
        assert!(!ctx.egui_wants_keyboard_input());
        assert!(key_input_available(&ctx, false));
        assert!(!key_input_available(&ctx, true), "a modal still wins");
    }

    #[test]
    fn focused_control_space_is_reserved_for_playback_before_the_widget_is_built() {
        use eframe::egui::{Id, Pos2, RawInput, Rect, Sense, Vec2};
        let ctx = Context::default();
        let input = |events: Vec<Event>| {
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0)));
            input.events = events;
            input
        };
        let rect = Rect::from_min_size(Pos2::new(20.0, 20.0), Vec2::new(120.0, 32.0));
        let mut id: Option<Id> = None;
        let first = ctx.run_ui(input(Vec::new()), |ui| {
            let button = ui.make_persistent_id("focused-button");
            id = Some(button);
            let _ = ui.interact(rect, button, Sense::click());
        });
        first.drop_without_applying_deltas();
        let id = id.expect("the button id is stable");
        ctx.memory_mut(|memory| memory.request_focus(id));
        assert!(ctx.egui_wants_keyboard_input());
        assert!(control_has_focus(&ctx));
        assert!(
            !key_input_available(&ctx, false),
            "ordinary shortcuts stay off while a control holds focus"
        );

        let mut reserved = false;
        let mut clicked = false;
        let mut left = Vec::new();
        let second = ctx.run_ui(
            input(vec![
                key_event(Key::Space, Modifiers::NONE),
                key_event(Key::M, Modifiers::NONE),
            ]),
            |ui| {
                // Claim before creating the widget, exactly like MuranApp::ui.
                reserved = control_has_focus(ui.ctx())
                    && ui.ctx().input_mut(|state| take_space_play(state));
                let response = ui.interact(rect, id, Sense::click());
                clicked = response.clicked();
                left = ui.ctx().input(|state| state.events.clone());
                assert!(ui.ctx().memory(|memory| memory.has_focus(id)));
            },
        );
        second.drop_without_applying_deltas();
        assert!(
            reserved,
            "Space on a focused button is reserved for play/pause"
        );
        assert!(
            !clicked,
            "the reserved Space must not also click the focused button"
        );
        assert_eq!(left.len(), 1, "only the unrelated M event remains");
        assert!(matches!(&left[0], Event::Key { key: Key::M, .. }));

        // Text fields still own Space: the app's gate refuses to reserve it,
        // so typing a space into a search box stays typing.
        let mut text = "草稿".to_owned();
        let mut text_id = None;
        let third = ctx.run_ui(input(Vec::new()), |ui| {
            let response = ui.text_edit_singleline(&mut text);
            text_id = Some(response.id);
        });
        third.drop_without_applying_deltas();
        let text_id = text_id.expect("the text field has a stable id");
        ctx.memory_mut(|memory| memory.request_focus(text_id));
        assert!(ctx.egui_wants_keyboard_input());
        assert!(
            !control_has_focus(&ctx),
            "a text field owns Space for typing"
        );
    }

    #[test]
    fn target_independence_is_limited_to_window_and_file_actions() {
        for shortcut in [
            Shortcut::OpenHelp,
            Shortcut::ChooseFolder,
            Shortcut::TogglePinned,
            Shortcut::ToggleFloating,
        ] {
            assert!(!shortcut.needs_listening_target());
        }
        for shortcut in [
            Shortcut::TogglePlay,
            Shortcut::SeekBy(5000),
            Shortcut::VolumeBy(5),
            Shortcut::StepTrack(-1),
            Shortcut::SelectTrack(9),
            Shortcut::Rescan,
            Shortcut::OpenLibrary,
            Shortcut::RetryPlayback,
        ] {
            assert!(shortcut.needs_listening_target());
        }
    }
}
