//! The export window, drawn over the editor: the choices, then the progress,
//! then the result.
//!
//! ```text
//! +-[ EXPORT ]---------------------------------------------------+
//! |                                                              |
//! | > folder    /Users/me/Movies                  [ CHOOSE... ]  |
//! |   name      summer 2003-day 1.mp4                            |
//! |   videos    day 1                             [ CHOOSE... ]  |
//! |                                                              |
//! |   format    [ < ]  MP4 - H.264 (plays everywhere)    [ > ]   |
//! |   ratio     [ < ]  4:3 (like the clips)              [ > ]   |
//! ...
//! |                    [ CANCEL ]   [ EXPORT ]                   |
//! +--------------------------------------------------------------+
//! ```
//!
//! The `videos` line is there when the project's videos are in several
//! sub-folders: it opens the list of them, to export only some. The name is
//! typed; until it is, it is the project's (and the sub-folder's, when only
//! one is exported).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::Key;

use super::commands::Command;
use super::grid::{CellRect, Grid, Style, ellipsize_end, ellipsize_start, wrap};
use super::layout::Button;
use super::screens::format_hms;
use crate::export::options::cycle;
use crate::export::plan::file_stem;
use crate::export::{ExportFolder, ExportOptions, ExportProgress, Format, Quality, Ratio, Size};

/// Size of the window, in cells (smaller on small screens).
const WIDTH: usize = 70;
const HEIGHT: usize = 17;

/// Lines of the list of sub-folders shown at once.
const FOLDER_LINES: usize = 8;
/// The list's first line, from the window's top edge.
const FOLDER_ROW: usize = 4;

/// Longest name that can be typed.
const MAX_NAME: usize = 150;

/// How the videos directly in the project folder are called in the list.
const OWN_VIDEOS: &str = "(videos not in a sub-folder)";

/// Where the labels and the values start, from the window's left edge.
const LABEL_COL: usize = 4;
const VALUE_COL: usize = 14;
/// Room for the longest value between the `[ < ]` and `[ > ]` buttons.
const VALUE_WIDTH: usize = 35;

/// A line of choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Folder,
    Name,
    Videos,
    Format,
    Ratio,
    Size,
    Quality,
}

impl Field {
    const ALL: [Self; 7] = [
        Self::Folder,
        Self::Name,
        Self::Videos,
        Self::Format,
        Self::Ratio,
        Self::Size,
        Self::Quality,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Name => "name",
            Self::Videos => "videos",
            Self::Format => "format",
            Self::Ratio => "ratio",
            Self::Size => "size",
            Self::Quality => "quality",
        }
    }

    /// Its row, from the window's top edge.
    fn row(self) -> usize {
        match self {
            Self::Folder => 2,
            Self::Name => 3,
            Self::Videos => 4,
            Self::Format => 6,
            Self::Ratio => 7,
            Self::Size => 8,
            Self::Quality => 9,
        }
    }
}

/// What the export window's keys and buttons ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportCommand {
    Open,
    Close,
    ChooseFolder,
    Select(Field),
    Change {
        field: Field,
        forward: bool,
    },
    /// Removes the last letter of the name.
    Erase,
    /// Empties the name (back to the default one).
    ClearName,
    /// Opens the list of sub-folders.
    PickFolders,
    /// Moves the cursor in the list of sub-folders.
    MoveFolderCursor {
        forward: bool,
    },
    /// Exports the sub-folder of this line of the list, or leaves it out.
    ToggleFolder(usize),
    /// Exports every sub-folder, or none when all are.
    AllFolders,
    /// Back from the list of sub-folders.
    DonePicking,
    Start,
    Cancel,
    /// Shows the exported file in the file manager.
    Reveal,
    /// Once exported: moves the keyboard's choice to the other button.
    SwitchButton,
}

impl ExportCommand {
    /// Whether holding its key down repeats it.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Self::Change { .. } | Self::Erase | Self::MoveFolderCursor { .. }
        )
    }
}

/// A sub-folder of the project, and whether it is exported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderChoice {
    pub folder: ExportFolder,
    pub chosen: bool,
}

/// Where the export is.
#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Choosing,
    Running {
        output: PathBuf,
        progress: ExportProgress,
        started: Instant,
    },
    Done(PathBuf),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportDialog {
    pub options: ExportOptions,
    pub selected: Field,
    pub stage: Stage,
    /// The choices suggested by the clips (the defaults).
    pub suggested: ExportOptions,
    /// "38 clips :: 1:02:03 :: 25 fps", or `None` when no clip plays.
    pub summary: Option<String>,
    /// Exporting there would add the result to the project.
    pub project_root: PathBuf,
    /// The project's name, which the default file name starts with.
    pub project_name: String,
    /// The name typed; `None` until then (the default name is used).
    pub name: Option<String>,
    /// The project's sub-folders; empty when its videos are all in one place.
    pub folders: Vec<FolderChoice>,
    /// While the list of sub-folders is shown: the line of the cursor.
    pub picking: Option<usize>,
    /// The first line of the list shown.
    scroll: usize,
    /// Once exported: enter shows the file (instead of closing the window).
    pub reveal_focused: bool,
}

