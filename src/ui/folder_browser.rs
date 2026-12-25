//! Choosing a folder in the interface itself, with the arrows and enter: the
//! folder of a project to open, or the folder to export into.
//!
//! ```text
//!  OPEN A FOLDER :: choose the folder of your videos
//!
//!  /Users/me/Movies/summer 2003
//!  12 videos :: 2 folders :: has edits (.ave)
//!
//! +------------------------------------------------------------------------------+
//! | > [ open "summer 2003" ]                                                     |
//! |   ..   up to Movies                                                          |
//! |   [ drives and places ]   other disks, USB drives, home, the finder window   |
//! |   day1/                                                                      |
//! |   day2/                                                                      |
//! +------------------------------------------------------------------------------+
//!  up down: move   enter: choose   right: go in   left: go up   esc: cancel
//!
//!            [ CANCEL ]   [ FINDER WINDOW... ]   [ OPEN "summer 2003" ]
//! ```
//!
//! Entering a folder puts the cursor on its first line, so that enter twice
//! goes into a folder and chooses it. Going up puts it on the folder left.
//!
//! `[ drives and places ]` (and `..` from the top of a disk) lists the home
//! folder and the drives: other disks, USB drives (`/Volumes` on macOS, drive
//! letters on Windows), and the system's own window, to choose a folder the
//! usual way.

use std::cell::Cell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use eframe::egui::Key;

use super::commands::Command;
use super::grid::{CellRect, Grid, Style, ellipsize_end, ellipsize_start};
use super::layout::Button;
use crate::project_file::EXTENSION;
use crate::scan::{SKIPPED_FOLDERS, VideoFilter};
use crate::util::natural_cmp;

/// What the folder is chosen for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A project to open.
    Open,
    /// The folder of an export.
    Export,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserCommand {
    /// Moves the cursor by this many lines (up when negative).
    Move(isize),
    /// Moves the cursor a screen of lines up or down.
    Page {
        forward: bool,
    },
    First,
    Last,
    /// Enter: chooses the folder shown on the first line, goes up on `..`,
    /// goes into a folder on its line.
    Activate,
    /// Into the folder under the cursor.
    GoIn,
    /// To the folder above.
    GoUp,
    /// A click on a line (counted from the first): the cursor goes there; a
    /// click on the line under the cursor activates it (so a double-click
    /// goes into a folder).
    Click(usize),
    /// Chooses the folder shown.
    Choose,
    /// Chooses with the system's own window instead.
    SystemWindow,
    Cancel,
}

impl BrowserCommand {
    /// Whether holding its key down repeats it.
    pub fn repeats(self) -> bool {
        matches!(self, Self::Move(_) | Self::Page { .. } | Self::GoUp)
    }
}

/// How browsing ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Chosen(PathBuf),
    Cancelled,
    /// The system's own window is asked for, starting in `from` (`None`:
    /// the home folder). Browsing goes on if it chooses nothing.
    SystemWindow {
        from: Option<PathBuf>,
    },
}

/// A line of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    /// Chooses the folder shown.
    Choose,
    /// `..`: the folder above.
    Up,
    /// The list of drives and places.
    Places,
    /// A sub-folder (or, in the list of drives, a drive), by its index in the
    /// listing.
    Folder(usize),
    /// The system's own window.
    System,
}

/// What a folder holds, as far as choosing it goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Listing {
    /// Its sub-folders: name shown, and path.
    folders: Vec<(String, PathBuf)>,
    /// Videos directly in it.
    videos: usize,
    /// It holds a project file.
    has_project: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderBrowser {
    pub purpose: Purpose,
    filter: VideoFilter,
    /// The folder shown; `None` for the list of drives and places.
    folder: Option<PathBuf>,
    listing: Listing,
    cursor: usize,
    /// The first line shown.
    scroll: usize,
    /// How many lines the last drawing showed.
    visible: Cell<usize>,
    /// Why the last folder asked for could not be shown.
    error: Option<String>,
}

