//! The trim bar: the whole video from left to right, each section that plays
//! between `[` and `]` handles, and the playhead.
//!
//! ```text
//! ..[====]......[=====|---------]....[------]..
//!  cut   played   ^playhead  to play      cut
//! ```
//!
//! The playhead may also stand in a cut part (`...|...`), to set a trim point
//! again.

use std::time::Duration;

use super::grid::{Grid, Style};
use crate::editor::BarTarget;

/// How close to a handle (in cells) a press grabs it.
const GRAB_DISTANCE: f32 = 1.5;

/// What the bar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarState {
    pub duration: Duration,
    /// The sections that play, `[start, end)`, in order.
    pub sections: Vec<(Duration, Duration)>,
    pub playhead: Duration,
    /// The handle under the pointer, or being dragged.
    pub highlight: Option<BarTarget>,
}

/// The bar laid out on `width` cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimBar {
    width: usize,
    state: BarState,
    /// The cells of the `[` and `]` handles of each section.
    handles: Vec<(usize, usize)>,
}

impl TrimBar {
    /// `width` must be at least 2 cells, for the two handles of a section.
    pub fn new(width: usize, state: BarState) -> Self {
        let width = width.max(2);
        let last = width - 1;
        let column = |at: Duration| column_of(at, state.duration, width);
        // A start handle sits on the cell of its instant, an end handle on the
        // cell of the last instant kept.
        let mut cols: Vec<usize> = state
            .sections
            .iter()
            .flat_map(|&(start, end)| {
                let end_col = if end >= state.duration {
                    last // until the end of the video
                } else {
                    column(end.saturating_sub(Duration::from_nanos(1)))
                };
                [column(start), end_col]
            })
            .collect();
        // Every handle on a cell of its own, in order: pushed right past the
        // one before, then back left from the end of the bar.
        for i in 1..cols.len() {
            cols[i] = cols[i].max(cols[i - 1] + 1);
        }
        let mut limit = last;
        for col in cols.iter_mut().rev() {
            *col = (*col).min(limit);
            limit = col.saturating_sub(1);
        }
        let handles = cols.chunks(2).map(|pair| (pair[0], pair[1])).collect();
        Self {
            width,
            state,
            handles,
        }
    }

    /// The time under a position on the bar, in cells from its left edge.
    pub fn time_at(&self, x: f32) -> Duration {
        let fraction = (f64::from(x) / self.width as f64).clamp(0.0, 1.0);
        self.state.duration.mul_f64(fraction)
    }

    /// What a press at `x` (in cells from the left edge) grabs: the closest
    /// handle if near enough, otherwise the playhead. Between two handles as
    /// close, the one whose cell `x` is past wins.
    pub fn target_at(&self, x: f32) -> BarTarget {
        let mut best: Option<(f32, usize, BarTarget)> = None;
        for (index, &(start_col, end_col)) in self.handles.iter().enumerate() {
            for (col, target) in [
                (start_col, BarTarget::Start(index)),
                (end_col, BarTarget::End(index)),
            ] {
                let distance = (x - (col as f32 + 0.5)).abs();
                let closer = match best {
                    None => distance <= GRAB_DISTANCE,
                    Some((best_distance, best_col, _)) => {
                        distance < best_distance
                            || (distance == best_distance && x >= best_col as f32 + 1.0)
                    }
                };
                if closer {
                    best = Some((distance, col, target));
                }
            }
        }
        best.map_or(BarTarget::Playhead, |(_, _, target)| target)
    }

    /// Draws the bar on `row`, from `col`.
    pub fn draw(&self, grid: &mut Grid, col: usize, row: usize) {
        let playhead = column_of(self.state.playhead, self.state.duration, self.width);
        let handle_style = |target| {
            if self.state.highlight == Some(target) {
                Style::HIGHLIGHT
            } else {
                Style::ACCENT
            }
        };
        let handle_at = |i: usize| {
            self.handles
                .iter()
                .enumerate()
                .find_map(|(index, &(start_col, end_col))| {
                    if i == start_col {
                        Some(('[', BarTarget::Start(index)))
                    } else if i == end_col {
                        Some((']', BarTarget::End(index)))
                    } else {
                        None
                    }
                })
        };
        let kept = |i: usize| {
            self.handles
                .iter()
                .any(|&(start_col, end_col)| start_col < i && i < end_col)
        };
        for i in 0..self.width {
            let (ch, style) = if let Some((ch, target)) = handle_at(i) {
                (ch, handle_style(target))
            } else if i == playhead {
                ('|', handle_style(BarTarget::Playhead))
            } else if !kept(i) {
                ('.', Style::DIM)
            } else if i < playhead {
                ('=', Style::TEXT)
            } else {
                ('-', Style::TEXT)
            };
            grid.put(col + i, row, ch, style);
        }
    }
}