impl ExportDialog {
    /// The window for `project_name`, whose videos are in `folders` (see
    /// [`crate::export::export_folders`]), all exported at first.
    pub fn new(
        options: ExportOptions,
        summary: Option<String>,
        project_root: PathBuf,
        project_name: String,
        folders: Vec<ExportFolder>,
    ) -> Self {
        let mut dialog = Self {
            suggested: options.clone(),
            options,
            selected: Field::Format,
            stage: Stage::Choosing,
            summary,
            project_root,
            project_name,
            name: None,
            folders: folders
                .into_iter()
                .map(|folder| FolderChoice {
                    folder,
                    chosen: true,
                })
                .collect(),
            picking: None,
            scroll: 0,
            reveal_focused: false,
        };
        dialog.sync_folders();
        dialog
    }

    /// The name of the file, without its extension: the one typed, or else
    /// the project's name, followed by the sub-folder's when only one is
    /// exported (`holidays-day 1`).
    pub fn file_name(&self) -> String {
        match self.name.as_deref().map(str::trim) {
            Some(typed) if !typed.is_empty() => typed.to_string(),
            _ => self.default_name(),
        }
    }

    fn default_name(&self) -> String {
        let mut chosen = self.folders.iter().filter(|choice| choice.chosen);
        match (chosen.next(), chosen.next()) {
            (Some(only), None) if !only.folder.name.is_empty() => {
                format!("{}-{}", self.project_name, only.folder.name)
            }
            _ => self.project_name.clone(),
        }
    }

    /// Whether typed text goes into the name.
    pub fn takes_text(&self) -> bool {
        self.stage == Stage::Choosing && self.picking.is_none() && self.selected == Field::Name
    }

    /// Adds typed text to the name.
    pub fn type_text(&mut self, text: &str) {
        if !self.takes_text() {
            return;
        }
        let default = self.default_name();
        let name = self.name.get_or_insert(default);
        for c in text.chars().filter(|c| !c.is_control()) {
            if name.chars().count() < MAX_NAME {
                name.push(c);
            }
        }
    }

    /// The lines of choices, in order (`videos` only when there are
    /// sub-folders).
    fn fields(&self) -> Vec<Field> {
        Field::ALL
            .into_iter()
            .filter(|&field| field != Field::Videos || !self.folders.is_empty())
            .collect()
    }

    fn step(&self, forward: bool) -> Field {
        let fields = self.fields();
        let count = fields.len();
        let index = fields
            .iter()
            .position(|&field| field == self.selected)
            .unwrap_or(0);
        let next = if forward {
            (index + 1) % count
        } else {
            (index + count - 1) % count
        };
        fields[next]
    }

    /// Makes the options say which sub-folders are exported.
    fn sync_folders(&mut self) {
        self.options.folders = (!self.folders.iter().all(|choice| choice.chosen)).then(|| {
            self.folders
                .iter()
                .filter(|choice| choice.chosen)
                .map(|choice| choice.folder.name.clone())
                .collect::<BTreeSet<String>>()
        });
    }

    /// Moves the cursor of the list of sub-folders (the mouse wheel too).
    pub fn move_folder_cursor(&mut self, forward: bool) {
        let Some(cursor) = self.picking else { return };
        let last = self.folders.len().saturating_sub(1);
        let cursor = if forward {
            (cursor + 1).min(last)
        } else {
            cursor.saturating_sub(1)
        };
        self.show_folder(cursor);
    }

    /// Puts the cursor on line `index`, scrolling the list to show it.
    fn show_folder(&mut self, index: usize) {
        self.picking = Some(index);
        if index < self.scroll {
            self.scroll = index;
        } else if index >= self.scroll + FOLDER_LINES {
            self.scroll = index + 1 - FOLDER_LINES;
        }
    }

    /// The `videos` line: which sub-folders are exported.
    fn folders_label(&self) -> String {
        let chosen: Vec<&str> = self
            .folders
            .iter()
            .filter(|choice| choice.chosen)
            .map(|choice| folder_label(&choice.folder.name))
            .collect();
        if chosen.len() == self.folders.len() {
            format!("all ({} folders)", self.folders.len())
        } else if chosen.is_empty() {
            "none".to_string()
        } else {
            chosen.join(", ")
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.stage, Stage::Running { .. })
    }

    /// What a key asks for, while the window is open.
    pub fn command_for_key(&self, key: Key) -> Option<ExportCommand> {
        use ExportCommand::*;
        let field = self.selected;
        if let (Stage::Choosing, Some(cursor)) = (&self.stage, self.picking) {
            return match key {
                Key::ArrowUp => Some(MoveFolderCursor { forward: false }),
                Key::ArrowDown | Key::Tab => Some(MoveFolderCursor { forward: true }),
                Key::Space => Some(ToggleFolder(cursor)),
                Key::A => Some(AllFolders),
                Key::Enter | Key::Escape => Some(DonePicking),
                _ => None,
            };
        }
        match (&self.stage, key) {
            (Stage::Choosing, Key::ArrowUp) => Some(Select(self.step(false))),
            (Stage::Choosing, Key::ArrowDown | Key::Tab) => Some(Select(self.step(true))),
            // Enter on a line with a [ CHOOSE... ] button presses it.
            (Stage::Choosing, Key::ArrowLeft | Key::ArrowRight | Key::Enter)
                if field == Field::Folder =>
            {
                Some(ChooseFolder)
            }
            (Stage::Choosing, Key::Backspace) if field == Field::Name => Some(Erase),
            (Stage::Choosing, Key::Delete) if field == Field::Name => Some(ClearName),
            (Stage::Choosing, Key::ArrowLeft | Key::ArrowRight) if field == Field::Name => None,
            (Stage::Choosing, Key::ArrowLeft | Key::ArrowRight | Key::Space | Key::Enter)
                if field == Field::Videos =>
            {
                Some(PickFolders)
            }
            (Stage::Choosing, Key::ArrowLeft) => Some(Change {
                field,
                forward: false,
            }),
            (Stage::Choosing, Key::ArrowRight) => Some(Change {
                field,
                forward: true,
            }),
            (Stage::Choosing, Key::Enter) => Some(Start),
            (Stage::Running { .. }, Key::Escape) => Some(Cancel),
            (Stage::Running { .. }, _) => None,
            (_, Key::Escape) => Some(Close),
            (
                Stage::Done(_),
                Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown | Key::Tab,
            ) => Some(SwitchButton),
            (Stage::Done(_), Key::Enter | Key::Space) if self.reveal_focused => Some(Reveal),
            (Stage::Done(_) | Stage::Failed(_), Key::Enter | Key::Space) => Some(Close),
            _ => None,
        }
    }

