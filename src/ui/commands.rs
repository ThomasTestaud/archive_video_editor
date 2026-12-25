//! What the user can ask for from the keyboard or the buttons, and which keys
//! ask for what.

use std::time::Duration;

use eframe::egui::{Key, Modifiers};

use super::export_dialog::ExportCommand;
use super::folder_browser::BrowserCommand;
use super::folder_chooser::FoldersCommand;
use crate::editor::Action;

/// The jump sizes of the arrow keys, and the keys that choose them: the
/// left of the middle row of an AZERTY keyboard, from half a second to 4 s.
pub const JUMP_SIZES: [(Key, Duration); 4] = [
    (Key::Q, Duration::from_millis(500)),
    (Key::S, Duration::from_secs(1)),
    (Key::D, Duration::from_secs(2)),
    (Key::F, Duration::from_secs(4)),
];

/// The jump size until another one is chosen.
pub const DEFAULT_JUMP: Duration = Duration::from_secs(4);

/// Volume change of one key press.
pub const VOLUME_STEP: f32 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Edit(Action),
    /// Moves the playhead back or forward by the jump size.
    Jump {
        forward: bool,
    },
    /// Chooses how far the arrow keys jump.
    SetJump(Duration),
    ToggleFullscreen,
    /// Escape: closes the help, leaves fullscreen, or cancels an opening.
    Back,
    ToggleMute,
    VolumeUp,
    VolumeDown,
    /// Asks for a project folder to open (see [`Command::Browse`]).
    Open,
    /// Scans the project folder again.
    Reload,
    /// Stops opening a project, back to the one open before (if any).
    CancelOpening,
    /// The export window.
    Export(ExportCommand),
    /// The choice of sub-folders, when opening a folder.
    Folders(FoldersCommand),
    /// The folder browser (a folder to open, or to export into).
    Browse(BrowserCommand),
    ToggleHelp,
}

impl Command {
    /// Whether holding its key down repeats it (seeking does, toggles do not).
    pub fn repeats(&self) -> bool {
        matches!(
            self,
            Self::VolumeUp
                | Self::VolumeDown
                | Self::Jump { .. }
                | Self::Edit(
                    Action::StepForward
                        | Action::StepBackward
                        | Action::NextClip
                        | Action::PreviousClip
                )
        )
    }
}

/// The command of a key press, if any. `command` is Cmd on macOS, Ctrl
/// elsewhere; `mac_cmd` only exists on macOS.
pub fn for_key(key: Key, modifiers: Modifiers) -> Option<Command> {
    use Action::*;
    use Command::Edit;

    if let Some(&(_, size)) = JUMP_SIZES.iter().find(|(jump_key, _)| *jump_key == key)
        && !(modifiers.command || modifiers.ctrl || modifiers.alt)
    {
        return Some(Command::SetJump(size));
    }
    let command = match key {
        Key::Z if modifiers.command && modifiers.shift => Edit(Redo),
        Key::Z if modifiers.command => Edit(Undo),
        Key::Y if modifiers.command => Edit(Redo),
        Key::S if modifiers.command => Edit(Save),
        Key::O if modifiers.command => Command::Open,
        Key::R if modifiers.command => Command::Reload,
        // Other shortcuts belong to the system (Cmd+Q...).
        _ if modifiers.command || modifiers.ctrl || modifiers.alt => return None,
        Key::Space => Edit(TogglePlay),
        // Shift + arrow: a clip.
        Key::ArrowLeft if modifiers.shift => Edit(PreviousClip),
        Key::ArrowRight if modifiers.shift => Edit(NextClip),
        Key::ArrowLeft | Key::J => Command::Jump { forward: false },
        Key::ArrowRight | Key::L => Command::Jump { forward: true },
        Key::Comma => Edit(StepBackward),
        Key::Period => Edit(StepForward),
        Key::ArrowUp | Key::PageUp | Key::P => Edit(PreviousClip),
        Key::ArrowDown | Key::PageDown | Key::N => Edit(NextClip),
        Key::X => Edit(ToggleExclude),
        Key::C | Key::Delete | Key::Backspace => Edit(DeleteHere),
        Key::B => Edit(Duplicate),
        Key::E => Command::Export(ExportCommand::Open),
        Key::I => Edit(MarkStart),
        Key::O => Edit(MarkEnd),
        Key::R => Edit(ResetTrim),
        Key::Home => Edit(GoToStart),
        Key::F11 | Key::Enter => Command::ToggleFullscreen,
        Key::Escape => Command::Back,
        Key::M => Command::ToggleMute,
        Key::Plus | Key::Equals => Command::VolumeUp,
        Key::Minus => Command::VolumeDown,
        Key::H | Key::Questionmark | Key::Slash => Command::ToggleHelp,
        _ => return None,
    };
    Some(command)
}