impl FolderBrowser {
    /// Shows `start`, with the cursor on `select` when it is one of its
    /// sub-folders. When `start` cannot be read, the home folder (and then
    /// the top of the disk) is shown instead.
    pub fn new(purpose: Purpose, filter: VideoFilter, start: &Path, select: Option<&Path>) -> Self {
        let mut browser = Self {
            purpose,
            filter,
            folder: None,
            listing: Listing::default(),
            cursor: 0,
            scroll: 0,
            visible: Cell::new(10),
            error: None,
        };
        let fallbacks = [crate::paths::home_dir(), root_of(start)];
        if let Err(error) = browser.show(Some(start.to_path_buf()), select) {
            let fallback = fallbacks
                .into_iter()
                .flatten()
                .find(|folder| browser.show(Some(folder.clone()), None).is_ok());
            if fallback.is_none() {
                browser.folder = Some(start.to_path_buf());
            }
            browser.error = Some(format!("Cannot open {}: {error}", start.display()));
        }
        browser
    }

    /// The folder shown (`None` for the list of drives).
    #[cfg(test)]
    fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    pub fn command_for_key(&self, key: Key) -> Option<BrowserCommand> {
        use BrowserCommand::*;
        Some(match key {
            Key::ArrowUp => Move(-1),
            Key::ArrowDown | Key::Tab => Move(1),
            Key::PageUp => Page { forward: false },
            Key::PageDown => Page { forward: true },
            Key::Home => First,
            Key::End => Last,
            Key::Enter | Key::Space => Activate,
            Key::ArrowRight => GoIn,
            Key::ArrowLeft | Key::Backspace => GoUp,
            Key::Escape => Cancel,
            _ => return None,
        })
    }

    /// Applies a command; returns how browsing ended, once it has.
    pub fn apply(&mut self, command: BrowserCommand) -> Option<Outcome> {
        let last = self.lines().len().saturating_sub(1);
        match command {
            BrowserCommand::Move(by) => {
                self.cursor = self.cursor.saturating_add_signed(by).min(last);
            }
            BrowserCommand::Page { forward } => {
                let page = self.visible.get().saturating_sub(1).max(1);
                self.cursor = if forward {
                    (self.cursor + page).min(last)
                } else {
                    self.cursor.saturating_sub(page)
                };
            }
            BrowserCommand::First => self.cursor = 0,
            BrowserCommand::Last => self.cursor = last,
            BrowserCommand::Activate => return self.activate(),
            BrowserCommand::GoIn => match self.lines().get(self.cursor) {
                Some(Line::Folder(index)) => self.go_in(*index),
                Some(Line::Places) => self.go_to_places(),
                _ => {}
            },
            BrowserCommand::GoUp => self.go_up(),
            BrowserCommand::Click(line) if line == self.cursor => return self.activate(),
            BrowserCommand::Click(line) if line <= last => self.cursor = line,
            BrowserCommand::Click(_) => {}
            BrowserCommand::Choose => return self.folder.clone().map(Outcome::Chosen),
            BrowserCommand::SystemWindow => return Some(self.system_window()),
            BrowserCommand::Cancel => return Some(Outcome::Cancelled),
        }
        self.keep_cursor_shown();
        None
    }

    fn activate(&mut self) -> Option<Outcome> {
        match self.lines().get(self.cursor).copied() {
            Some(Line::Choose) => return self.folder.clone().map(Outcome::Chosen),
            Some(Line::Up) => self.go_up(),
            Some(Line::Places) => self.go_to_places(),
            Some(Line::Folder(index)) => self.go_in(index),
            Some(Line::System) => return Some(self.system_window()),
            None => {}
        }
        self.keep_cursor_shown();
        None
    }

    fn system_window(&self) -> Outcome {
        Outcome::SystemWindow {
            from: self.folder.clone(),
        }
    }