    /// Applies a change of the choices (the other commands need the app).
    pub fn choose(&mut self, command: ExportCommand) {
        let options = &mut self.options;
        match command {
            ExportCommand::Select(field) => self.selected = field,
            ExportCommand::Change { field, forward } => {
                self.selected = field;
                match field {
                    Field::Folder | Field::Name | Field::Videos => {}
                    Field::Format => options.format = cycle(Format::ALL, options.format, forward),
                    Field::Ratio => options.ratio = cycle(Ratio::ALL, options.ratio, forward),
                    Field::Size => options.size = cycle(Size::ALL, options.size, forward),
                    Field::Quality => {
                        options.quality = cycle(Quality::ALL, options.quality, forward);
                    }
                }
            }
            ExportCommand::Erase => {
                let default = self.default_name();
                self.name.get_or_insert(default).pop();
            }
            ExportCommand::ClearName => self.name = Some(String::new()),
            ExportCommand::PickFolders if !self.folders.is_empty() => {
                self.selected = Field::Videos;
                self.scroll = 0;
                self.show_folder(0);
            }
            ExportCommand::MoveFolderCursor { forward } => self.move_folder_cursor(forward),
            ExportCommand::ToggleFolder(index) => {
                if let Some(choice) = self.folders.get_mut(index) {
                    choice.chosen = !choice.chosen;
                    if self.picking.is_some() {
                        self.show_folder(index);
                    }
                    self.sync_folders();
                }
            }
            ExportCommand::AllFolders => {
                let all = self.folders.iter().all(|choice| choice.chosen);
                for choice in &mut self.folders {
                    choice.chosen = !all;
                }
                self.sync_folders();
            }
            ExportCommand::DonePicking => {
                self.picking = None;
                // Next comes the format; enter there exports.
                self.selected = self.step(true);
            }
            ExportCommand::SwitchButton => self.reveal_focused = !self.reveal_focused,
            _ => {}
        }
    }

    /// Draws the window in the middle of the grid; returns its buttons.
    /// `output` is the file the export would write.
    pub fn draw(&self, grid: &mut Grid, output: &Path, now: Instant) -> Vec<Button> {
        let width = WIDTH.min(grid.cols().saturating_sub(2));
        let height = HEIGHT.min(grid.rows().saturating_sub(2));
        let area = CellRect::new(
            (grid.cols() - width) / 2,
            (grid.rows() - height) / 2,
            width,
            height,
        );
        grid.fill(area, ' ', Style::TEXT);
        grid.border(area, Style::DIM);
        let title = grid.text(area.col + 2, area.row, "[ ", Style::DIM);
        let title = grid.text(title, area.row, "EXPORT", Style::ACCENT);
        grid.text(title, area.row, " ]", Style::DIM);
        let window = Window { grid, area };
        match &self.stage {
            Stage::Choosing if self.picking.is_some() => self.draw_folders(window),
            Stage::Choosing => self.draw_choices(window, output),
            Stage::Running {
                output,
                progress,
                started,
            } => draw_progress(window, output, progress, now.duration_since(*started)),
            Stage::Done(output) => draw_done(window, output, self.reveal_focused),
            Stage::Failed(message) => draw_failure(window, message),
        }
    }