/// The cell showing instant `at`, on a bar of `width` cells for `duration`.
fn column_of(at: Duration, duration: Duration, width: usize) -> usize {
    if duration.is_zero() {
        return 0;
    }
    let fraction = at.as_secs_f64() / duration.as_secs_f64();
    ((fraction * width as f64).floor().max(0.0) as usize).min(width - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn state(start: u64, end: u64, playhead: u64) -> BarState {
        sections(&[(start, end)], playhead)
    }

    /// A video of 100 s keeping `kept` (in seconds).
    fn sections(kept: &[(u64, u64)], playhead: u64) -> BarState {
        BarState {
            duration: secs(100),
            sections: kept
                .iter()
                .map(|&(start, end)| (secs(start), secs(end)))
                .collect(),
            playhead: secs(playhead),
            highlight: None,
        }
    }

    fn drawn(bar: &TrimBar) -> String {
        let mut grid = Grid::new(bar.width, 1);
        bar.draw(&mut grid, 0, 0);
        grid.row_text(0)
    }

    #[test]
    fn shows_the_kept_part_between_handles() {
        assert_eq!(
            drawn(&TrimBar::new(20, state(0, 100, 0))),
            "[------------------]"
        );
        assert_eq!(
            drawn(&TrimBar::new(20, state(20, 80, 50))),
            "....[=====|----]...."
        );
        assert_eq!(
            drawn(&TrimBar::new(10, state(0, 100, 100))),
            "[========]",
            "playhead at the end"
        );
    }

    #[test]
    fn shows_the_playhead_in_the_cut_parts() {
        assert_eq!(
            drawn(&TrimBar::new(20, state(20, 80, 5))),
            ".|..[----------]...."
        );
        assert_eq!(
            drawn(&TrimBar::new(20, state(20, 80, 90))),
            "....[==========]..|."
        );
    }

    #[test]
    fn shows_each_section_between_its_handles() {
        assert_eq!(
            drawn(&TrimBar::new(
                20,
                sections(&[(0, 20), (40, 60), (90, 100)], 50)
            )),
            "[==]....[=|]......[]"
        );
        assert_eq!(
            drawn(&TrimBar::new(20, sections(&[(10, 20), (20, 30)], 70))),
            "..[][]........|.....",
            "touching sections"
        );
    }

    #[test]
    fn handles_never_share_a_cell() {
        assert_eq!(drawn(&TrimBar::new(10, state(50, 51, 50))), ".....[]...");
        assert_eq!(drawn(&TrimBar::new(10, state(99, 100, 99))), "........[]");
        assert_eq!(
            drawn(&TrimBar::new(
                10,
                sections(&[(10, 11), (12, 13), (14, 15)], 0)
            )),
            "|[][][]...",
            "short sections close to each other are pushed apart"
        );
        assert_eq!(
            drawn(&TrimBar::new(
                10,
                sections(&[(90, 92), (94, 96), (97, 98)], 0)
            )),
            "|...[][][]",
            "and kept on the bar"
        );
    }

    #[test]
    fn highlights_the_grabbed_handle() {
        let bar = TrimBar::new(
            10,
            BarState {
                highlight: Some(BarTarget::End(0)),
                ..state(0, 100, 0)
            },
        );
        let mut grid = Grid::new(10, 1);
        bar.draw(&mut grid, 0, 0);
        assert_eq!(grid.cell(9, 0).unwrap().style, Style::HIGHLIGHT);
        assert_eq!(grid.cell(0, 0).unwrap().style, Style::ACCENT);
    }

    #[test]
    fn maps_positions_to_times() {
        let bar = TrimBar::new(20, state(0, 100, 0));
        assert_eq!(bar.time_at(0.0), Duration::ZERO);
        assert_eq!(bar.time_at(5.0), secs(25));
        assert_eq!(bar.time_at(-3.0), Duration::ZERO, "left of the bar");
        assert_eq!(bar.time_at(25.0), secs(100), "right of the bar");
    }

    #[test]
    fn presses_grab_the_closest_handle() {
        let bar = TrimBar::new(20, state(20, 80, 50)); // handles on cells 4 and 15
        assert_eq!(bar.target_at(4.5), BarTarget::Start(0));
        assert_eq!(bar.target_at(3.2), BarTarget::Start(0));
        assert_eq!(bar.target_at(15.9), BarTarget::End(0));
        assert_eq!(bar.target_at(10.0), BarTarget::Playhead);
        assert_eq!(bar.target_at(0.5), BarTarget::Playhead);

        let close = TrimBar::new(20, state(50, 55, 50)); // handles on cells 10 and 11
        assert_eq!(close.target_at(10.4), BarTarget::Start(0));
        assert_eq!(close.target_at(11.6), BarTarget::End(0));
        assert_eq!(close.target_at(11.0), BarTarget::End(0), "on the edge");

        // Two sections: handles on cells 2, 5 and 6, 9.
        let two = TrimBar::new(20, sections(&[(10, 30), (30, 50)], 0));
        assert_eq!(two.target_at(5.5), BarTarget::End(0));
        assert_eq!(two.target_at(6.0), BarTarget::Start(1));
        assert_eq!(two.target_at(9.2), BarTarget::End(1));
        assert_eq!(two.target_at(2.0), BarTarget::Start(0));
    }

    #[test]
    fn empty_videos_do_not_break_the_bar() {
        let bar = TrimBar::new(
            5,
            BarState {
                duration: Duration::ZERO,
                ..state(0, 0, 0)
            },
        );
        assert_eq!(drawn(&bar), "[---]");
        assert_eq!(bar.time_at(2.0), Duration::ZERO);
    }
}