    /// The list of drives and places, the cursor on the drive of the folder
    /// left when it is one.
    fn go_to_places(&mut self) {
        let left = self.folder.clone();
        // Never fails: the list is not read from a folder.
        let _ = self.show(None, left.as_deref());
    }

    fn go_in(&mut self, index: usize) {
        let Some((name, path)) = self.listing.folders.get(index).cloned() else {
            return;
        };
        if let Err(error) = self.show(Some(path), None) {
            self.error = Some(format!("Cannot open {name}: {error}"));
        }
    }

    fn go_up(&mut self) {
        let Some(above) = self.above() else { return };
        let left = self.folder.clone();
        if let Err(error) = self.show(above, left.as_deref()) {
            self.error = Some(format!("Cannot go up: {error}"));
        }
    }

    /// Where `..` leads: the folder above, or (from the top of a disk) the
    /// list of drives and places. `None` in that list.
    fn above(&self) -> Option<Option<PathBuf>> {
        let folder = self.folder.as_ref()?;
        Some(folder.parent().map(Path::to_path_buf))
    }

    /// Shows `folder` (`None`: the drives and places), the cursor on
    /// `select` if it is listed, else on the first line.
    fn show(&mut self, folder: Option<PathBuf>, select: Option<&Path>) -> io::Result<()> {
        let listing = match &folder {
            Some(folder) => read_folder(folder, &self.filter)?,
            None => places(),
        };
        self.folder = folder;
        self.listing = listing;
        self.error = None;
        self.scroll = 0;
        let selected = select.and_then(|select| {
            self.listing
                .folders
                .iter()
                .position(|(_, path)| path == select)
        });
        self.cursor = selected
            .and_then(|index| {
                self.lines()
                    .iter()
                    .position(|line| *line == Line::Folder(index))
            })
            .unwrap_or(0);
        self.keep_cursor_shown();
        Ok(())
    }

    /// In a folder: choosing it, `..`, the drives (unless `..` leads there),
    /// then its sub-folders. In the list of drives and places: them, then the
    /// system's window.
    fn lines(&self) -> Vec<Line> {
        let mut lines = Vec::with_capacity(self.listing.folders.len() + 3);
        let folders = (0..self.listing.folders.len()).map(Line::Folder);
        match &self.folder {
            Some(folder) => {
                lines.extend([Line::Choose, Line::Up]);
                if folder.parent().is_some() {
                    lines.push(Line::Places);
                }
                lines.extend(folders);
            }
            None => {
                lines.extend(folders);
                lines.push(Line::System);
            }
        }
        lines
    }

    /// Scrolls so that the cursor's line is shown.
    fn keep_cursor_shown(&mut self) {
        let visible = self.visible.get().max(1);
        if self.cursor < self.scroll {
            self.scroll = self.cursor;
        } else if self.cursor >= self.scroll + visible {
            self.scroll = self.cursor + 1 - visible;
        }
    }

    /// The first line and the button that choose the folder shown, naming
    /// it (shortened to `room`), so that it is not taken for the folder under
    /// the cursor: `[ open "summer" ]`, `OPEN "summer"`.
    fn choose_labels(&self, room: usize) -> (String, String) {
        let name = self.folder.as_deref().map_or_else(String::new, folder_name);
        let name = ellipsize_end(&name, room);
        match self.purpose {
            Purpose::Open => (format!("[ open \"{name}\" ]"), format!("OPEN \"{name}\"")),
            Purpose::Export => (
                format!("[ export into \"{name}\" ]"),
                format!("EXPORT INTO \"{name}\""),
            ),
        }
    }