    fn draw_choices(&self, mut window: Window<'_>, output: &Path) -> Vec<Button> {
        let options = &self.options;
        let mut buttons = Vec::new();
        for field in self.fields() {
            let selected = field == self.selected;
            let row = field.row();
            if selected {
                window.text(LABEL_COL - 2, row, ">", Style::ACCENT);
            }
            window.text(LABEL_COL, row, field.label(), Style::DIM);
            let style = if selected { Style::ACCENT } else { Style::TEXT };
            if field == Field::Folder {
                let choose =
                    window.button_ending_at_right(row, "CHOOSE...", ExportCommand::ChooseFolder);
                let room = choose
                    .rect
                    .col
                    .saturating_sub(window.area.col + VALUE_COL + 2);
                let folder = options.folder.display().to_string();
                window.text(VALUE_COL, row, &ellipsize_start(&folder, room), style);
                buttons.push(choose);
                continue;
            }
            if field == Field::Name {
                buttons.push(self.draw_name(&mut window, output, selected));
                continue;
            }
            if field == Field::Videos {
                let choose =
                    window.button_ending_at_right(row, "CHOOSE...", ExportCommand::PickFolders);
                let room = choose
                    .rect
                    .col
                    .saturating_sub(window.area.col + VALUE_COL + 2);
                let label = ellipsize_end(&self.folders_label(), room);
                window.text(VALUE_COL, row, &label, style);
                buttons.push(choose);
                continue;
            }
            buttons.push(window.button(
                VALUE_COL,
                row,
                "<",
                ExportCommand::Change {
                    field,
                    forward: false,
                },
            ));
            let value = self.value_label(field);
            window.text(
                VALUE_COL + 7,
                row,
                &ellipsize_end(&value, VALUE_WIDTH),
                style,
            );
            buttons.push(window.button(
                VALUE_COL + 8 + VALUE_WIDTH,
                row,
                ">",
                ExportCommand::Change {
                    field,
                    forward: true,
                },
            ));
        }
        let room = window.area.cols.saturating_sub(LABEL_COL + 2);
        let hint = match self.selected {
            Field::Folder => "enter or right: choose another folder   esc: cancel",
            Field::Videos => "enter or right: choose the folders   esc: cancel",
            Field::Name => "type the name   backspace: erase   delete: empty   enter: export",
            _ => "left right: change   up down: move   enter: export   esc: cancel",
        };
        window.text(LABEL_COL, 15, &ellipsize_end(hint, room), Style::DIM);
        match &self.summary {
            Some(summary) => {
                window.text(LABEL_COL, 11, &ellipsize_end(summary, room), Style::DIM);
                if options.folder.starts_with(&self.project_root) {
                    let warning = "This folder is in the project: the export would become a clip.";
                    window.text(LABEL_COL, 12, &ellipsize_end(warning, room), Style::ALERT);
                }
                buttons.extend(window.centered_buttons(
                    14,
                    &[
                        ("CANCEL", ExportCommand::Close),
                        ("EXPORT", ExportCommand::Start),
                    ],
                ));
            }
            None => {
                let text = if options.folders.is_some() {
                    "Nothing to export: no clip plays in the folders chosen."
                } else {
                    "Nothing to export: no clip plays (all excluded or unreadable)."
                };
                window.text(LABEL_COL, 11, &ellipsize_end(text, room), Style::ALERT);
                buttons.extend(window.centered_buttons(14, &[("CLOSE", ExportCommand::Close)]));
            }
        }
        buttons
    }

    /// The name line: the name (with a cursor while typed), then the rest of
    /// the file's name (`.mp4`, or ` (2).mp4` when the name is taken).
    /// Returns the line as a button that selects it.
    fn draw_name(&self, window: &mut Window<'_>, output: &Path, selected: bool) -> Button {
        let row = Field::Name.row();
        let room = window.area.cols.saturating_sub(VALUE_COL + 2);
        let file = output
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let stem = file_stem(&self.file_name());
        let rest = file
            .strip_prefix(&stem)
            .map_or_else(|| format!(" -> {file}"), ToString::to_string);
        let typed = self.name.as_deref().unwrap_or_default();
        let empty = self.name.is_some() && typed.trim().is_empty();
        let shown = if empty {
            String::new()
        } else {
            self.name.clone().unwrap_or_else(|| self.default_name())
        };
        let cursor = if selected { "_" } else { "" };
        let rest = if empty {
            format!("{rest} (empty: {})", self.default_name())
        } else {
            rest
        };
        let name_room = room
            .saturating_sub(rest.chars().count() + cursor.len())
            .max(8);
        let style = if selected { Style::ACCENT } else { Style::TEXT };
        let mut col = window.text(VALUE_COL, row, &ellipsize_start(&shown, name_room), style);
        col = window.text(col, row, cursor, Style::ACCENT);
        let left = (window.area.cols.saturating_sub(2)).saturating_sub(col);
        window.text(col, row, &ellipsize_end(&rest, left), Style::DIM);
        Button {
            rect: CellRect::new(window.area.col + VALUE_COL, window.area.row + row, room, 1),
            label: String::new(),
            command: Command::Export(ExportCommand::Select(Field::Name)),
            disabled: false,
        }
    }

    /// The list of sub-folders, to choose which are exported.
    fn draw_folders(&self, mut window: Window<'_>) -> Vec<Button> {
        let room = window.area.cols.saturating_sub(LABEL_COL + 2);
        window.text(LABEL_COL, 2, "Export the videos of:", Style::ACCENT);
        let cursor = self.picking.unwrap_or(0);
        let mut buttons = Vec::new();
        let shown = self
            .folders
            .iter()
            .enumerate()
            .skip(self.scroll)
            .take(FOLDER_LINES);
        for (line, (index, choice)) in shown.enumerate() {
            let row = FOLDER_ROW + line;
            let here = index == cursor;
            if here {
                window.text(LABEL_COL - 2, row, ">", Style::ACCENT);
            }
            let mark = if choice.chosen { "[x] " } else { "[ ] " };
            let clips = match choice.folder.clips {
                1 => "1 clip".to_string(),
                n => format!("{n} clips"),
            };
            let name_room = room.saturating_sub(4 + clips.len() + 2);
            let style = match (here, choice.chosen) {
                (true, _) => Style::ACCENT,
                (false, true) => Style::TEXT,
                (false, false) => Style::DIM,
            };
            let col = window.text(LABEL_COL, row, mark, style);
            let name = ellipsize_end(folder_label(&choice.folder.name), name_room);
            window.text(col, row, &name, style);
            let clips_col = (LABEL_COL + room).saturating_sub(clips.len());
            window.text(clips_col, row, &clips, Style::DIM);
            buttons.push(Button {
                rect: CellRect::new(window.area.col + LABEL_COL, window.area.row + row, room, 1),
                label: String::new(),
                command: Command::Export(ExportCommand::ToggleFolder(index)),
                disabled: false,
            });
        }
        if self.scroll > 0 {
            window.text(LABEL_COL, FOLDER_ROW - 1, "^ more", Style::DIM);
        }
        if self.scroll + FOLDER_LINES < self.folders.len() {
            window.text(LABEL_COL, FOLDER_ROW + FOLDER_LINES, "v more", Style::DIM);
        }
        let hint = "space: export it or not   a: all or none   enter: done";
        window.text(LABEL_COL, 15, &ellipsize_end(hint, room), Style::DIM);
        let all = if self.folders.iter().all(|choice| choice.chosen) {
            "NONE"
        } else {
            "ALL"
        };
        buttons.extend(window.centered_buttons(
            14,
            &[
                (all, ExportCommand::AllFolders),
                ("DONE", ExportCommand::DonePicking),
            ],
        ));
        buttons
    }

