//! The screen shown when a new folder has videos in sub-folders: how many
//! levels down should the project look? The folders are shown as a tree,
//! those left out dimmed.
//!
//! ```text
//!  OPEN A FOLDER :: summer 2003
//!
//!  levels   [ < ]  2 levels down                 [ > ]      38 of 42 videos
//!
//! +--------------------------------------------------------------------------+
//! | summer 2003/                                                   12 videos |
//! | |-- day1/                                                       5 videos |
//! | |   `-- raw/                                                   20 videos |
//! | |       `-- deeper/                                             4 videos |  (dimmed)
//! +--------------------------------------------------------------------------+
//!                         [ CANCEL ]   [ OPEN ]
//! ```

use std::cell::Cell;

use eframe::egui::Key;

use super::commands::Command;
use super::grid::{CellRect, Grid, Style, ellipsize_end};
use super::layout::Button;
use crate::scan::{FolderTree, Subfolders, TreeLine};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldersCommand {
    Deeper,
    Shallower,
    ScrollUp,
    ScrollDown,
    Open,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderChooser {
    tree: FolderTree,
    lines: Vec<TreeLine>,
    pub subfolders: Subfolders,
    /// The first line of the tree shown.
    scroll: usize,
    /// How many lines of the tree the last drawing showed.
    visible: Cell<usize>,
}

impl FolderChooser {
    /// Starts with every level (what opening a folder always did).
    pub fn new(tree: FolderTree) -> Self {
        Self {
            lines: tree.lines(),
            tree,
            subfolders: Subfolders::All,
            scroll: 0,
            visible: Cell::new(1),
        }
    }

    /// The choices, from the folder alone to every level.
    fn choices(&self) -> Vec<Subfolders> {
        (0..self.tree.depth())
            .map(Subfolders::Levels)
            .chain([Subfolders::All])
            .collect()
    }

    fn levels_label(&self) -> String {
        match self.subfolders {
            Subfolders::Levels(0) => "this folder only".to_string(),
            Subfolders::Levels(1) => "1 level down".to_string(),
            Subfolders::Levels(levels) => format!("{levels} levels down"),
            Subfolders::All => format!("all levels ({})", self.tree.depth()),
        }
    }

    pub fn command_for_key(&self, key: Key) -> Option<FoldersCommand> {
        match key {
            Key::ArrowRight => Some(FoldersCommand::Deeper),
            Key::ArrowLeft => Some(FoldersCommand::Shallower),
            Key::ArrowUp => Some(FoldersCommand::ScrollUp),
            Key::ArrowDown => Some(FoldersCommand::ScrollDown),
            Key::Enter => Some(FoldersCommand::Open),
            Key::Escape => Some(FoldersCommand::Cancel),
            _ => None,
        }
    }

    /// Applies the commands that only change this screen.
    pub fn apply(&mut self, command: FoldersCommand) {
        let choices = self.choices();
        let index = choices
            .iter()
            .position(|choice| *choice == self.subfolders)
            .unwrap_or(choices.len() - 1);
        match command {
            FoldersCommand::Deeper => self.subfolders = choices[(index + 1).min(choices.len() - 1)],
            FoldersCommand::Shallower => self.subfolders = choices[index.saturating_sub(1)],
            FoldersCommand::ScrollUp => self.scroll = self.scroll.saturating_sub(1),
            FoldersCommand::ScrollDown => {
                let last_start = self.lines.len().saturating_sub(self.visible.get().max(1));
                self.scroll = (self.scroll + 1).min(last_start);
            }
            FoldersCommand::Open | FoldersCommand::Cancel => {}
        }
    }

    /// Draws the whole screen; returns its buttons.
    pub fn draw(&self, grid: &mut Grid) -> Vec<Button> {
        let (cols, rows) = (grid.cols(), grid.rows());
        let mut col = grid.text(1, 0, "OPEN A FOLDER", Style::ACCENT);
        col = grid.text(col, 0, " :: ", Style::DIM);
        grid.text(
            col,
            0,
            &ellipsize_end(&self.tree.name, cols.saturating_sub(col + 1)),
            Style::TEXT,
        );
        let question = "This folder has videos in sub-folders. How many levels down should the project look for videos?";
        grid.text(
            1,
            2,
            &ellipsize_end(question, cols.saturating_sub(2)),
            Style::TEXT,
        );

        // The levels, and what they make.
        let row = 4;
        grid.text(1, row, "levels", Style::DIM);
        let mut buttons = vec![chooser_button(10, row, "<", FoldersCommand::Shallower)];
        grid.text(17, row, &self.levels_label(), Style::ACCENT);
        buttons.push(chooser_button(36, row, ">", FoldersCommand::Deeper));
        let count = format!(
            "{} of {} videos",
            self.tree.count(self.subfolders),
            self.tree.count(Subfolders::All)
        );
        grid.text_right(cols.saturating_sub(1), row, &count, Style::TEXT);

        // The tree.
        let frame = CellRect::new(0, 6, cols, rows.saturating_sub(10));
        grid.border(frame, Style::DIM);
        let visible = frame.rows.saturating_sub(2);
        self.visible.set(visible);
        let scroll = self.scroll.min(self.lines.len().saturating_sub(visible));
        for (i, line) in self.lines.iter().skip(scroll).take(visible).enumerate() {
            self.draw_line(grid, line, frame.row + 1 + i, cols);
        }
        if scroll > 0 {
            let label = format!("[ {scroll} more above ]");
            grid.text(
                cols.saturating_sub(label.len() + 2),
                frame.row,
                &label,
                Style::DIM,
            );
        }
        let below = self.lines.len().saturating_sub(scroll + visible);
        if below > 0 {
            let label = format!("[ {below} more below ]");
            grid.text(
                cols.saturating_sub(label.len() + 2),
                frame.bottom() - 1,
                &label,
                Style::DIM,
            );
        }

        let note_row = frame.bottom();
        if self.lines.iter().any(|line| line.has_project_file) {
            let note = "Edits saved in sub-folders (.ave) are kept, for the levels included.";
            grid.text(
                1,
                note_row,
                &ellipsize_end(note, cols.saturating_sub(2)),
                Style::DIM,
            );
        }
        buttons.extend(centered_buttons(
            grid,
            note_row + 2,
            &[
                ("CANCEL", FoldersCommand::Cancel),
                ("OPEN", FoldersCommand::Open),
            ],
        ));
        for button in &buttons {
            button.draw(grid);
        }
        buttons
    }

    fn draw_line(&self, grid: &mut Grid, line: &TreeLine, row: usize, cols: usize) {
        let included = self.subfolders.includes(line.level);
        let style = if included { Style::TEXT } else { Style::DIM };
        let count = match line.videos {
            0 => String::new(),
            1 => "1 video".to_string(),
            videos => format!("{videos} videos"),
        };
        let count_col = grid.text_right(cols.saturating_sub(2), row, &count, Style::DIM);
        let mut text = line.text.clone();
        if line.has_project_file {
            text.push_str("  (has edits)");
        }
        let room = count_col.saturating_sub(4);
        grid.text(2, row, &ellipsize_end(&text, room), style);
    }
}

fn chooser_button(col: usize, row: usize, label: &str, command: FoldersCommand) -> Button {
    Button::new(col, row, label, Command::Folders(command))
}

fn centered_buttons(grid: &Grid, row: usize, items: &[(&str, FoldersCommand)]) -> Vec<Button> {
    let gap = 3;
    let total: usize = items
        .iter()
        .map(|(label, _)| label.len() + 4)
        .sum::<usize>()
        + gap * items.len().saturating_sub(1);
    let mut col = grid.cols().saturating_sub(total) / 2;
    items
        .iter()
        .map(|&(label, command)| {
            let button = chooser_button(col, row, label, command);
            col += button.rect.cols + gap;
            button
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, videos: usize, children: Vec<FolderTree>) -> FolderTree {
        FolderTree {
            name: name.into(),
            videos,
            has_project_file: false,
            children,
        }
    }

    /// summer/ (2) > day1/ (3) > raw/ (4) > deeper/ (1); day2/ (5)
    fn chooser() -> FolderChooser {
        let mut raw = folder("raw", 4, vec![folder("deeper", 1, vec![])]);
        raw.has_project_file = true;
        FolderChooser::new(folder(
            "summer",
            2,
            vec![folder("day1", 3, vec![raw]), folder("day2", 5, vec![])],
        ))
    }

    fn drawn(chooser: &FolderChooser, rows: usize) -> (Grid, Vec<Button>) {
        let mut grid = Grid::new(80, rows);
        let buttons = chooser.draw(&mut grid);
        (grid, buttons)
    }

    #[test]
    fn shows_the_tree_and_what_each_choice_opens() {
        let chooser = chooser();
        let (grid, buttons) = drawn(&chooser, 24);
        assert!(grid.row_text(0).starts_with(" OPEN A FOLDER :: summer"));
        assert!(grid.row_text(4).contains("[ < ]  all levels (3)"));
        assert!(grid.row_text(4).ends_with("15 of 15 videos"));
        let tree: Vec<String> = (7..12).map(|row| grid.row_text(row)).collect();
        assert_eq!(tree[0], format!("| summer/{}2 videos |", " ".repeat(61)));
        assert!(tree[1].starts_with("| |-- day1/"));
        assert!(tree[2].starts_with("| |   `-- raw/  (has edits)"));
        assert!(tree[3].starts_with("| |       `-- deeper/"));
        assert!(tree[3].ends_with("1 video |"));
        assert!(tree[4].starts_with("| `-- day2/"));
        assert!(
            grid.row_text(20)
                .contains("Edits saved in sub-folders (.ave) are kept")
        );
        assert!(grid.row_text(22).contains("[ CANCEL ]   [ OPEN ]"));
        let commands: Vec<Command> = buttons.iter().map(|button| button.command).collect();
        assert!(commands.contains(&Command::Folders(FoldersCommand::Open)));
        assert!(commands.contains(&Command::Folders(FoldersCommand::Cancel)));
    }

    #[test]
    fn fewer_levels_dim_the_folders_left_out() {
        let mut chooser = chooser();
        chooser.apply(FoldersCommand::Shallower);
        assert_eq!(chooser.subfolders, Subfolders::Levels(2));
        chooser.apply(FoldersCommand::Shallower);
        let (grid, _) = drawn(&chooser, 24);
        assert!(grid.row_text(4).contains("1 level down"));
        assert!(grid.row_text(4).ends_with("10 of 15 videos"));
        assert_eq!(grid.cell(6, 8).unwrap().style, Style::TEXT, "day1 is in");
        assert_eq!(grid.cell(10, 9).unwrap().style, Style::DIM, "raw is out");

        chooser.apply(FoldersCommand::Shallower);
        chooser.apply(FoldersCommand::Shallower);
        assert_eq!(
            chooser.subfolders,
            Subfolders::Levels(0),
            "stops at the folder alone"
        );
        let (grid, _) = drawn(&chooser, 24);
        assert!(grid.row_text(4).contains("this folder only"));
        for _ in 0..5 {
            chooser.apply(FoldersCommand::Deeper);
        }
        assert_eq!(chooser.subfolders, Subfolders::All, "stops at every level");
    }

    #[test]
    fn long_trees_scroll() {
        let days = (1..=12)
            .map(|day| folder(&format!("day{day:02}"), 1, vec![]))
            .collect();
        let mut chooser = FolderChooser::new(folder("summer", 0, days));
        // 20 rows: the tree box has 8 lines inside, for 13 folders.
        let (grid, _) = drawn(&chooser, 20);
        assert!(
            grid.row_text(15).contains("[ 5 more below ]"),
            "{}",
            grid.row_text(15)
        );
        assert!(grid.row_text(7).starts_with("| summer/"));
        chooser.apply(FoldersCommand::ScrollDown);
        let (grid, _) = drawn(&chooser, 20);
        assert!(grid.row_text(6).contains("[ 1 more above ]"));
        assert!(grid.row_text(7).starts_with("| |-- day01/"));
        for _ in 0..20 {
            chooser.apply(FoldersCommand::ScrollDown);
        }
        let (grid, _) = drawn(&chooser, 20);
        assert!(
            grid.row_text(14).starts_with("| `-- day12/"),
            "stops at the end"
        );
        assert!(!grid.row_text(15).contains("more below"));
        // The buttons stay on the screen.
        assert!(grid.row_text(18).contains("[ CANCEL ]   [ OPEN ]"));
    }

    #[test]
    fn keys_choose_and_answer() {
        let chooser = chooser();
        assert_eq!(
            chooser.command_for_key(Key::ArrowLeft),
            Some(FoldersCommand::Shallower)
        );
        assert_eq!(
            chooser.command_for_key(Key::Enter),
            Some(FoldersCommand::Open)
        );
        assert_eq!(
            chooser.command_for_key(Key::Escape),
            Some(FoldersCommand::Cancel)
        );
        assert_eq!(chooser.command_for_key(Key::X), None);
    }
}