    /// Draws the whole screen; returns its buttons (each line is one).
    pub fn draw(&self, grid: &mut Grid) -> Vec<Button> {
        let (cols, rows) = (grid.cols(), grid.rows());
        let (title, question) = match self.purpose {
            Purpose::Open => ("OPEN A FOLDER", "choose the folder of your videos"),
            Purpose::Export => ("EXPORT", "choose the folder to export into"),
        };
        let mut col = grid.text(1, 0, title, Style::ACCENT);
        col = grid.text(col, 0, " :: ", Style::DIM);
        grid.text(col, 0, question, Style::TEXT);

        let room = cols.saturating_sub(2);
        let place = self.folder.as_ref().map_or_else(
            || "drives and places".to_string(),
            |folder| folder.display().to_string(),
        );
        grid.text(1, 2, &ellipsize_start(&place, room), Style::TEXT);
        match &self.error {
            Some(error) => grid.text(1, 3, &ellipsize_end(error, room), Style::ALERT),
            None => grid.text(1, 3, &ellipsize_end(&self.summary(), room), Style::DIM),
        };

        let frame = CellRect::new(0, 5, cols, rows.saturating_sub(9));
        grid.border(frame, Style::DIM);
        let visible = frame.rows.saturating_sub(2).max(1);
        self.visible.set(visible);
        let lines = self.lines();
        let scroll = self.scroll.min(lines.len().saturating_sub(visible));
        let mut buttons = Vec::new();
        for (shown, (index, line)) in lines
            .iter()
            .enumerate()
            .skip(scroll)
            .take(visible)
            .enumerate()
        {
            let row = frame.row + 1 + shown;
            self.draw_line(grid, *line, row, index == self.cursor);
            buttons.push(Button {
                rect: CellRect::new(2, row, cols.saturating_sub(4), 1),
                label: String::new(),
                command: Command::Browse(BrowserCommand::Click(index)),
                disabled: false,
            });
        }
        if scroll > 0 {
            let label = format!("[ {scroll} more above ]");
            grid.text_right(cols.saturating_sub(2), frame.row, &label, Style::DIM);
        }
        let below = lines.len().saturating_sub(scroll + visible);
        if below > 0 {
            let label = format!("[ {below} more below ]");
            grid.text_right(
                cols.saturating_sub(2),
                frame.bottom() - 1,
                &label,
                Style::DIM,
            );
        }

        let hint = "up down: move   enter: choose   right: go in   left: go up   esc: cancel";
        grid.text(1, frame.bottom(), &ellipsize_end(hint, room), Style::DIM);
        let (_, choose) = self.choose_labels(cols.saturating_sub(56).min(30));
        let mut items = vec![
            ("CANCEL".to_string(), BrowserCommand::Cancel),
            (
                system_window_name().to_uppercase() + "...",
                BrowserCommand::SystemWindow,
            ),
        ];
        if self.folder.is_some() {
            items.push((choose, BrowserCommand::Choose));
        }
        let gap = 3;
        let total: usize = items
            .iter()
            .map(|(label, _)| label.chars().count() + 4)
            .sum::<usize>()
            + gap * (items.len() - 1);
        let mut col = cols.saturating_sub(total) / 2;
        for (label, command) in items {
            let button = Button::new(col, frame.bottom() + 2, &label, Command::Browse(command));
            button.draw(grid);
            col += button.rect.cols + gap;
            buttons.push(button);
        }
        buttons
    }