    fn value_label(&self, field: Field) -> String {
        let options = &self.options;
        match field {
            Field::Folder => options.folder.display().to_string(),
            Field::Name => self.file_name(),
            Field::Videos => self.folders_label(),
            Field::Format => options.format.label().to_string(),
            Field::Ratio => {
                like_the_clips(options.ratio.label(), options.ratio == self.suggested.ratio)
            }
            Field::Size => {
                let (width, height) = options.frame_size();
                like_the_clips(
                    format!("{}  {width} x {height}", options.size.label()),
                    options.size == self.suggested.size,
                )
            }
            Field::Quality => like_the_clips(
                options.quality.label().to_string(),
                options.quality == self.suggested.quality,
            ),
        }
    }
}

/// Marks the value the clips suggest.
fn like_the_clips(value: String, suggested: bool) -> String {
    if suggested {
        format!("{value} (like the clips)")
    } else {
        value
    }
}

/// How a sub-folder is called in the window.
fn folder_label(name: &str) -> &str {
    if name.is_empty() { OWN_VIDEOS } else { name }
}

fn draw_progress(
    mut window: Window<'_>,
    output: &Path,
    progress: &ExportProgress,
    elapsed: Duration,
) -> Vec<Button> {
    let room = window.area.cols.saturating_sub(LABEL_COL * 2);
    let name = output.display().to_string();
    window.text(LABEL_COL, 2, "Exporting to", Style::DIM);
    window.text(LABEL_COL, 3, &ellipsize_start(&name, room), Style::TEXT);

    let fraction = progress.fraction.clamp(0.0, 1.0);
    let inner = room.saturating_sub(2);
    let filled = (inner as f64 * fraction).round() as usize;
    let col = window.text(LABEL_COL, 6, "[", Style::DIM);
    let col = window.text(col, 6, &"#".repeat(filled), Style::ACCENT);
    let col = window.text(col, 6, &".".repeat(inner - filled), Style::DIM);
    window.text(col, 6, "]", Style::DIM);

    let mut status = format!(
        "{:.0}%   ::   clip {} / {}",
        fraction * 100.0,
        progress.part,
        progress.parts
    );
    if let Some(left) = time_left(fraction, elapsed) {
        status.push_str(&format!("   ::   about {} left", format_hms(left)));
    }
    window.text(LABEL_COL, 8, &ellipsize_end(&status, room), Style::TEXT);
    window.centered_buttons(13, &[("CANCEL", ExportCommand::Cancel)])
}

/// The file written, and buttons to show it or close the window: the arrows
/// choose between them (`reveal_focused`), enter presses it.
fn draw_done(mut window: Window<'_>, output: &Path, reveal_focused: bool) -> Vec<Button> {
    let room = window.area.cols.saturating_sub(LABEL_COL * 2);
    window.text(LABEL_COL, 2, "The video is ready:", Style::ACCENT);
    for (i, line) in wrap(&output.display().to_string(), room)
        .iter()
        .take(4)
        .enumerate()
    {
        window.text(LABEL_COL, 4 + i, line, Style::TEXT);
    }
    let reveal = if cfg!(target_os = "macos") {
        "SHOW IN FINDER"
    } else {
        "SHOW IN FOLDER"
    };
    let buttons = window.centered_buttons(
        13,
        &[
            (reveal, ExportCommand::Reveal),
            ("CLOSE", ExportCommand::Close),
        ],
    );
    let focused = &buttons[usize::from(!reveal_focused)];
    if focused.rect.row < window.area.bottom() - 1 {
        window.grid.restyle(focused.rect, Style::HIGHLIGHT);
    }
    buttons
}

fn draw_failure(mut window: Window<'_>, message: &str) -> Vec<Button> {
    let room = window.area.cols.saturating_sub(LABEL_COL * 2);
    window.text(LABEL_COL, 2, "THE EXPORT FAILED", Style::ALERT);
    for (i, line) in wrap(message, room).iter().take(7).enumerate() {
        window.text(LABEL_COL, 4 + i, line, Style::TEXT);
    }
    let buttons = window.centered_buttons(13, &[("CLOSE", ExportCommand::Close)]);
    if buttons[0].rect.row < window.area.bottom() - 1 {
        window.grid.restyle(buttons[0].rect, Style::HIGHLIGHT); // enter closes
    }
    buttons
}

