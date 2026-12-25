//! Where each part of a screen goes, for a grid of a given size.

use super::commands::Command;
use super::grid::{CellRect, Grid, Style};
use crate::editor::Action;

/// Smallest grid the screens are designed for.
pub const MIN_COLS: usize = 80;
pub const MIN_ROWS: usize = 20;

/// The editor screen, top to bottom:
///
/// ```text
///  ARCHIVE VIDEO EDITOR :: summer 2003       clip 3/42 :: 38 included   [ OPEN ]   title
/// --[ folder_one/video.mp4 ]------------------------------[ 2003-07-14 15:32 ]--  frame
///
///                                  the video                                        video
///
/// --[ EXCLUDED ]-[ Start set at 00:03.40 ]-----------[ dvvideo 720x576 25fps ]--
///  in 00:03.40   out 03:45.00   kept 03:41.60      jump 4s   01:02.33 / 05:12.00   times
///  .....[==========|--------------------------------]..........................   bar
///  [ |< PREV ]  [ > PLAY   ]  [ NEXT >| ]  [ x EXCLUDE ]  [ FULLSCREEN ]   [ ? ]   buttons
/// ```
///
/// The frame is only a top and a bottom edge, with labels: the video takes the
/// whole width. Messages for the user go on the bottom edge, after the clip's
/// state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub cols: usize,
    pub rows: usize,
    pub title: usize,
    /// The video and its top and bottom edges, which carry labels.
    pub frame: CellRect,
    pub video: CellRect,
    pub times: usize,
    pub bar: CellRect,
    pub buttons: usize,
}

impl Layout {
    /// `None` when the grid is smaller than [`MIN_COLS`] x [`MIN_ROWS`].
    pub fn new(cols: usize, rows: usize) -> Option<Self> {
        if cols < MIN_COLS || rows < MIN_ROWS {
            return None;
        }
        let frame = CellRect::new(0, 1, cols, rows - 4);
        Some(Self {
            cols,
            rows,
            title: 0,
            frame,
            // Between the edges, from one side of the window to the other.
            video: CellRect::new(0, frame.row + 1, cols, frame.rows - 2),
            times: rows - 3,
            bar: CellRect::new(1, rows - 2, cols - 2, 1),
            buttons: rows - 1,
        })
    }
}

/// A clickable `[ label ]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub rect: CellRect,
    pub label: String,
    pub command: Command,
    /// Drawn dimmed, and not highlighted under the pointer: what it does
    /// is not possible now (a click says why).
    pub disabled: bool,
}

impl Button {
    pub fn new(col: usize, row: usize, label: &str, command: Command) -> Self {
        let width = label.chars().count() + 4;
        Self {
            rect: CellRect::new(col, row, width, 1),
            label: label.to_string(),
            command,
            disabled: false,
        }
    }

    /// The same button, dimmed (see [`Button::disabled`]).
    pub fn disabled_if(self, disabled: bool) -> Self {
        Self { disabled, ..self }
    }

    /// The same button, ending just before column `right`.
    pub fn ending_at(right: usize, row: usize, label: &str, command: Command) -> Self {
        let width = label.chars().count() + 4;
        Self::new(right.saturating_sub(width), row, label, command)
    }

    pub fn draw(&self, grid: &mut Grid) {
        let (col, row) = (self.rect.col, self.rect.row);
        grid.text(col, row, "[ ", Style::DIM);
        let style = if self.disabled {
            Style::DIM
        } else {
            Style::TEXT
        };
        let end = grid.text(col + 2, row, &self.label, style);
        grid.text(end, row, " ]", Style::DIM);
    }

    /// Draws the button as the one the enter key presses.
    pub fn draw_focused(&self, grid: &mut Grid) {
        self.draw(grid);
        grid.restyle(self.rect, Style::HIGHLIGHT);
    }
}

/// The editor's buttons, under the trim bar. Labels that change keep their
/// width, so that buttons never move under the pointer.
pub fn editor_buttons(layout: &Layout, playing: bool, excluded: bool) -> Vec<Button> {
    let play = if playing { "|| PAUSE" } else { ">  PLAY " };
    let exclude = if excluded { "+ INCLUDE" } else { "x EXCLUDE" };
    let row = layout.buttons;
    let items = [
        ("|< PREV", Command::Edit(Action::PreviousClip)),
        (play, Command::Edit(Action::TogglePlay)),
        ("NEXT >|", Command::Edit(Action::NextClip)),
        (exclude, Command::Edit(Action::ToggleExclude)),
        ("FULLSCREEN", Command::ToggleFullscreen),
    ];
    let mut buttons = Vec::with_capacity(items.len() + 1);
    let mut col = 1;
    for (label, command) in items {
        let button = Button::new(col, row, label, command);
        col = button.rect.right() + 2;
        buttons.push(button);
    }
    buttons.push(Button::ending_at(
        layout.cols - 1,
        row,
        "?",
        Command::ToggleHelp,
    ));
    buttons
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_smallest_screen_has_room_for_everything() {
        let layout = Layout::new(MIN_COLS, MIN_ROWS).unwrap();
        assert_eq!(layout.frame, CellRect::new(0, 1, 80, 16));
        assert_eq!(layout.video, CellRect::new(0, 2, 80, 14), "no side margin");
        assert_eq!(
            (layout.times, layout.bar.row, layout.buttons),
            (17, 18, 19),
            "the buttons on the last row"
        );
        assert_eq!(layout.bar, CellRect::new(1, 18, 78, 1));
        assert!(Layout::new(MIN_COLS - 1, MIN_ROWS).is_none());
        assert!(Layout::new(MIN_COLS, MIN_ROWS - 1).is_none());
    }

    #[test]
    fn buttons_fit_and_do_not_overlap() {
        let layout = Layout::new(MIN_COLS, MIN_ROWS).unwrap();
        for (playing, excluded) in [(false, false), (true, true)] {
            let buttons = editor_buttons(&layout, playing, excluded);
            for pair in buttons.windows(2) {
                assert!(pair[0].rect.right() < pair[1].rect.col, "{pair:?}");
            }
            assert!(buttons.last().unwrap().rect.right() < MIN_COLS);
        }
    }

    #[test]
    fn changing_labels_keep_buttons_in_place() {
        let layout = Layout::new(100, 30).unwrap();
        let rects = |playing, excluded| -> Vec<CellRect> {
            editor_buttons(&layout, playing, excluded)
                .iter()
                .map(|button| button.rect)
                .collect()
        };
        assert_eq!(rects(false, false), rects(true, true));
    }

    #[test]
    fn buttons_draw_their_label_in_brackets() {
        let mut grid = Grid::new(12, 1);
        let button = Button::new(1, 0, "OPEN", Command::Open);
        button.draw(&mut grid);
        assert_eq!(grid.row_text(0), " [ OPEN ]");
        assert_eq!(button.rect, CellRect::new(1, 0, 8, 1));
        assert_eq!(grid.cell(1, 0).unwrap().style, Style::DIM);
        button.draw_focused(&mut grid);
        assert_eq!(grid.row_text(0), " [ OPEN ]");
        assert!((1..9).all(|col| grid.cell(col, 0).unwrap().style == Style::HIGHLIGHT));
        assert_eq!(
            Button::ending_at(12, 0, "?", Command::ToggleHelp).rect,
            CellRect::new(7, 0, 5, 1)
        );
    }
}