    /// "12 videos :: 3 folders :: has edits (.ave)".
    fn summary(&self) -> String {
        let count = |n: usize, one: &str, many: &str| match n {
            0 => format!("no {many}"),
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        if self.folder.is_none() {
            return "the home folder and the drives".to_string();
        }
        let mut parts = vec![count(self.listing.videos, "video", "videos")];
        parts.push(count(self.listing.folders.len(), "folder", "folders"));
        if self.listing.has_project {
            parts.push(format!("has edits (.{EXTENSION})"));
        }
        parts.join(" :: ")
    }

    fn draw_line(&self, grid: &mut Grid, line: Line, row: usize, here: bool) {
        if here {
            grid.text(2, row, ">", Style::ACCENT);
        }
        let style = if here { Style::ACCENT } else { Style::TEXT };
        let room = grid.cols().saturating_sub(7);
        match line {
            Line::Choose => {
                let (line, _) = self.choose_labels(room.saturating_sub(20));
                grid.text(4, row, &line, style);
            }
            Line::Up => {
                let col = grid.text(4, row, "..", style);
                let above = match self.above() {
                    Some(Some(folder)) => folder_name(&folder),
                    _ => "the drives".to_string(),
                };
                let text = format!("   up to {above}");
                grid.text(
                    col,
                    row,
                    &ellipsize_end(&text, room.saturating_sub(2)),
                    Style::DIM,
                );
            }
            Line::Places => {
                let col = grid.text(4, row, "[ drives and places ]", style);
                let text = format!(
                    "   other disks, USB drives, home, the {}",
                    system_window_name()
                );
                let room = grid.cols().saturating_sub(col + 3);
                grid.text(col, row, &ellipsize_end(&text, room), Style::DIM);
            }
            Line::Folder(index) if self.folder.is_none() => {
                // A drive or a place: its name, then where it is.
                let (name, path) = &self.listing.folders[index];
                let col = grid.text(4, row, &ellipsize_end(name, room / 2), style);
                let text = format!("   {}", path.display());
                let room = grid.cols().saturating_sub(col + 3);
                grid.text(col, row, &ellipsize_start(&text, room), Style::DIM);
            }
            Line::Folder(index) => {
                let name = &self.listing.folders[index].0;
                grid.text(4, row, &ellipsize_end(&format!("{name}/"), room), style);
            }
            Line::System => {
                let label = format!("[ {}... ]", system_window_name());
                let col = grid.text(4, row, &label, style);
                let text = "   choose the folder the usual way";
                let room = grid.cols().saturating_sub(col + 3);
                grid.text(col, row, &ellipsize_end(text, room), Style::DIM);
            }
        }
    }
}

/// The system's own window for choosing a folder, named as people know it.
fn system_window_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "finder window"
    } else if cfg!(windows) {
        "explorer window"
    } else {
        "system window"
    }
}