/// The remaining time, once enough was done to guess it.
fn time_left(fraction: f64, elapsed: Duration) -> Option<Duration> {
    (0.02..1.0)
        .contains(&fraction)
        .then(|| elapsed.mul_f64((1.0 - fraction) / fraction))
}

/// Drawing inside the window, in cells from its top-left corner (rows that
/// do not fit are left out).
struct Window<'a> {
    grid: &'a mut Grid,
    area: CellRect,
}

impl Window<'_> {
    /// Writes from column `col` of the window; returns the next column of the window.
    fn text(&mut self, col: usize, row: usize, text: &str, style: Style) -> usize {
        if row + 1 >= self.area.rows {
            return col;
        }
        let end = self
            .grid
            .text(self.area.col + col, self.area.row + row, text, style);
        end - self.area.col
    }

    fn button(&mut self, col: usize, row: usize, label: &str, command: ExportCommand) -> Button {
        let button = Button::new(
            self.area.col + col,
            self.area.row + row,
            label,
            Command::Export(command),
        );
        if row + 1 < self.area.rows {
            button.draw(self.grid);
        }
        button
    }

    fn button_ending_at_right(
        &mut self,
        row: usize,
        label: &str,
        command: ExportCommand,
    ) -> Button {
        let width = label.chars().count() + 4;
        self.button(
            self.area.cols.saturating_sub(width + 2),
            row,
            label,
            command,
        )
    }

    /// Buttons side by side, centered on `row` (or on the last row inside).
    fn centered_buttons(&mut self, row: usize, items: &[(&str, ExportCommand)]) -> Vec<Button> {
        let row = row.min(self.area.rows.saturating_sub(2));
        let gap = 3;
        let total: usize = items
            .iter()
            .map(|(label, _)| label.chars().count() + 4)
            .sum::<usize>()
            + gap * items.len().saturating_sub(1);
        let mut col = self.area.cols.saturating_sub(total) / 2;
        items
            .iter()
            .map(|&(label, command)| {
                let button = self.button(col, row, label, command);
                col += button.rect.cols + gap;
                button
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dialog() -> ExportDialog {
        let options = ExportOptions {
            folder: PathBuf::from("/Users/me/Movies"),
            folders: None,
            format: Format::Mp4H264,
            ratio: Ratio::Classic,
            size: Size::Sd,
            quality: Quality::High,
        };
        ExportDialog::new(
            options,
            Some("8 clips :: 2:47 :: 30 fps".into()),
            PathBuf::from("/Users/me/holidays"),
            "holidays".into(),
            Vec::new(),
        )
    }

    /// A project with videos of its own and in three sub-folders.
    fn with_folders() -> ExportDialog {
        let folder = |name: &str, clips| ExportFolder {
            name: name.into(),
            clips,
        };
        let plain = dialog();
        ExportDialog::new(
            plain.options,
            plain.summary,
            plain.project_root,
            plain.project_name,
            vec![
                folder("", 2),
                folder("day 1", 3),
                folder("day 2", 1),
                folder("day 3", 2),
            ],
        )
    }

    fn output(dialog: &ExportDialog) -> PathBuf {
        PathBuf::from(format!("/Users/me/Movies/{}.mp4", dialog.file_name()))
    }

    fn drawn_with_name(dialog: &ExportDialog) -> String {
        let mut grid = Grid::new(80, 20);
        dialog.draw(&mut grid, &output(dialog), Instant::now());
        text(&grid)
    }

    #[test]
    fn exports_only_the_sub_folders_chosen() {
        let mut dialog = with_folders();
        assert_eq!(dialog.options.folders, None, "everything at first");
        assert_eq!(dialog.file_name(), "holidays");
        let text = drawn_with_name(&dialog);
        assert!(text.contains("videos    all (4 folders)"), "{text}");

        // Down from the folder line: name, then videos.
        dialog.selected = Field::Folder;
        dialog.choose(dialog.command_for_key(Key::ArrowDown).unwrap());
        dialog.choose(dialog.command_for_key(Key::ArrowDown).unwrap());
        assert_eq!(dialog.selected, Field::Videos);
        assert_eq!(
            dialog.command_for_key(Key::ArrowRight),
            Some(ExportCommand::PickFolders)
        );
        dialog.choose(ExportCommand::PickFolders);
        let text = drawn_with_name(&dialog);
        assert!(text.contains("Export the videos of:"), "{text}");
        assert!(
            text.contains("> [x] (videos not in a sub-folder)"),
            "{text}"
        );
        assert!(text.contains("[x] day 1"), "{text}");
        assert!(text.contains("3 clips"), "{text}");

        // Only "day 2": "a" leaves all out, then space on its line.
        dialog.choose(dialog.command_for_key(Key::A).unwrap());
        assert_eq!(dialog.options.folders, Some(BTreeSet::new()));
        dialog.choose(dialog.command_for_key(Key::ArrowDown).unwrap());
        dialog.choose(dialog.command_for_key(Key::ArrowDown).unwrap());
        dialog.choose(dialog.command_for_key(Key::Space).unwrap());
        assert_eq!(
            dialog.options.folders,
            Some(BTreeSet::from(["day 2".to_string()]))
        );
        assert_eq!(dialog.file_name(), "holidays-day 2", "named after it");
        assert_eq!(
            dialog.command_for_key(Key::Escape),
            Some(ExportCommand::DonePicking),
            "escape leaves the list, not the window"
        );
        dialog.choose(ExportCommand::DonePicking);
        let text = drawn_with_name(&dialog);
        assert!(text.contains("  videos    day 2"), "{text}");
        assert!(text.contains("> format"), "on to the next line: {text}");
        assert_eq!(
            dialog.command_for_key(Key::Enter),
            Some(ExportCommand::Start),
            "so that enter now exports"
        );
        dialog.selected = Field::Videos;
        assert_eq!(
            dialog.command_for_key(Key::Enter),
            Some(ExportCommand::PickFolders),
            "enter on the line opens the list"
        );
        assert!(text.contains("name      holidays-day 2.mp4"), "{text}");

        // Two folders (a click on a line): the project's name again.
        dialog.choose(ExportCommand::ToggleFolder(1));
        assert_eq!(dialog.file_name(), "holidays");
        assert!(drawn_with_name(&dialog).contains("videos    day 1, day 2"));
        // Videos of the project folder only: not a sub-folder's name.
        dialog.choose(ExportCommand::AllFolders);
        dialog.choose(ExportCommand::AllFolders);
        dialog.choose(ExportCommand::ToggleFolder(0));
        assert_eq!(
            dialog.options.folders,
            Some(BTreeSet::from([String::new()]))
        );
        assert_eq!(dialog.file_name(), "holidays");
    }

    #[test]
    fn the_name_can_be_typed() {
        let mut dialog = with_folders();
        dialog.choose(ExportCommand::ToggleFolder(0));
        dialog.choose(ExportCommand::ToggleFolder(2));
        dialog.choose(ExportCommand::ToggleFolder(3));
        assert_eq!(dialog.file_name(), "holidays-day 1");
        dialog.type_text("x");
        assert_eq!(
            dialog.file_name(),
            "holidays-day 1",
            "only on the name line"
        );

        dialog.choose(ExportCommand::Select(Field::Name));
        assert_eq!(dialog.command_for_key(Key::ArrowLeft), None);
        dialog.choose(dialog.command_for_key(Key::Backspace).unwrap());
        dialog.choose(ExportCommand::Erase);
        dialog.type_text(" one\n");
        assert_eq!(dialog.file_name(), "holidays-day one");
        let text = drawn_with_name(&dialog);
        assert!(text.contains("> name      holidays-day one_.mp4"), "{text}");
        // Typed, it no longer follows the folders chosen.
        dialog.choose(ExportCommand::ToggleFolder(2));
        assert_eq!(dialog.file_name(), "holidays-day one");

        // Emptied: the default name again.
        dialog.choose(dialog.command_for_key(Key::Delete).unwrap());
        assert_eq!(dialog.file_name(), "holidays");
        assert!(drawn_with_name(&dialog).contains("(empty: holidays)"));
        dialog.type_text("Best of");
        assert_eq!(dialog.file_name(), "Best of");
        assert!(ExportCommand::Erase.repeats());
    }

    #[test]
    fn no_videos_line_without_sub_folders() {
        let mut dialog = dialog();
        dialog.selected = Field::Name;
        dialog.choose(dialog.command_for_key(Key::ArrowDown).unwrap());
        assert_eq!(dialog.selected, Field::Format, "videos is skipped");
        dialog.choose(ExportCommand::PickFolders);
        assert_eq!(dialog.picking, None);
        assert!(!drawn_with_name(&dialog).contains("videos"));
    }

    fn drawn(dialog: &ExportDialog) -> (Grid, Vec<Button>) {
        let mut grid = Grid::new(80, 20);
        let buttons = dialog.draw(
            &mut grid,
            Path::new("/Users/me/Movies/holidays.mp4"),
            Instant::now(),
        );
        (grid, buttons)
    }

    fn text(grid: &Grid) -> String {
        (0..grid.rows())
            .map(|row| grid.row_text(row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn commands(buttons: &[Button]) -> Vec<Command> {
        buttons.iter().map(|button| button.command).collect()
    }

    #[test]
    fn shows_the_choices_and_their_defaults() {
        let (grid, buttons) = drawn(&dialog());
        let text = text(&grid);
        for expected in [
            "[ EXPORT ]",
            "folder    /Users/me/Movies",
            "name      holidays.mp4",
            "> format    [ < ]  MP4 - H.264 (plays everywhere)",
            "ratio     [ < ]  4:3 (like the clips)",
            "size      [ < ]  480p  640 x 480 (like the clips)",
            "quality   [ < ]  high (bigger file) (like the clips)",
            "8 clips :: 2:47 :: 30 fps",
            "[ CANCEL ]   [ EXPORT ]",
        ] {
            assert!(text.contains(expected), "{expected:?} missing in\n{text}");
        }
        assert!(!text.contains("in the project"));
        let all = commands(&buttons);
        assert!(all.contains(&Command::Export(ExportCommand::ChooseFolder)));
        assert!(all.contains(&Command::Export(ExportCommand::Start)));
        assert_eq!(
            buttons.len(),
            1 + 1 + 4 * 2 + 2,
            "folder, name, < >, cancel, export"
        );
        // The window fits the smallest screen, with its buttons inside it.
        for button in &buttons {
            assert!(
                button.rect.right() < 80 && button.rect.row < 19,
                "{button:?}"
            );
        }
    }

    #[test]
    fn keys_move_between_and_change_the_choices() {
        let mut dialog = dialog();
        let press = |dialog: &mut ExportDialog, key| {
            let command = dialog.command_for_key(key).unwrap();
            dialog.choose(command);
            command
        };
        press(&mut dialog, Key::ArrowDown);
        assert_eq!(dialog.selected, Field::Ratio);
        press(&mut dialog, Key::ArrowRight);
        assert_eq!(dialog.options.ratio, Ratio::Photo);
        press(&mut dialog, Key::ArrowLeft);
        press(&mut dialog, Key::ArrowLeft);
        assert_eq!(dialog.options.ratio, Ratio::Wide);
        let (grid, _) = drawn(&dialog);
        let changed = text(&grid);
        assert!(changed.contains("ratio     [ < ]  16:9 "));
        assert!(
            !changed.contains("16:9 (like the clips)"),
            "not what the clips suggest"
        );
        assert!(
            changed.contains("480p  854 x 480 (like the clips)"),
            "still 480 lines, wider"
        );

        press(&mut dialog, Key::ArrowUp);
        press(&mut dialog, Key::ArrowUp);
        assert_eq!(dialog.selected, Field::Name);
        press(&mut dialog, Key::ArrowUp);
        assert_eq!(dialog.selected, Field::Folder);
        assert_eq!(
            dialog.command_for_key(Key::ArrowRight),
            Some(ExportCommand::ChooseFolder)
        );
        assert_eq!(
            dialog.command_for_key(Key::Enter),
            Some(ExportCommand::ChooseFolder),
            "enter presses the line's [ CHOOSE... ]"
        );
        assert!(
            drawn(&dialog)
                .0
                .row_text(16)
                .contains("enter or right: choose another folder")
        );
        press(&mut dialog, Key::ArrowDown);
        press(&mut dialog, Key::ArrowDown);
        assert_eq!(dialog.selected, Field::Format);
        assert_eq!(
            dialog.command_for_key(Key::Enter),
            Some(ExportCommand::Start)
        );
        assert_eq!(
            dialog.command_for_key(Key::Escape),
            Some(ExportCommand::Close)
        );
    }

    #[test]
    fn warns_when_exporting_into_the_project() {
        let mut dialog = dialog();
        dialog.options.folder = PathBuf::from("/Users/me/holidays/exports");
        let (grid, _) = drawn(&dialog);
        assert!(text(&grid).contains("This folder is in the project"));
    }

    #[test]
    fn nothing_to_export_offers_no_export_button() {
        let mut dialog = dialog();
        dialog.summary = None;
        let (grid, buttons) = drawn(&dialog);
        assert!(text(&grid).contains("Nothing to export"));
        let all = commands(&buttons);
        assert!(all.contains(&Command::Export(ExportCommand::Close)));
        assert!(!all.contains(&Command::Export(ExportCommand::Start)));
    }

    #[test]
    fn shows_the_progress_and_the_time_left() {
        let mut dialog = dialog();
        let started = Instant::now();
        dialog.stage = Stage::Running {
            output: PathBuf::from("/Users/me/Movies/holidays.mp4"),
            progress: ExportProgress {
                fraction: 0.25,
                part: 2,
                parts: 8,
            },
            started,
        };
        let mut grid = Grid::new(80, 20);
        let buttons = dialog.draw(&mut grid, Path::new(""), started + Duration::from_secs(60));
        let text = text(&grid);
        assert!(
            text.contains("25%   ::   clip 2 / 8   ::   about 3:00 left"),
            "{text}"
        );
        assert!(text.contains("[##############"));
        assert_eq!(commands(&buttons), [Command::Export(ExportCommand::Cancel)]);
        assert_eq!(
            dialog.command_for_key(Key::Escape),
            Some(ExportCommand::Cancel)
        );
        assert_eq!(dialog.command_for_key(Key::Enter), None);
    }

    #[test]
    fn ends_with_the_file_or_the_reason() {
        let mut dialog = dialog();
        dialog.stage = Stage::Done(PathBuf::from("/Users/me/Movies/holidays.mp4"));
        let (grid, buttons) = drawn(&dialog);
        assert!(text(&grid).contains("/Users/me/Movies/holidays.mp4"));
        assert!(commands(&buttons).contains(&Command::Export(ExportCommand::Reveal)));
        assert_eq!(
            dialog.command_for_key(Key::Enter),
            Some(ExportCommand::Close)
        );
        let style_of = |grid: &Grid, button: &Button| {
            grid.cell(button.rect.col, button.rect.row).unwrap().style
        };
        assert_eq!(
            style_of(&grid, &buttons[1]),
            Style::HIGHLIGHT,
            "close is chosen"
        );
        // The arrows choose the other button: enter then shows the file.
        dialog.choose(dialog.command_for_key(Key::ArrowLeft).unwrap());
        assert_eq!(
            dialog.command_for_key(Key::Enter),
            Some(ExportCommand::Reveal)
        );
        let (grid, buttons) = drawn(&dialog);
        assert_eq!(style_of(&grid, &buttons[0]), Style::HIGHLIGHT);
        assert_eq!(style_of(&grid, &buttons[1]), Style::DIM);

        dialog.stage = Stage::Failed("Unknown encoder 'libx265'".into());
        let (grid, _) = drawn(&dialog);
        assert!(text(&grid).contains("THE EXPORT FAILED"));
        assert!(text(&grid).contains("Unknown encoder 'libx265'"));
    }

    #[test]
    fn guesses_the_time_left() {
        let minute = Duration::from_secs(60);
        assert_eq!(time_left(0.5, minute), Some(minute));
        assert_eq!(time_left(0.01, minute), None, "too early to tell");
        assert_eq!(time_left(1.0, minute), None);
    }
}
