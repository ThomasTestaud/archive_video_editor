//! ASCII white noise, like a television between channels: shown while the
//! next video starts.

use std::time::Duration;

use super::grid::{CellRect, Grid, Style};

/// How long one picture of noise stays: the noise changes at this pace.
pub const NOISE_FRAME: Duration = Duration::from_millis(60);

/// Characters from the darkest to the brightest, and how likely each one is
/// (out of 256): mostly dark, with a few bright specks.
const LEVELS: [(char, u8); 10] = [
    (' ', 80),
    ('.', 50),
    (':', 35),
    ('-', 25),
    ('=', 20),
    ('+', 16),
    ('*', 12),
    ('#', 8),
    ('%', 6),
    ('@', 4),
];

/// From this level on, a character is drawn bright rather than dim.
const BRIGHT_FROM: usize = 5;

/// Fills `area` with the noise picture number `seed`: the same seed always
/// gives the same picture, the next seed another one.
pub fn fill(grid: &mut Grid, area: CellRect, seed: u64) {
    for row in area.row..area.bottom() {
        for col in area.col..area.right() {
            let random = mix(seed, col as u64, row as u64);
            let (ch, level) = level_of((random & 0xFF) as u8);
            let style = if level >= BRIGHT_FROM {
                Style::TEXT
            } else {
                Style::DIM
            };
            grid.put(col, row, ch, style);
        }
    }
}

/// The character for a random byte, and its level in [`LEVELS`].
fn level_of(byte: u8) -> (char, usize) {
    let mut threshold = 0u32;
    for (level, &(ch, weight)) in LEVELS.iter().enumerate() {
        threshold += u32::from(weight);
        if u32::from(byte) < threshold {
            return (ch, level);
        }
    }
    let last = LEVELS.len() - 1;
    (LEVELS[last].0, last)
}

/// A well-spread random number for one cell of one picture (SplitMix64).
fn mix(seed: u64, col: u64, row: u64) -> u64 {
    let mut z = seed
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(col.wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_add(row.wrapping_mul(0x94D0_49BB_1331_11EB));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(seed: u64) -> Grid {
        let mut grid = Grid::new(40, 10);
        fill(&mut grid, CellRect::new(0, 0, 40, 10), seed);
        grid
    }

    fn text(grid: &Grid) -> String {
        (0..grid.rows()).map(|row| grid.row_text(row)).collect()
    }

    #[test]
    fn weights_cover_every_byte() {
        let total: u32 = LEVELS.iter().map(|&(_, weight)| u32::from(weight)).sum();
        assert_eq!(total, 256);
        assert_eq!(level_of(0), (' ', 0));
        assert_eq!(level_of(255), ('@', LEVELS.len() - 1));
    }

    #[test]
    fn noise_is_only_noise_characters() {
        let noise = text(&picture(7));
        assert!(
            noise
                .chars()
                .all(|ch| LEVELS.iter().any(|&(level, _)| level == ch)),
            "no text in the noise: {noise}"
        );
        let distinct = LEVELS.iter().filter(|&&(ch, _)| noise.contains(ch)).count();
        assert!(distinct >= 8, "only {distinct} kinds of specks");
    }

    #[test]
    fn each_seed_is_another_picture() {
        assert_eq!(text(&picture(3)), text(&picture(3)));
        assert_ne!(text(&picture(3)), text(&picture(4)));
    }

    #[test]
    fn fills_only_its_area() {
        let mut grid = Grid::new(10, 3);
        grid.fill(CellRect::new(0, 0, 10, 3), 'x', Style::TEXT);
        fill(&mut grid, CellRect::new(2, 1, 5, 1), 1);
        assert_eq!(grid.row_text(0), "xxxxxxxxxx");
        assert_eq!(grid.row_text(2), "xxxxxxxxxx");
        let middle = grid.row_text(1);
        assert!(
            middle.starts_with("xx") && middle.ends_with("xxx"),
            "{middle}"
        );
        assert!(!middle[2..7].contains('x'));
    }
}