/// A folder's name, or its whole path for the top of a disk.
fn folder_name(folder: &Path) -> String {
    folder.file_name().map_or_else(
        || folder.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The top of the disk of `path` (`/`, `C:\`).
fn root_of(path: &Path) -> Option<PathBuf> {
    path.ancestors().last().map(Path::to_path_buf)
}

/// The sub-folders of `folder` in natural order (hidden ones, system ones and
/// applications left out), and how many videos it holds itself.
fn read_folder(folder: &Path, filter: &VideoFilter) -> io::Result<Listing> {
    let mut listing = Listing::default();
    for entry in fs::read_dir(folder)? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || SKIPPED_FOLDERS.contains(&name.as_str()) {
            continue;
        }
        let path = entry.path();
        // Links are followed: a link to a folder is a folder.
        let is_dir = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => path.is_dir(),
            Ok(kind) => kind.is_dir(),
            Err(_) => continue,
        };
        if is_dir {
            let is_app = cfg!(target_os = "macos")
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("app"));
            if !is_app {
                listing.folders.push((name, path));
            }
        } else if filter.matches(&path) {
            listing.videos += 1;
        } else if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
        {
            listing.has_project = true;
        }
    }
    listing.folders.sort_by(|(a, _), (b, _)| natural_cmp(a, b));
    Ok(listing)
}

/// Volumes of macOS that are the system's, not the user's (Finder hides them).
const SYSTEM_VOLUMES: &[&str] = &[
    "Recovery",
    "Preboot",
    "VM",
    "Update",
    "xarts",
    "iSCPreboot",
    "Hardware",
];

/// The home folder, then the drives: the volumes of macOS (the system disk
/// as `/`), the drive letters of Windows, the disk and the mounted media of
/// Linux.
fn places() -> Listing {
    let mut folders = Vec::new();
    if let Some(home) = crate::paths::home_dir() {
        folders.push(("home".to_string(), home));
    }
    let mounted_in = |folder: &Path| -> Vec<(String, PathBuf)> {
        let Ok(entries) = fs::read_dir(folder) else {
            return Vec::new();
        };
        let mut found: Vec<(String, PathBuf)> = entries
            .filter_map(Result::ok)
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    entry.path(),
                )
            })
            .filter(|(name, path)| {
                !name.starts_with('.') && !SYSTEM_VOLUMES.contains(&name.as_str()) && path.is_dir()
            })
            // "Macintosh HD" is a link to `/`.
            .map(|(name, path)| match fs::read_link(&path) {
                Ok(target) if target == Path::new("/") => (name, target),
                _ => (name, path),
            })
            .collect();
        found.sort_by(|(a, _), (b, _)| natural_cmp(a, b));
        found
    };
    if cfg!(windows) {
        folders.extend(
            ('C'..='Z')
                .map(|letter| format!("{letter}:\\"))
                .filter(|drive| Path::new(drive).is_dir())
                .map(|drive| (drive.clone(), PathBuf::from(drive))),
        );
    } else if cfg!(target_os = "macos") {
        folders.extend(mounted_in(Path::new("/Volumes")));
    } else {
        folders.push(("this computer's disk".to_string(), PathBuf::from("/")));
        let user = std::env::var("USER").unwrap_or_default();
        for media in [
            PathBuf::from("/media").join(&user),
            PathBuf::from("/run/media").join(&user),
            PathBuf::from("/mnt"),
        ] {
            folders.extend(mounted_in(&media));
        }
    }
    if !cfg!(windows) && !folders.iter().any(|(_, path)| path == Path::new("/")) {
        folders.push(("this computer's disk".to_string(), PathBuf::from("/")));
    }
    Listing {
        folders,
        ..Listing::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// summer/ with day1/ (holding raw/), day2/, day10/, a hidden folder,
    /// two videos, a text file and a project file.
    fn summer() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let summer = dir.path().join("summer");
        for folder in ["day1/raw", "day2", "day10", ".hidden"] {
            fs::create_dir_all(summer.join(folder)).unwrap();
        }
        for file in ["a.mp4", "b.MOV", "notes.txt", "summer.ave"] {
            fs::write(summer.join(file), "").unwrap();
        }
        (dir, summer)
    }

    fn browser(start: &Path) -> FolderBrowser {
        FolderBrowser::new(Purpose::Open, VideoFilter::default(), start, None)
    }

    fn text(grid: &Grid) -> String {
        (0..grid.rows())
            .map(|row| grid.row_text(row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn drawn(browser: &FolderBrowser) -> (String, Vec<Button>) {
        let mut grid = Grid::new(80, 20);
        let buttons = browser.draw(&mut grid);
        (text(&grid), buttons)
    }

    fn press(browser: &mut FolderBrowser, key: Key) -> Option<Outcome> {
        let command = browser.command_for_key(key).unwrap();
        browser.apply(command)
    }

    #[test]
    fn lists_the_sub_folders_in_order() {
        let (_dir, summer) = summer();
        let browser = browser(&summer);
        let (text, _) = drawn(&browser);
        assert!(
            text.contains("OPEN A FOLDER :: choose the folder of your videos"),
            "{text}"
        );
        assert!(text.contains(&summer.display().to_string()), "{text}");
        assert!(
            text.contains("2 videos :: 3 folders :: has edits (.ave)"),
            "{text}"
        );
        let lines: Vec<&str> = text
            .lines()
            .skip(6)
            .take(6)
            .map(|line| line.trim_matches(|c| c == '|' || c == ' '))
            .collect();
        assert_eq!(lines[0], "> [ open \"summer\" ]", "names the folder shown");
        assert!(lines[1].starts_with("..   up to "), "{}", lines[1]);
        assert!(lines[2].starts_with("[ drives and places ]   other disks, USB drives"));
        assert_eq!(lines[3..], ["day1/", "day2/", "day10/"], "natural order");
        assert!(!text.contains("hidden"));
        let window = system_window_name().to_uppercase();
        assert!(
            text.contains(&format!(
                "[ CANCEL ]   [ {window}... ]   [ OPEN \"summer\" ]"
            )),
            "{text}"
        );
    }

    #[test]
    fn arrows_and_enter_go_in_go_up_and_choose() {
        let (_dir, summer) = summer();
        let mut browser = browser(&summer);
        // Down three times: day1; enter goes in, with the cursor on its
        // first line.
        for _ in 0..3 {
            press(&mut browser, Key::ArrowDown);
        }
        assert_eq!(press(&mut browser, Key::Enter), None);
        assert_eq!(browser.folder(), Some(summer.join("day1").as_path()));
        assert_eq!(browser.cursor, 0);
        // Right goes into the folder under the cursor: raw.
        press(&mut browser, Key::End);
        press(&mut browser, Key::ArrowRight);
        assert_eq!(browser.folder(), Some(summer.join("day1/raw").as_path()));
        // Left goes up, onto the folder left; enter on the first line chooses.
        press(&mut browser, Key::ArrowLeft);
        assert_eq!(browser.folder(), Some(summer.join("day1").as_path()));
        assert_eq!(browser.lines()[browser.cursor], Line::Folder(0), "on raw");
        press(&mut browser, Key::Backspace);
        assert_eq!(browser.folder(), Some(summer.as_path()));
        press(&mut browser, Key::Home);
        assert_eq!(
            press(&mut browser, Key::Enter),
            Some(Outcome::Chosen(summer.clone()))
        );
        // Enter on "..": up.
        press(&mut browser, Key::ArrowDown);
        press(&mut browser, Key::Enter);
        assert_eq!(browser.folder(), summer.parent());
        assert_eq!(press(&mut browser, Key::Escape), Some(Outcome::Cancelled));
    }

    #[test]
    fn the_cursor_stays_in_the_list_and_on_screen() {
        let (dir, summer) = summer();
        for day in 11..40 {
            fs::create_dir(summer.join(format!("day{day}"))).unwrap();
        }
        let mut browser = browser(&summer);
        drawn(&browser);
        press(&mut browser, Key::ArrowUp);
        assert_eq!(browser.cursor, 0);
        press(&mut browser, Key::End);
        let last = browser.lines().len() - 1;
        assert_eq!(browser.cursor, last);
        let (text, _) = drawn(&browser);
        assert!(text.contains("> day39/"), "the last line is shown:\n{text}");
        assert!(text.contains("more above"), "{text}");
        press(&mut browser, Key::ArrowDown);
        assert_eq!(browser.cursor, last);
        press(&mut browser, Key::PageUp);
        assert_eq!(browser.cursor, last - 8, "9 lines shown on 20 rows");
        // A click puts the cursor on a line, a second one activates it.
        assert_eq!(browser.apply(BrowserCommand::Click(0)), None);
        assert_eq!(browser.cursor, 0);
        assert_eq!(
            browser.apply(BrowserCommand::Click(0)),
            Some(Outcome::Chosen(summer.clone()))
        );
        assert_eq!(browser.apply(BrowserCommand::Click(500)), None);
        assert_eq!(browser.cursor, 0, "no such line");
        drop(dir);
    }

    #[test]
    fn a_folder_that_cannot_be_read_says_why() {
        let (_dir, summer) = summer();
        let mut browser = browser(&summer);
        fs::remove_dir(summer.join("day2")).unwrap();
        for _ in 0..4 {
            press(&mut browser, Key::ArrowDown);
        }
        press(&mut browser, Key::Enter);
        assert_eq!(browser.folder(), Some(summer.as_path()), "still there");
        let (text, _) = drawn(&browser);
        assert!(text.contains("Cannot open day2: "), "{text}");

        // A start that does not exist: the home folder instead, saying why.
        let gone = summer.join("gone");
        let browser = FolderBrowser::new(Purpose::Open, VideoFilter::default(), &gone, None);
        assert_ne!(browser.folder(), Some(gone.as_path()));
        assert!(browser.error.as_ref().unwrap().starts_with("Cannot open"));
    }

    #[test]
    fn starts_on_the_folder_asked_for() {
        let (_dir, summer) = summer();
        let browser = FolderBrowser::new(
            Purpose::Export,
            VideoFilter::default(),
            &summer,
            Some(&summer.join("day2")),
        );
        assert_eq!(browser.lines()[browser.cursor], Line::Folder(1));
        let (text, buttons) = drawn(&browser);
        assert!(text.contains("EXPORT :: choose the folder to export into"));
        assert!(text.contains("[ export into \"summer\" ]"), "{text}");
        assert!(text.contains("[ EXPORT INTO \"summer\" ]"), "{text}");
        assert!(text.contains("> day2/"), "{text}");
        let commands: Vec<Command> = buttons.iter().map(|button| button.command).collect();
        assert!(commands.contains(&Command::Browse(BrowserCommand::Choose)));
        assert!(commands.contains(&Command::Browse(BrowserCommand::Click(0))));
    }

    #[test]
    fn the_drives_are_one_line_away_and_above_the_top_of_a_disk() {
        let (_dir, summer) = summer();
        let mut browser = browser(&summer);
        // The line "drives and places", on the folder left.
        browser.cursor = 2;
        press(&mut browser, Key::Enter);
        assert_eq!(browser.folder(), None);
        let (text, buttons) = drawn(&browser);
        assert!(text.contains("drives and places"), "{text}");
        assert!(text.contains("the home folder and the drives"), "{text}");
        let home = crate::paths::home_dir().unwrap();
        assert_eq!(
            browser.listing.folders[0],
            ("home".to_string(), home.clone())
        );
        assert!(
            text.contains(&format!("> home   {}", home.display())),
            "the cursor on the first place:\n{text}"
        );
        assert!(
            !browser.lines().contains(&Line::Choose),
            "nothing to open here"
        );
        assert!(
            !buttons
                .iter()
                .any(|button| button.command == Command::Browse(BrowserCommand::Choose))
        );
        // The disk itself is there (on Windows, its drive letter).
        if !cfg!(windows) {
            assert!(
                browser
                    .listing
                    .folders
                    .iter()
                    .any(|(_, path)| path == Path::new("/"))
            );
        }
        // Last, the system's window.
        press(&mut browser, Key::End);
        assert_eq!(browser.lines()[browser.cursor], Line::System);
        assert_eq!(
            press(&mut browser, Key::Enter),
            Some(Outcome::SystemWindow { from: None })
        );
        // Enter on home goes there.
        press(&mut browser, Key::Home);
        press(&mut browser, Key::Enter);
        assert_eq!(browser.folder(), Some(home.as_path()));

        // From the top of a disk, ".." leads to the drives, on that disk.
        let root = root_of(&summer).unwrap();
        let mut browser = browser_at(&root);
        assert!(browser.lines().contains(&Line::Up));
        assert!(
            !browser.lines().contains(&Line::Places),
            "\"..\" goes there"
        );
        press(&mut browser, Key::ArrowLeft);
        assert_eq!(browser.folder(), None);
        if !cfg!(windows) {
            assert_eq!(browser.listing.folders[browser.cursor].1, root);
        }
        // The button asks for the system's window from the folder shown.
        let mut browser = browser_at(&summer);
        assert_eq!(
            browser.apply(BrowserCommand::SystemWindow),
            Some(Outcome::SystemWindow {
                from: Some(summer.clone())
            })
        );
    }

    fn browser_at(folder: &Path) -> FolderBrowser {
        browser(folder)
    }
}