/// The name of the key that `command` stands for in shortcuts: "cmd" or "ctrl".
pub fn command_key_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    }
}

/// The keys listed in the help screen: (keys, what they do).
pub fn help_lines() -> Vec<(String, &'static str)> {
    let cmd = command_key_name();
    let mut lines: Vec<(String, &'static str)> = [
        ("space", "play / pause"),
        (
            "left  right",
            "back / forward by the jump size (also j / l)",
        ),
        ("q s d f", "jump size: 0.5 / 1 / 2 / 4 s"),
        (",  .", "previous / next frame"),
        ("up  down", "previous / next clip (also p / n)"),
        ("x", "exclude the clip, or include it again"),
        ("b", "bis: read the video again, to keep another part"),
        ("e", "export the project as one video file"),
        ("i", "start here (after the last section: a new section)"),
        ("o", "end here (before the first section: a new section)"),
        (
            "c  delete",
            "remove the section here (in a cut: keep it again)",
        ),
        ("r", "remove the trim: keep the whole video"),
        ("home", "back to the start point"),
        ("enter", "fullscreen (esc to leave)"),
        ("m  -  +", "sound on / off, volume"),
        ("h  ?", "this help"),
    ]
    .into_iter()
    .map(|(keys, text)| (keys.to_string(), text))
    .collect();
    lines.extend([
        ("shift+left  right".to_string(), "previous / next clip"),
        (format!("{cmd}+z  {cmd}+shift+z"), "undo / redo"),
        (format!("{cmd}+o"), "open another folder"),
        (format!("{cmd}+r"), "scan the folder again (new videos)"),
    ]);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key) -> Option<Command> {
        for_key(key, Modifiers::NONE)
    }

    #[test]
    fn plain_keys_drive_playback_and_editing() {
        assert_eq!(press(Key::Space), Some(Command::Edit(Action::TogglePlay)));
        assert_eq!(press(Key::ArrowDown), Some(Command::Edit(Action::NextClip)));
        assert_eq!(
            press(Key::ArrowUp),
            Some(Command::Edit(Action::PreviousClip))
        );
        assert_eq!(press(Key::P), Some(Command::Edit(Action::PreviousClip)));
        assert_eq!(press(Key::N), Some(Command::Edit(Action::NextClip)));
        assert_eq!(press(Key::X), Some(Command::Edit(Action::ToggleExclude)));
        assert_eq!(press(Key::Delete), Some(Command::Edit(Action::DeleteHere)));
        assert_eq!(
            press(Key::Backspace),
            Some(Command::Edit(Action::DeleteHere))
        );
        assert_eq!(press(Key::C), Some(Command::Edit(Action::DeleteHere)));
        assert_eq!(press(Key::B), Some(Command::Edit(Action::Duplicate)));
        assert_eq!(press(Key::E), Some(Command::Export(ExportCommand::Open)));
        assert_eq!(press(Key::I), Some(Command::Edit(Action::MarkStart)));
        assert_eq!(press(Key::O), Some(Command::Edit(Action::MarkEnd)));
        assert_eq!(press(Key::R), Some(Command::Edit(Action::ResetTrim)));
        assert_eq!(press(Key::Enter), Some(Command::ToggleFullscreen));
        assert_eq!(press(Key::F11), Some(Command::ToggleFullscreen));
        assert_eq!(press(Key::Escape), Some(Command::Back));
        assert_eq!(press(Key::Questionmark), Some(Command::ToggleHelp));
        for gone in [Key::K, Key::U, Key::W, Key::V] {
            assert_eq!(press(gone), None, "{gone:?}");
        }
    }

    #[test]
    fn arrows_jump_by_the_jump_size() {
        let back = Some(Command::Jump { forward: false });
        let forward = Some(Command::Jump { forward: true });
        assert_eq!(press(Key::ArrowLeft), back);
        assert_eq!(press(Key::ArrowRight), forward);
        assert_eq!(press(Key::J), back);
        assert_eq!(press(Key::L), forward);
        assert_eq!(for_key(Key::J, Modifiers::SHIFT), back);
        assert_eq!(for_key(Key::L, Modifiers::SHIFT), forward);
    }

    #[test]
    fn q_s_d_f_choose_the_jump_size() {
        let size = |key| match press(key) {
            Some(Command::SetJump(size)) => size.as_secs_f64(),
            other => panic!("{key:?} gave {other:?}"),
        };
        let sizes: Vec<f64> = [Key::Q, Key::S, Key::D, Key::F]
            .into_iter()
            .map(size)
            .collect();
        assert_eq!(sizes, [0.5, 1.0, 2.0, 4.0]);
        assert_eq!(
            for_key(Key::S, Modifiers::SHIFT),
            Some(Command::SetJump(Duration::from_secs(1))),
            "shift does not matter"
        );
        assert_eq!(
            for_key(Key::S, Modifiers::COMMAND),
            Some(Command::Edit(Action::Save)),
            "cmd+s still saves"
        );
        assert_eq!(for_key(Key::Q, Modifiers::COMMAND), None, "cmd+q quits");
        assert!(JUMP_SIZES.iter().any(|&(_, size)| size == DEFAULT_JUMP));
    }

    #[test]
    fn command_shortcuts() {
        let cmd = Modifiers::COMMAND;
        assert_eq!(for_key(Key::Z, cmd), Some(Command::Edit(Action::Undo)));
        assert_eq!(
            for_key(Key::Z, cmd | Modifiers::SHIFT),
            Some(Command::Edit(Action::Redo))
        );
        assert_eq!(for_key(Key::O, cmd), Some(Command::Open));
        assert_eq!(for_key(Key::R, cmd), Some(Command::Reload));
        assert_eq!(for_key(Key::Q, cmd), None, "left to the system");
        assert_eq!(for_key(Key::X, cmd), None, "not the plain key's command");
    }

    #[test]
    fn modified_arrows_change_clip_or_nothing() {
        let shift = Modifiers::SHIFT;
        assert_eq!(
            for_key(Key::ArrowLeft, shift),
            Some(Command::Edit(Action::PreviousClip))
        );
        assert_eq!(
            for_key(Key::ArrowRight, shift),
            Some(Command::Edit(Action::NextClip))
        );
        assert_eq!(for_key(Key::ArrowRight, Modifiers::CTRL), None);
        let mac_cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
        assert_eq!(
            for_key(Key::ArrowRight, mac_cmd),
            None,
            "no more small jumps"
        );
        assert_eq!(for_key(Key::ArrowLeft, Modifiers::ALT), None);
        assert_eq!(
            for_key(Key::ArrowUp, shift),
            Some(Command::Edit(Action::PreviousClip)),
            "up and down change clip anyway"
        );
    }

    #[test]
    fn only_moves_repeat() {
        assert!(Command::Jump { forward: true }.repeats());
        assert!(Command::Edit(Action::StepForward).repeats());
        assert!(Command::VolumeDown.repeats());
        assert!(!Command::SetJump(DEFAULT_JUMP).repeats());
        assert!(!Command::Edit(Action::TogglePlay).repeats());
        assert!(!Command::Edit(Action::ToggleExclude).repeats());
        assert!(!Command::ToggleFullscreen.repeats());
    }

    #[test]
    fn help_names_every_command_key() {
        let help = help_lines();
        assert!(help.iter().any(|(keys, _)| keys.contains("+z")));
        assert!(help.iter().any(|(keys, _)| keys == "q s d f"));
        assert!(
            help.iter()
                .all(|(keys, text)| !keys.is_empty() && !text.is_empty())
        );
        assert!(
            !help.iter().any(|(keys, _)| keys.starts_with('k')),
            "no more masks"
        );
    }
}
