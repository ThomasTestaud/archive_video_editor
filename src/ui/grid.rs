//! A grid of characters: each screen is drawn into one, which is then painted
//! with a monospace font. This is what gives the interface its ASCII look.

/// One of the theme's colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ink {
    Background,
    Text,
    Dim,
    Accent,
    Alert,
}

/// How a character is drawn: its color, on an optional background color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Ink,
    pub bg: Option<Ink>,
}

impl Style {
    pub const TEXT: Self = Self::ink(Ink::Text);
    pub const DIM: Self = Self::ink(Ink::Dim);
    pub const ACCENT: Self = Self::ink(Ink::Accent);
    pub const ALERT: Self = Self::ink(Ink::Alert);
    /// Hovered buttons, dragged trim handles.
    pub const HIGHLIGHT: Self = Self::inverse(Ink::Accent);

    pub const fn ink(fg: Ink) -> Self {
        Self { fg, bg: None }
    }

    /// Background-colored characters on `ink`.
    pub const fn inverse(ink: Ink) -> Self {
        Self {
            fg: Ink::Background,
            bg: Some(ink),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub style: Style,
}

impl Cell {
    const BLANK: Self = Self {
        ch: ' ',
        style: Style::TEXT,
    };
}

/// A rectangle of cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellRect {
    pub col: usize,
    pub row: usize,
    pub cols: usize,
    pub rows: usize,
}

impl CellRect {
    pub const fn new(col: usize, row: usize, cols: usize, rows: usize) -> Self {
        Self {
            col,
            row,
            cols,
            rows,
        }
    }

    /// The column just after the rectangle.
    pub const fn right(&self) -> usize {
        self.col + self.cols
    }

    /// The row just below the rectangle.
    pub const fn bottom(&self) -> usize {
        self.row + self.rows
    }

    pub const fn contains(&self, col: usize, row: usize) -> bool {
        col >= self.col && col < self.right() && row >= self.row && row < self.bottom()
    }
}

/// Characters and their styles, row after row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
}

impl Grid {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            cells: vec![Cell::BLANK; cols * rows],
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    #[cfg(test)]
    pub fn cell(&self, col: usize, row: usize) -> Option<Cell> {
        (col < self.cols && row < self.rows).then(|| self.cells[row * self.cols + col])
    }

    /// Sets one cell; nothing happens outside of the grid.
    pub fn put(&mut self, col: usize, row: usize, ch: char, style: Style) {
        if col < self.cols && row < self.rows {
            // Control characters (possible in file names) would break the grid.
            let ch = if ch.is_control() { '?' } else { ch };
            self.cells[row * self.cols + col] = Cell { ch, style };
        }
    }

    /// Writes `text` from `col`, cut at the right edge. Returns the column after it.
    pub fn text(&mut self, col: usize, row: usize, text: &str, style: Style) -> usize {
        let mut next = col;
        for ch in text.chars() {
            if next >= self.cols {
                break;
            }
            self.put(next, row, ch, style);
            next += 1;
        }
        next
    }

    /// Writes `text` so that it ends just before column `right`. Returns its first column.
    pub fn text_right(&mut self, right: usize, row: usize, text: &str, style: Style) -> usize {
        let col = right.saturating_sub(text.chars().count());
        self.text(col, row, text, style);
        col
    }

    /// Writes `text` centered between `col` and `col + width`.
    pub fn text_centered(
        &mut self,
        col: usize,
        width: usize,
        row: usize,
        text: &str,
        style: Style,
    ) {
        let text = ellipsize_end(text, width);
        let margin = (width - text.chars().count()) / 2;
        self.text(col + margin, row, &text, style);
    }

    pub fn fill(&mut self, rect: CellRect, ch: char, style: Style) {
        for row in rect.row..rect.bottom() {
            for col in rect.col..rect.right() {
                self.put(col, row, ch, style);
            }
        }
    }

    /// Changes the style of the cells of `rect`, keeping their characters.
    pub fn restyle(&mut self, rect: CellRect, style: Style) {
        for row in rect.row..rect.bottom().min(self.rows) {
            for col in rect.col..rect.right().min(self.cols) {
                self.cells[row * self.cols + col].style = style;
            }
        }
    }

    /// Draws a box along the edge of `rect`, with `+`, `-` and `|`.
    pub fn border(&mut self, rect: CellRect, style: Style) {
        if rect.cols < 2 || rect.rows < 2 {
            return;
        }
        let (right, bottom) = (rect.right() - 1, rect.bottom() - 1);
        for col in rect.col + 1..right {
            self.put(col, rect.row, '-', style);
            self.put(col, bottom, '-', style);
        }
        for row in rect.row + 1..bottom {
            self.put(rect.col, row, '|', style);
            self.put(right, row, '|', style);
        }
        for (col, row) in [
            (rect.col, rect.row),
            (right, rect.row),
            (rect.col, bottom),
            (right, bottom),
        ] {
            self.put(col, row, '+', style);
        }
    }

