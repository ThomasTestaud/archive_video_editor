//! Painting a [`Grid`] and the video picture with egui.

use eframe::egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Vec2, pos2, vec2};

use super::grid::{CellRect, Grid, Ink};
use crate::config::{Color, Theme};

/// The theme's colors, ready to paint with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub background: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub alert: Color32,
    pub letterbox: Color32,
}

impl Palette {
    pub fn new(theme: &Theme) -> Self {
        let color = |color: Color| Color32::from_rgb(color.r, color.g, color.b);
        Self {
            background: color(theme.background),
            text: color(theme.text),
            dim: color(theme.dim),
            accent: color(theme.accent),
            alert: color(theme.alert),
            letterbox: color(theme.letterbox),
        }
    }

    pub fn ink(&self, ink: Ink) -> Color32 {
        match ink {
            Ink::Background => self.background,
            Ink::Text => self.text,
            Ink::Dim => self.dim,
            Ink::Accent => self.accent,
            Ink::Alert => self.alert,
        }
    }
}

/// Where the grid's cells are on the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridGeometry {
    pub origin: Pos2,
    pub cell: Vec2,
    pub cols: usize,
    pub rows: usize,
}

impl GridGeometry {
    /// As many whole cells of size `cell` as fit in `area`, centered in it.
    pub fn fit(area: Rect, cell: Vec2) -> Self {
        let count = |length: f32, size: f32| {
            if size > 0.0 {
                (length / size).floor().max(0.0) as usize
            } else {
                0
            }
        };
        let (cols, rows) = (count(area.width(), cell.x), count(area.height(), cell.y));
        let used = vec2(cols as f32 * cell.x, rows as f32 * cell.y);
        Self {
            origin: area.min + (area.size() - used) / 2.0,
            cell,
            cols,
            rows,
        }
    }

    /// The screen rectangle of some cells.
    pub fn rect(&self, cells: CellRect) -> Rect {
        let min = self.origin
            + vec2(
                cells.col as f32 * self.cell.x,
                cells.row as f32 * self.cell.y,
            );
        Rect::from_min_size(
            min,
            vec2(
                cells.cols as f32 * self.cell.x,
                cells.rows as f32 * self.cell.y,
            ),
        )
    }

    /// The position of a point in cells (column, row), fractions included; it
    /// may be outside of the grid.
    pub fn locate(&self, point: Pos2) -> (f32, f32) {
        let offset = point - self.origin;
        (offset.x / self.cell.x, offset.y / self.cell.y)
    }
}

/// Paints the grid's characters and their backgrounds (not the window's).
pub fn paint_grid(
    painter: &Painter,
    grid: &Grid,
    geometry: &GridGeometry,
    palette: &Palette,
    font: &FontId,
) {
    for row in 0..grid.rows() {
        for (col, style, text) in grid.runs(row) {
            let rect = geometry.rect(CellRect::new(col, row, text.chars().count(), 1));
            if let Some(background) = style.bg {
                painter.rect_filled(rect, 0.0, palette.ink(background));
            }
            if !text.trim().is_empty() {
                painter.text(
                    rect.min,
                    Align2::LEFT_TOP,
                    text,
                    font.clone(),
                    palette.ink(style.fg),
                );
            }
        }
    }
}

/// The largest rectangle of `size`'s proportions that fits in `area`, centered.
pub fn fit_rect(size: Vec2, area: Rect) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 {
        return area;
    }
    let scale = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * scale)
}

/// The texture coordinates of a whole picture.
pub const WHOLE_PICTURE: Rect = Rect {
    min: pos2(0.0, 0.0),
    max: pos2(1.0, 1.0),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grids_are_centered_in_their_area() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(105.0, 52.0));
        let geometry = GridGeometry::fit(area, vec2(10.0, 20.0));
        assert_eq!((geometry.cols, geometry.rows), (10, 2));
        assert_eq!(geometry.origin, pos2(2.5, 6.0));
        let rect = geometry.rect(CellRect::new(1, 1, 3, 1));
        assert_eq!(
            rect,
            Rect::from_min_size(pos2(12.5, 26.0), vec2(30.0, 20.0))
        );
        assert_eq!(geometry.locate(pos2(27.5, 36.0)), (2.5, 1.5));
    }

    #[test]
    fn empty_cells_give_an_empty_grid() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 100.0));
        let geometry = GridGeometry::fit(area, Vec2::ZERO);
        assert_eq!((geometry.cols, geometry.rows), (0, 0));
    }

    fn assert_near(actual: Rect, expected: Rect) {
        let gap = (actual.min - expected.min).length() + (actual.max - expected.max).length();
        assert!(gap < 1e-3, "{actual:?} != {expected:?}");
    }

    #[test]
    fn pictures_keep_their_proportions() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
        let four_thirds = Rect::from_min_max(
            pos2(100.0 - 200.0 / 3.0, 0.0),
            pos2(100.0 + 200.0 / 3.0, 100.0),
        );
        assert_near(fit_rect(vec2(640.0, 480.0), area), four_thirds);
        assert_near(
            fit_rect(vec2(1920.0, 540.0), area),
            Rect::from_min_max(pos2(0.0, 21.875), pos2(200.0, 78.125)),
        );
        assert_eq!(fit_rect(Vec2::ZERO, area), area);
    }

    #[test]
    fn palette_follows_the_theme() {
        let palette = Palette::new(&Theme::default());
        assert_eq!(
            palette.ink(Ink::Accent),
            Color32::from_rgb(0xE0, 0x7B, 0x39)
        );
        assert_eq!(palette.ink(Ink::Background), palette.background);
        assert_eq!(palette.letterbox, Color32::BLACK);
    }
}