    /// The cells of a row grouped into runs of one style: (first column, style, text).
    pub fn runs(&self, row: usize) -> Vec<(usize, Style, String)> {
        let mut runs: Vec<(usize, Style, String)> = Vec::new();
        let Some(cells) = self.cells.chunks(self.cols.max(1)).nth(row) else {
            return runs;
        };
        for (col, cell) in cells.iter().enumerate() {
            match runs.last_mut() {
                Some((_, style, text)) if *style == cell.style => text.push(cell.ch),
                _ => runs.push((col, cell.style, cell.ch.to_string())),
            }
        }
        runs
    }

    /// The characters of a row, without trailing spaces.
    #[cfg(test)]
    pub fn row_text(&self, row: usize) -> String {
        let text: String = (0..self.cols)
            .filter_map(|col| self.cell(col, row))
            .map(|cell| cell.ch)
            .collect();
        text.trim_end().to_string()
    }
}

/// Cuts `text` to `width` characters, ending it with `...` when cut.
pub fn ellipsize_end(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }
    if width <= 3 {
        return text.chars().take(width).collect();
    }
    let kept: String = text.chars().take(width - 3).collect();
    format!("{kept}...")
}

/// Cuts `text` to `width` characters, starting it with `...` when cut: keeps
/// the end of paths, where file names are.
pub fn ellipsize_start(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }
    if width <= 3 {
        return text.chars().skip(count - width).collect();
    }
    let kept: String = text.chars().skip(count - (width - 3)).collect();
    format!("...{kept}")
}

/// Splits `text` into lines of at most `width` characters, between words when
/// possible.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let mut word: Vec<char> = word.chars().collect();
            let line_len = line.chars().count();
            if line_len > 0 && line_len + 1 + word.len() > width {
                lines.push(std::mem::take(&mut line));
            }
            while word.len() > width {
                // A word longer than a line (a long path): cut it.
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                lines.push(word.drain(..width).collect());
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.extend(word);
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_at_the_edge() {
        let mut grid = Grid::new(8, 2);
        assert_eq!(grid.text(5, 0, "abcdef", Style::TEXT), 8);
        assert_eq!(grid.row_text(0), "     abc");
        assert_eq!(grid.text_right(8, 1, "xyz", Style::ACCENT), 5);
        assert_eq!(grid.row_text(1), "     xyz");
        assert_eq!(
            grid.cell(7, 1),
            Some(Cell {
                ch: 'z',
                style: Style::ACCENT
            })
        );
        assert_eq!(grid.cell(8, 1), None);
        grid.put(20, 20, '!', Style::TEXT); // ignored
    }

    #[test]
    fn control_characters_are_replaced() {
        let mut grid = Grid::new(6, 1);
        grid.text(0, 0, "a\nb\tc", Style::TEXT);
        assert_eq!(grid.row_text(0), "a?b?c");
    }

    #[test]
    fn centers_text() {
        let mut grid = Grid::new(10, 2);
        grid.text_centered(0, 10, 0, "abcd", Style::TEXT);
        assert_eq!(grid.row_text(0), "   abcd");
        grid.text_centered(2, 5, 1, "too long text", Style::TEXT);
        assert_eq!(grid.row_text(1), "  to...");
    }

    #[test]
    fn draws_boxes() {
        let mut grid = Grid::new(5, 4);
        grid.border(CellRect::new(0, 0, 5, 4), Style::DIM);
        let rows: Vec<String> = (0..4).map(|row| grid.row_text(row)).collect();
        assert_eq!(rows, ["+---+", "|   |", "|   |", "+---+"]);
    }

    #[test]
    fn groups_cells_into_runs_of_one_style() {
        let mut grid = Grid::new(7, 1);
        grid.text(0, 0, "ab", Style::DIM);
        grid.text(2, 0, "cd", Style::ACCENT);
        grid.restyle(CellRect::new(3, 0, 1, 1), Style::HIGHLIGHT);
        assert_eq!(
            grid.runs(0),
            [
                (0, Style::DIM, "ab".to_string()),
                (2, Style::ACCENT, "c".to_string()),
                (3, Style::HIGHLIGHT, "d".to_string()),
                (4, Style::TEXT, "   ".to_string()),
            ]
        );
        assert!(grid.runs(1).is_empty());
    }

    #[test]
    fn rects_know_their_cells() {
        let rect = CellRect::new(2, 1, 3, 2);
        assert!(rect.contains(2, 1) && rect.contains(4, 2));
        assert!(!rect.contains(5, 1) && !rect.contains(2, 3) && !rect.contains(1, 1));
        assert_eq!((rect.right(), rect.bottom()), (5, 3));
    }

    #[test]
    fn shortens_text_with_ellipses() {
        assert_eq!(ellipsize_end("short", 10), "short");
        assert_eq!(ellipsize_end("a long name", 8), "a lon...");
        assert_eq!(ellipsize_start("folder/sub/video.mp4", 12), "...video.mp4");
        assert_eq!(ellipsize_start("abcdef", 2), "ef");
        assert_eq!(ellipsize_end("abcdef", 0), "");
    }

    #[test]
    fn wraps_between_words() {
        assert_eq!(wrap("the quick brown fox", 10), ["the quick", "brown fox"]);
        assert_eq!(
            wrap("a/very/long/path ok", 6),
            ["a/very", "/long/", "path", "ok"]
        );
        assert_eq!(wrap("one\n\ntwo", 10), ["one", "", "two"]);
    }
}
