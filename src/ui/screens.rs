//! What each screen shows, drawn as text into a [`Grid`]. Nothing is painted
//! here, so every screen can be checked as plain text in tests.

use std::path::Path;
use std::time::Duration;

use chrono::Local;

use super::commands::{self, Command};
use super::export_dialog::ExportCommand;
use super::grid::{CellRect, Grid, Style, ellipsize_end, ellipsize_start, wrap};
use super::layout::{Button, Layout, editor_buttons};
use super::noise;
use super::trim_bar::{BarState, TrimBar};
use crate::editor::{BarTarget, Notice};
use crate::media::{DateSource, MediaInfo, RecordingDate};
use crate::project::{Clip, ClipEdit, Media, Project};
use crate::timecode::{format_clock, format_compact};

const APP_NAME: &str = "ARCHIVE VIDEO EDITOR";

const BANNER: [&str; 3] = [
    ".-------------------------------------------------.",
    "|o|  A R C H I V E   V I D E O   E D I T O R  |o|",
    "'-------------------------------------------------'",
];

/// The interactive parts of a drawn screen.
#[derive(Debug, Clone, Default)]
pub struct Hotspots {
    pub buttons: Vec<Button>,
    /// The trim bar: where it is, and how it maps positions to times.
    pub bar: Option<(CellRect, TrimBar)>,
    /// Where the video picture goes.
    pub video: Option<CellRect>,
}

impl Hotspots {
    /// The button at a position given in cells (fractions included).
    pub fn button_at(&self, col: f32, row: f32) -> Option<&Button> {
        if col < 0.0 || row < 0.0 {
            return None;
        }
        self.buttons
            .iter()
            .find(|button| button.rect.contains(col as usize, row as usize))
    }
}

/// The sound output (said on the video frame when there is none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    Unavailable,
    Muted,
    On,
}

/// Everything the editor screen shows.
pub struct EditorView<'a> {
    pub project: &'a Project,
    pub index: usize,
    /// The current clip's edit as shown (with a trim point being dragged).
    pub edit: Option<&'a ClipEdit>,
    pub playhead: Duration,
    pub playing: bool,
    /// The part of the trim bar under the pointer or being dragged.
    pub highlight: Option<BarTarget>,
    pub sound: Sound,
    pub notice: Option<&'a Notice>,
    pub help: bool,
    /// The current clip's picture is ready to be shown.
    pub has_picture: bool,
    /// The picture of noise shown until then (see [`noise::fill`]).
    pub noise_seed: u64,
    pub settings_path: Option<&'a Path>,
    /// While the project's videos are still being read: how many are read,
    /// of how many.
    pub reading: Option<(usize, usize)>,
    /// How far the arrow keys jump.
    pub jump: Duration,
}

pub fn editor(grid: &mut Grid, layout: &Layout, view: &EditorView) -> Hotspots {
    let clip = view.project.clip(view.index);
    let mut buttons = title_bar(grid, layout, view);
    draw_frame(grid, layout, view, clip);
    if view.help {
        draw_help(grid, layout.video, view.settings_path);
    } else {
        draw_video_message(grid, layout.video, view, clip);
    }
    draw_times(grid, layout, view, clip);
    let bar = draw_bar(grid, layout, view, clip);
    let excluded = clip.is_some_and(|clip| clip.edit.excluded);
    for button in editor_buttons(layout, view.playing, excluded) {
        button.draw(grid);
        buttons.push(button);
    }
    Hotspots {
        buttons,
        bar,
        video: Some(layout.video),
    }
}

/// The screen shown when no project is open.
pub fn welcome(grid: &mut Grid, settings_path: Option<&Path>, notice: Option<&Notice>) -> Hotspots {
    let (cols, rows) = (grid.cols(), grid.rows());
    let top = rows.saturating_sub(13) / 2;
    for (i, line) in BANNER.iter().enumerate() {
        grid.text_centered(0, cols, top + i, line, Style::ACCENT);
    }
    let text = [
        "Plays the videos of a folder, oldest first, one after the other.",
        "Trim them or exclude them: your choices are saved in a small text",
        "file (.ave) next to the videos, which are never modified.",
    ];
    for (i, line) in text.iter().enumerate() {
        grid.text_centered(0, cols, top + 4 + i, line, Style::TEXT);
    }
    let hint = "   press enter, or drop a folder on this window";
    let width = "OPEN A FOLDER".len() + 4 + hint.len();
    let button = Button::new(
        cols.saturating_sub(width) / 2,
        top + 9,
        "OPEN A FOLDER",
        Command::Open,
    );
    button.draw_focused(grid);
    grid.text(button.rect.right(), button.rect.row, hint, Style::DIM);
    if let Some(path) = settings_path {
        let line = format!("colors and font size: {}", path.display());
        grid.text_centered(
            0,
            cols,
            top + 12,
            &ellipsize_start(&line, cols.saturating_sub(4)),
            Style::DIM,
        );
    }
    draw_footer(grid, rows.saturating_sub(1), notice);
    Hotspots {
        buttons: vec![button],
        ..Hotspots::default()
    }
}

/// The screen shown while a project opens.
pub fn loading(grid: &mut Grid, name: &str, done: usize, total: usize) -> Hotspots {
    let (cols, rows) = (grid.cols(), grid.rows());
    let middle = rows / 2;
    grid.text_centered(
        0,
        cols,
        middle.saturating_sub(2),
        &format!("OPENING {name}"),
        Style::ACCENT,
    );
    let cancel = Button::new(
        cols.saturating_sub("CANCEL".len() + 4) / 2,
        middle + 5,
        "CANCEL",
        Command::CancelOpening,
    );
    cancel.draw(grid);
    let hotspots = Hotspots {
        buttons: vec![cancel],
        ..Hotspots::default()
    };
    if total == 0 {
        grid.text_centered(0, cols, middle, "reading the folder...", Style::DIM);
        return hotspots;
    }
    let width = cols.saturating_sub(20).min(60);
    let inner = width.saturating_sub(2);
    let filled = inner * done.min(total) / total;
    let mut col = cols.saturating_sub(width) / 2;
    col = grid.text(col, middle, "[", Style::DIM);
    col = grid.text(col, middle, &"#".repeat(filled), Style::TEXT);
    col = grid.text(col, middle, &".".repeat(inner - filled), Style::DIM);
    grid.text(col, middle, "]", Style::DIM);
    grid.text_centered(
        0,
        cols,
        middle + 2,
        &format!("reading videos: {done} / {total}"),
        Style::DIM,
    );
    hotspots
}

/// The screen shown when a project could not be opened (or ffmpeg is missing).
pub fn failed(
    grid: &mut Grid,
    title: &str,
    message: &str,
    can_open: bool,
    notice: Option<&Notice>,
) -> Hotspots {
    let (cols, rows) = (grid.cols(), grid.rows());
    let lines = wrap(message, cols.min(90).saturating_sub(8));
    let top = rows.saturating_sub(lines.len() + 5) / 2;
    grid.text_centered(0, cols, top, title, Style::ALERT);
    let width = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let col = cols.saturating_sub(width) / 2;
    for (i, line) in lines.iter().enumerate() {
        grid.text(col, top + 2 + i, line, Style::TEXT);
    }
    let mut hotspots = Hotspots::default();
    if can_open {
        let label = "OPEN A FOLDER";
        let button = Button::new(
            cols.saturating_sub(label.len() + 4) / 2,
            top + lines.len() + 4,
            label,
            Command::Open,
        );
        button.draw_focused(grid); // enter presses it
        hotspots.buttons.push(button);
    }
    draw_footer(grid, rows.saturating_sub(1), notice);
    hotspots
}

/// The screen shown when the window is too small for the others.
pub fn too_small(grid: &mut Grid) {
    let (cols, rows) = (grid.cols(), grid.rows());
    grid.text_centered(0, cols, rows / 2, "make the window bigger", Style::DIM);
}

/// The app's and the project's names, numbers about the project, and the
/// export and open buttons.
fn title_bar(grid: &mut Grid, layout: &Layout, view: &EditorView) -> Vec<Button> {
    let row = layout.title;
    let project = view.project;
    let mut buttons = vec![Button::ending_at(
        layout.cols - 1,
        row,
        "OPEN",
        Command::Open,
    )];
    if !project.is_empty() {
        // Not until every video is read.
        let export = Command::Export(ExportCommand::Open);
        buttons.push(
            Button::ending_at(buttons[0].rect.col - 1, row, "EXPORT", export)
                .disabled_if(project.is_reading()),
        );
    }
    for button in &buttons {
        button.draw(grid);
    }
    let right = buttons
        .iter()
        .map(|button| button.rect.col)
        .min()
        .unwrap_or(0);
    let name_col = 1 + APP_NAME.len() + " :: ".len();
    // The longest numbers that leave room for a bit of the project's name.
    let stats = if project.is_empty() {
        vec!["no videos".to_string()]
    } else {
        let (clip, clips) = (view.index + 1, project.len());
        let length = format_hms(project.playable_duration());
        vec![
            format!(
                "clip {clip}/{clips} :: {} included :: {length}",
                project.playable_count()
            ),
            format!("{clip}/{clips} :: {length}"),
            format!("{clip}/{clips}"),
        ]
    };
    let reading = view.reading.map(|(done, total)| reading_label(done, total));
    let reading_width = reading.as_ref().map_or(0, |text| text.chars().count() + 2);
    let fits =
        |text: &&String| name_col + 8 + 2 + reading_width + text.chars().count() + 2 <= right;
    let stats = stats
        .iter()
        .find(fits)
        .or(stats.last())
        .cloned()
        .unwrap_or_default();
    let mut stats_col = grid.text_right(right.saturating_sub(2), row, &stats, Style::DIM);
    if let Some(reading) = reading {
        stats_col = grid.text_right(stats_col.saturating_sub(2), row, &reading, Style::ACCENT);
    }
    let mut col = grid.text(1, row, APP_NAME, Style::ACCENT);
    col = grid.text(col, row, " :: ", Style::DIM);
    let room = stats_col.saturating_sub(col + 2);
    grid.text(col, row, &ellipsize_end(&project.name(), room), Style::TEXT);
    buttons
}

/// The little loader shown while the videos are read: `reading [###...] 12/42`.
fn reading_label(done: usize, total: usize) -> String {
    const WIDTH: usize = 8;
    let filled = (WIDTH * done.min(total))
        .checked_div(total)
        .unwrap_or(WIDTH);
    format!(
        "reading [{}{}] {done}/{total}",
        "#".repeat(filled),
        ".".repeat(WIDTH - filled)
    )
}

/// The edges above and below the video, labeled with the clip's file (and
/// which read of it), date, state and format, and the last message for the
/// user.
fn draw_frame(grid: &mut Grid, layout: &Layout, view: &EditorView, clip: Option<&Clip>) {
    let frame = layout.frame;
    for row in [frame.row, frame.bottom() - 1] {
        grid.fill(
            CellRect::new(frame.col, row, frame.cols, 1),
            '-',
            Style::DIM,
        );
    }
    let (top, bottom, right) = (frame.row, frame.bottom() - 1, frame.right() - 2);
    let mut format_col = right;
    let mut col = 2;
    if let Some(clip) = clip {
        let date_col = clip.date.map_or(right, |date| {
            label_right(grid, right, top, &date_label(&date), Style::TEXT)
        });
        let name = match view.project.read_number(view.index) {
            Some((number, total)) => format!("{} ({number}/{total})", clip.key),
            None => clip.key.clone(),
        };
        label_left(grid, 2, top, &name, date_col.saturating_sub(1), Style::TEXT);
        format_col = clip.info().map_or(right, |info| {
            label_right(grid, right, bottom, &format_label(info), Style::DIM)
        });
    }
    let limit = format_col.saturating_sub(1);
    if let Some(state) = state_label(clip, view.sound) {
        col = label_left(grid, col, bottom, &state, limit, Style::ALERT) + 1;
    }
    if let Some(notice) = view.notice {
        let style = if notice.is_error {
            Style::ALERT
        } else {
            Style::TEXT
        };
        let room = limit.saturating_sub(col + 4);
        if room > 0 {
            let col = grid.text(col, bottom, "[ ", Style::DIM);
            let col = grid.text(col, bottom, &ellipsize_end(&notice.text, room), style);
            grid.text(col, bottom, " ]", Style::DIM);
        }
    }
}

/// Writes `[ text ]` ending just before column `right`; returns its first column.
fn label_right(grid: &mut Grid, right: usize, row: usize, text: &str, style: Style) -> usize {
    let col = grid.text_right(right, row, " ]", Style::DIM);
    let col = grid.text_right(col, row, text, style);
    grid.text_right(col, row, "[ ", Style::DIM)
}

/// Writes `[ text ]` from `col`, shortening the text's start to end before
/// `limit`; returns the column after it.
fn label_left(
    grid: &mut Grid,
    col: usize,
    row: usize,
    text: &str,
    limit: usize,
    style: Style,
) -> usize {
    let room = limit.saturating_sub(col + 4);
    if room == 0 {
        return col;
    }
    let col = grid.text(col, row, "[ ", Style::DIM);
    let col = grid.text(col, row, &ellipsize_start(text, room), style);
    grid.text(col, row, " ]", Style::DIM)
}

fn date_label(date: &RecordingDate) -> String {
    let text = date
        .time
        .with_timezone(&Local)
        .format("%Y-%m-%d %H:%M")
        .to_string();
    match date.source {
        DateSource::Metadata => text,
        DateSource::FileModified => format!("{text} (file date)"),
    }
}

fn format_label(info: &MediaInfo) -> String {
    let video = &info.video;
    // Interlacing is not shown: most files do not say (their field order is "unknown").
    let mut text = format!(
        "{} {}x{} {}fps",
        video.codec,
        video.width,
        video.height,
        fps_label(video.frame_rate.as_f64())
    );
    if !info.has_audio {
        text.push_str(" no sound");
    }
    text
}

/// `25`, `29.97`, `23.98`.
pub(super) fn fps_label(fps: f64) -> String {
    let rounded = (fps * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < 0.005 {
        format!("{}", rounded.round())
    } else {
        format!("{rounded:.2}")
    }
}

fn state_label(clip: Option<&Clip>, sound: Sound) -> Option<String> {
    let mut states = Vec::new();
    if let Some(clip) = clip {
        match clip.media {
            Media::Pending => states.push("READING"),
            Media::Missing => states.push("MISSING"),
            Media::Unreadable(_) => states.push("UNREADABLE"),
            Media::Ready(_) => {}
        }
        if clip.edit.excluded {
            states.push("EXCLUDED");
        }
    }
    match sound {
        Sound::Unavailable => states.push("NO SOUND OUTPUT"),
        Sound::Muted => states.push("MUTED"),
        Sound::On => {}
    }
    (!states.is_empty()).then(|| states.join(" :: "))
}

/// What the video area says when there is no picture to show.
fn draw_video_message(grid: &mut Grid, area: CellRect, view: &EditorView, clip: Option<&Clip>) {
    let cmd = commands::command_key_name();
    let lines: Vec<(String, Style)> = match clip.map(|clip| (clip, &clip.media)) {
        None => vec![
            ("NO VIDEOS IN THIS FOLDER".into(), Style::ALERT),
            (String::new(), Style::TEXT),
            (
                view.project.location().root.display().to_string(),
                Style::DIM,
            ),
            (String::new(), Style::TEXT),
            (
                format!("Copy videos into it, then press {cmd}+r to look again."),
                Style::TEXT,
            ),
        ],
        Some((clip, Media::Missing)) => vec![
            ("THIS VIDEO IS MISSING".into(), Style::ALERT),
            (String::new(), Style::TEXT),
            (
                "The project file lists it, but there is no such file:".into(),
                Style::TEXT,
            ),
            (clip.path.display().to_string(), Style::DIM),
            (String::new(), Style::TEXT),
            (
                format!("Its line is kept. Put the file back, then press {cmd}+r."),
                Style::TEXT,
            ),
        ],
        Some((clip, Media::Unreadable(reason))) => vec![
            ("THIS VIDEO CANNOT BE READ".into(), Style::ALERT),
            (String::new(), Style::TEXT),
            (reason.clone(), Style::TEXT),
            (String::new(), Style::TEXT),
            (clip.path.display().to_string(), Style::DIM),
        ],
        Some((_, Media::Pending)) => {
            noise::fill(grid, area, view.noise_seed);
            let row = area.row + area.rows / 2;
            grid.text_centered(
                area.col,
                area.cols,
                row,
                "  reading this video...  ",
                Style::TEXT,
            );
            Vec::new()
        }
        Some((_, Media::Ready(_))) => {
            if !view.has_picture {
                noise::fill(grid, area, view.noise_seed); // between two videos
            }
            Vec::new()
        }
    };
    draw_centered_block(grid, area, &lines);
}

/// Wraps and centers lines in `area`, cutting what does not fit.
fn draw_centered_block(grid: &mut Grid, area: CellRect, lines: &[(String, Style)]) {
    let width = area.cols.saturating_sub(4);
    let wrapped: Vec<(String, Style)> = lines
        .iter()
        .flat_map(|(text, style)| wrap(text, width).into_iter().map(|line| (line, *style)))
        .collect();
    let top = area.row + area.rows.saturating_sub(wrapped.len()) / 2;
    for (i, (line, style)) in wrapped.iter().take(area.rows).enumerate() {
        grid.text_centered(area.col, area.cols, top + i, line, *style);
    }
}

/// Every key, in the video area.
fn draw_help(grid: &mut Grid, area: CellRect, settings_path: Option<&Path>) {
    let mut lines: Vec<(String, String)> = vec![("KEYS".into(), String::new())];
    lines.extend(
        commands::help_lines()
            .into_iter()
            .map(|(keys, text)| (keys, text.to_string())),
    );
    lines.push((String::new(), String::new()));
    lines.push(("MOUSE".into(), String::new()));
    for (keys, text) in [
        ("drag [ or ]", "move the start or the end of the clip"),
        ("click the bar", "go there"),
        ("double-click", "fullscreen"),
    ] {
        lines.push((keys.into(), text.into()));
    }
    if let Some(path) = settings_path {
        lines.push((String::new(), String::new()));
        lines.push(("SETTINGS".into(), String::new()));
        lines.push(("colors, font".into(), path.display().to_string()));
    }
    let keys_width = lines
        .iter()
        .map(|(keys, _)| keys.chars().count())
        .max()
        .unwrap_or(0)
        + 3;
    let text_width = lines
        .iter()
        .map(|(_, text)| text.chars().count())
        .max()
        .unwrap_or(0);
    let width = (keys_width + text_width).min(area.cols.saturating_sub(4));
    let col = area.col + area.cols.saturating_sub(width) / 2;
    let top = area.row + area.rows.saturating_sub(lines.len()) / 2;
    for (i, (keys, text)) in lines.iter().take(area.rows).enumerate() {
        let row = top + i;
        let is_heading = text.is_empty();
        grid.text(
            col,
            row,
            keys,
            if is_heading {
                Style::ALERT
            } else {
                Style::ACCENT
            },
        );
        let room = width.saturating_sub(keys_width);
        grid.text(
            col + keys_width,
            row,
            &ellipsize_start(text, room),
            Style::TEXT,
        );
    }
}

/// Start and end of the clip (of its first and last sections), how long it
/// plays, and in how many sections; the jump size, the playhead and the
/// length of the video. What does not fit is left out, the number of
/// sections first.
fn draw_times(grid: &mut Grid, layout: &Layout, view: &EditorView, clip: Option<&Clip>) {
    let Some(clip) = clip else { return };
    let row = layout.times;
    let edit = view.edit.unwrap_or(&clip.edit);
    let style_of = |target| {
        if view.highlight == Some(target) {
            Style::ACCENT
        } else {
            Style::TEXT
        }
    };
    let Some(duration) = clip.duration() else {
        // Not readable: show what the project file says.
        let start = edit
            .sections
            .first()
            .map_or(Duration::ZERO, |first| first.start);
        let end = edit
            .sections
            .last()
            .and_then(|last| last.end)
            .map_or_else(|| "end".to_string(), format_clock);
        let col = field(grid, 1, row, "in ", &format_clock(start), Style::TEXT);
        field(grid, col + 3, row, "out ", &end, Style::TEXT);
        return;
    };
    let parts = edit.parts(duration);
    let (start, end) = edit.span(duration);
    let last = parts.len().saturating_sub(1);
    let mut col = field(
        grid,
        1,
        row,
        "in ",
        &format_clock(start),
        style_of(BarTarget::Start(0)),
    );
    col = field(
        grid,
        col + 3,
        row,
        "out ",
        &format_clock(end),
        style_of(BarTarget::End(last)),
    );
    let kept: Duration = parts.iter().map(|(from, to)| *to - *from).sum();
    col = field(
        grid,
        col + 3,
        row,
        "kept ",
        &format_clock(kept),
        Style::TEXT,
    );
    let mut right = grid.text_right(layout.cols - 1, row, &format_clock(duration), Style::DIM);
    right = grid.text_right(right, row, " / ", Style::DIM);
    right = grid.text_right(
        right,
        row,
        &format_clock(view.playhead),
        style_of(BarTarget::Playhead),
    );
    // Optional fields, three spaces apart from the others.
    let fits = |text: &str, right: usize| col + 3 + text.chars().count() + 3 <= right;
    let jump = format_compact(view.jump);
    if fits(&format!("jump {jump}"), right) {
        right -= 3 + "jump ".len() + jump.len();
        field(grid, right, row, "jump ", &jump, Style::TEXT);
    }
    let sections = format!("{} sections", parts.len());
    if parts.len() > 1 && fits(&sections, right) {
        grid.text(col + 3, row, &sections, Style::DIM);
    }
}

/// Writes a dim name and its value; returns the column after them.
fn field(grid: &mut Grid, col: usize, row: usize, name: &str, value: &str, style: Style) -> usize {
    let col = grid.text(col, row, name, Style::DIM);
    grid.text(col, row, value, style)
}

fn draw_bar(
    grid: &mut Grid,
    layout: &Layout,
    view: &EditorView,
    clip: Option<&Clip>,
) -> Option<(CellRect, TrimBar)> {
    let rect = layout.bar;
    let Some((clip, duration)) = clip.and_then(|clip| Some((clip, clip.duration()?))) else {
        grid.fill(rect, '.', Style::DIM);
        return None;
    };
    let state = BarState {
        duration,
        sections: view.edit.unwrap_or(&clip.edit).parts(duration),
        playhead: view.playhead,
        highlight: view.highlight,
    };
    let bar = TrimBar::new(rect.cols, state);
    bar.draw(grid, rect.col, rect.row);
    Some((rect, bar))
}

/// The last message for the user, on the last row (screens other than the
/// editor's, which says it on the video frame).
fn draw_footer(grid: &mut Grid, row: usize, notice: Option<&Notice>) {
    let Some(notice) = notice else { return };
    let style = if notice.is_error {
        Style::ALERT
    } else {
        Style::TEXT
    };
    let room = grid.cols().saturating_sub(2);
    grid.text(1, row, &ellipsize_end(&notice.text, room), style);
}

/// `1:02:03`, or `2:03` under an hour.
pub(super) fn format_hms(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::{clip, edit, project, secs};

    fn text(grid: &Grid) -> String {
        (0..grid.rows())
            .map(|row| grid.row_text(row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn view(project: &Project) -> EditorView<'_> {
        EditorView {
            project,
            index: 0,
            edit: project.clip(0).map(|clip| &clip.edit),
            playhead: Duration::ZERO,
            playing: false,
            highlight: None,
            sound: Sound::On,
            notice: None,
            help: false,
            has_picture: true,
            noise_seed: 0,
            settings_path: None,
            reading: None,
            jump: commands::DEFAULT_JUMP,
        }
    }

    fn draw(view: &EditorView) -> (Grid, Hotspots) {
        let layout = Layout::new(80, 20).unwrap();
        let mut grid = Grid::new(80, 20);
        let hotspots = editor(&mut grid, &layout, view);
        (grid, hotspots)
    }

    fn sample() -> Project {
        let mut excluded = clip("b/2.mp4", 4.0, 2);
        excluded.edit.excluded = true;
        project(vec![
            clip("a/1.mp4", 65.0, 1),
            excluded,
            clip("3.mp4", 10.0, 3),
        ])
    }

    #[test]
    fn editor_shows_the_clip_and_its_trim() {
        let project = sample();
        let (grid, hotspots) = draw(&view(&project));
        assert!(
            grid.row_text(0)
                .starts_with(" ARCHIVE VIDEO EDITOR :: project")
        );
        assert!(
            grid.row_text(0)
                .ends_with("1/3 :: 1:15  [ EXPORT ] [ OPEN ]"),
            "short numbers on a small screen: {}",
            grid.row_text(0)
        );
        let mut wide = Grid::new(120, 20);
        editor(&mut wide, &Layout::new(120, 20).unwrap(), &view(&project));
        assert!(
            wide.row_text(0)
                .ends_with("clip 1/3 :: 2 included :: 1:15  [ EXPORT ] [ OPEN ]"),
            "{}",
            wide.row_text(0)
        );
        assert!(
            grid.row_text(1).starts_with("--[ a/1.mp4 ]---"),
            "{}",
            grid.row_text(1)
        );
        assert!(
            grid.row_text(16).ends_with("[ h264 640x480 25fps ]--"),
            "{}",
            grid.row_text(16)
        );
        let times = format!(
            " in 00:00.00   out 01:05.00   kept 01:05.00{}jump 4s   00:00.00 / 01:05.00",
            " ".repeat(7)
        );
        assert_eq!(grid.row_text(17), times);
        assert!(grid.row_text(18).starts_with(" [-----"));
        assert!(
            grid.row_text(19).contains("[ >  PLAY  ]")
                && grid.row_text(19).contains("[ x EXCLUDE ]"),
            "the buttons are on the last row"
        );
        assert_eq!(hotspots.buttons.len(), 8);
        assert!(
            hotspots
                .buttons
                .iter()
                .any(|button| button.command == Command::Export(ExportCommand::Open))
        );
        assert_eq!(hotspots.video, Some(CellRect::new(0, 2, 80, 14)));
        assert!(
            (2..16).all(|row| grid.row_text(row).trim().is_empty()),
            "no lines beside the video"
        );
        assert!(
            !grid.row_text(1).contains('+') && !grid.row_text(16).contains('+'),
            "edges without corners"
        );
        assert_eq!(hotspots.bar.unwrap().0, CellRect::new(1, 18, 78, 1));
        assert!(!text(&grid).contains("loading"));
    }

    #[test]
    fn excluded_clips_say_so() {
        let project = sample();
        let (grid, _) = draw(&EditorView {
            index: 1,
            edit: Some(&project.clips()[1].edit),
            ..view(&project)
        });
        assert!(grid.row_text(16).starts_with("--[ EXCLUDED ]"));
        assert!(grid.row_text(19).contains("[ + INCLUDE ]"));
    }

    #[test]
    fn missing_and_unreadable_clips_explain_themselves() {
        let mut missing = clip("gone.mp4", 1.0, 1);
        missing.media = Media::Missing;
        let mut broken = clip("broken.mp4", 1.0, 2);
        broken.media = Media::Unreadable("moov atom not found".into());
        let project = project(vec![missing, broken]);

        let (grid, hotspots) = draw(&view(&project));
        assert!(text(&grid).contains("THIS VIDEO IS MISSING"));
        assert!(grid.row_text(16).starts_with("--[ MISSING ]"));
        assert!(hotspots.bar.is_none(), "nothing to trim");

        let (grid, _) = draw(&EditorView {
            index: 1,
            ..view(&project)
        });
        assert!(text(&grid).contains("THIS VIDEO CANNOT BE READ"));
        assert!(text(&grid).contains("moov atom not found"));
    }

    #[test]
    fn shows_noise_until_the_picture_is_there() {
        let project = sample();
        let (with_picture, _) = draw(&view(&project));
        let (waiting, _) = draw(&EditorView {
            has_picture: false,
            ..view(&project)
        });
        let video = Layout::new(80, 20).unwrap().video;
        let area = |grid: &Grid| -> Vec<String> {
            (video.row..video.bottom())
                .map(|row| grid.row_text(row))
                .collect()
        };
        assert!(
            area(&with_picture)
                .iter()
                .all(|line| line.trim_matches('|').trim().is_empty())
        );
        let noise = area(&waiting).concat();
        assert!(noise.chars().filter(|ch| *ch != ' ' && *ch != '|').count() > 300);
        assert!(
            !noise.chars().any(char::is_alphanumeric),
            "no text: {noise}"
        );
        assert_eq!(
            with_picture.row_text(video.bottom()),
            waiting.row_text(video.bottom()),
            "the frame stays"
        );
    }

    #[test]
    fn empty_projects_say_what_to_do() {
        let project = project(Vec::new());
        let (grid, hotspots) = draw(&view(&project));
        assert!(text(&grid).contains("NO VIDEOS IN THIS FOLDER"));
        assert!(grid.row_text(0).contains("no videos"));
        assert!(hotspots.bar.is_none());
    }

    #[test]
    fn the_dragged_trim_point_is_shown() {
        let project = sample();
        let draft = edit(&[(11.0, None)]);
        let view = EditorView {
            edit: Some(&draft),
            highlight: Some(BarTarget::Start(0)),
            playhead: secs(11.0),
            ..view(&project)
        };
        let (grid, _) = draw(&view);
        assert!(
            grid.row_text(17)
                .starts_with(" in 00:11.00   out 01:05.00   kept 00:54.00")
        );
        // 11 s of 65 s on a bar of 78 cells: the start handle is on its 14th cell.
        assert!(
            grid.row_text(18)
                .starts_with(&format!(" {}[", ".".repeat(13))),
            "{}",
            grid.row_text(18)
        );
        assert_eq!(grid.cell(14, 18).unwrap().style, Style::HIGHLIGHT);
        assert_eq!(
            grid.cell(4, 17).unwrap().style,
            Style::ACCENT,
            "start time highlighted"
        );
    }

    #[test]
    fn shows_every_section_and_the_jump_size() {
        let mut project = sample();
        project.set_edit(
            0,
            edit(&[(5.0, Some(15.0)), (30.0, Some(40.0)), (60.0, None)]),
        );
        let wide = |view: &EditorView| {
            let mut grid = Grid::new(120, 20);
            editor(&mut grid, &Layout::new(120, 20).unwrap(), view);
            grid
        };
        let grid = wide(&EditorView {
            jump: Duration::from_millis(500),
            playhead: secs(35.0),
            ..view(&project)
        });
        let times = grid.row_text(17);
        assert!(
            times.starts_with(" in 00:05.00   out 01:05.00   kept 00:25.00   3 sections   "),
            "{times}"
        );
        assert!(
            times.ends_with("   jump 0.5s   00:35.00 / 01:05.00"),
            "{times}"
        );
        // 65 s on 118 cells: the handles on cells 9, 27, 54, 72, 108 and 117.
        let bar = grid.row_text(18);
        assert_eq!(&bar[10..11], "[", "{bar}");
        assert_eq!(&bar[28..29], "]", "{bar}");
        assert_eq!(&bar[29..30], ".", "cut between the sections: {bar}");
        assert_eq!(bar.matches('[').count(), 3, "{bar}");
        assert_eq!(bar.matches(']').count(), 3, "{bar}");
        // On a small screen, the jump size stays.
        let (grid, _) = draw(&view(&project));
        let times = grid.row_text(17);
        assert!(!times.contains("sections"), "{times}");
        assert!(times.contains(" jump 4s   00:00.00 / 01:05.00"), "{times}");
    }

    #[test]
    fn messages_and_sound_go_on_the_frame() {
        let project = sample();
        let notice = Notice {
            text: "Could not save".into(),
            is_error: true,
        };
        let (grid, _) = draw(&EditorView {
            notice: Some(&notice),
            sound: Sound::Muted,
            ..view(&project)
        });
        let edge = grid.row_text(16);
        assert!(
            edge.starts_with("--[ MUTED ]-[ Could not save ]---"),
            "{edge}"
        );
        assert!(edge.ends_with("[ h264 640x480 25fps ]--"), "{edge}");
        assert_eq!(grid.cell(15, 16).unwrap().style, Style::ALERT);

        let (grid, _) = draw(&EditorView {
            notice: Some(&Notice {
                text: "x".repeat(200),
                is_error: false,
            }),
            ..view(&project)
        });
        assert!(
            grid.row_text(16)
                .ends_with("x... ]-[ h264 640x480 25fps ]--"),
            "long messages are cut before the format: {}",
            grid.row_text(16)
        );
    }

    #[test]
    fn several_reads_of_a_video_are_numbered() {
        let mut project = sample();
        project.duplicate(0);
        let (grid, _) = draw(&EditorView {
            index: 1,
            ..view(&project)
        });
        assert!(
            grid.row_text(1).starts_with("--[ a/1.mp4 (2/2) ]---"),
            "{}",
            grid.row_text(1)
        );
    }

    #[test]
    fn shows_a_little_loader_while_videos_are_read() {
        let mut pending = clip("4.mp4", 10.0, 4);
        pending.media = Media::Pending;
        let project = project(vec![clip("1.mp4", 10.0, 1), pending]);
        let (grid, _) = draw(&EditorView {
            reading: Some((3, 12)),
            ..view(&project)
        });
        let title = grid.row_text(0);
        assert!(title.contains("reading [##......] 3/12"), "{title}");
        let (_, hotspots) = draw(&view(&project));
        let export = |hotspots: &Hotspots| {
            hotspots
                .buttons
                .iter()
                .find(|button| button.label == "EXPORT")
                .map(|button| (button.disabled, button.rect))
                .unwrap()
        };
        let (disabled, rect) = export(&hotspots);
        assert!(disabled, "no export while videos are read");
        let (grid, _) = draw(&view(&project));
        let dimmed = (rect.col..rect.right()).all(|col| {
            grid.cell(col, 0)
                .is_some_and(|cell| cell.style == Style::DIM)
        });
        assert!(dimmed, "the whole button is dimmed");
        let read = crate::project::tests::project(vec![clip("1.mp4", 10.0, 1)]);
        let (_, hotspots) = draw(&view(&read));
        assert!(!export(&hotspots).0, "once read, it can export");
        assert!(title.contains(" 1/2 "), "the numbers make room: {title}");

        let (grid, _) = draw(&EditorView {
            index: 1,
            has_picture: false,
            ..view(&project)
        });
        let text = text(&grid);
        assert!(text.contains("reading this video..."), "{text}");
        assert!(text.contains("READING"), "{text}");
        assert!(
            !grid.row_text(0).contains("reading ["),
            "no loader once read"
        );
    }

    #[test]
    fn help_lists_the_keys_and_the_settings_file() {
        let project = sample();
        let path = Path::new("/drive/archive_video_editor.toml");
        let (grid, _) = draw(&EditorView {
            help: true,
            settings_path: Some(path),
            ..view(&project)
        });
        let text = text(&grid);
        assert!(text.contains("KEYS"), "{text}");
        assert!(text.contains("play / pause"));
    }

    #[test]
    fn welcome_offers_to_open_a_folder() {
        let mut grid = Grid::new(80, 24);
        let hotspots = welcome(&mut grid, Some(Path::new("/drive/settings.toml")), None);
        let text = text(&grid);
        assert!(text.contains("A R C H I V E"));
        assert!(text.contains("[ OPEN A FOLDER ]   press enter, or drop a folder on this window"));
        assert!(text.contains("colors and font size: /drive/settings.toml"));
        let button = &hotspots.buttons[0];
        assert_eq!(button.command, Command::Open);
        assert_eq!(
            grid.cell(button.rect.col, button.rect.row).unwrap().style,
            Style::HIGHLIGHT,
            "shown as the button enter presses"
        );
        let (col, row) = (button.rect.col as f32 + 0.5, button.rect.row as f32 + 0.5);
        assert_eq!(
            hotspots.button_at(col, row).map(|button| button.command),
            Some(Command::Open)
        );
        assert!(hotspots.button_at(0.0, 0.0).is_none());
        assert!(hotspots.button_at(-1.0, row).is_none());
    }

    #[test]
    fn loading_shows_progress() {
        let mut grid = Grid::new(80, 20);
        let hotspots = loading(&mut grid, "summer 2003", 15, 60);
        let text = text(&grid);
        assert!(text.contains("OPENING summer 2003"));
        let bar = format!("[{}{}]", "#".repeat(14), ".".repeat(44)); // 15/60 of 58 cells
        assert!(text.contains(&bar), "{text}");
        assert!(text.contains("reading videos: 15 / 60"));
        assert_eq!(grid.row_text(15), format!("{}[ CANCEL ]", " ".repeat(35)));
        assert_eq!(
            hotspots.button_at(37.0, 15.0).map(|button| button.command),
            Some(Command::CancelOpening)
        );
    }

    #[test]
    fn opening_can_be_cancelled_before_videos_are_found() {
        let mut grid = Grid::new(80, 20);
        let hotspots = loading(&mut grid, "summer 2003", 0, 0);
        assert_eq!(hotspots.buttons[0].command, Command::CancelOpening);
    }

    #[test]
    fn failures_explain_and_offer_another_folder() {
        let mut grid = Grid::new(80, 20);
        let message = "cannot open /nowhere: No such file or directory (os error 2)";
        let hotspots = failed(&mut grid, "COULD NOT OPEN THE PROJECT", message, true, None);
        let text = text(&grid);
        assert!(text.contains("COULD NOT OPEN THE PROJECT"));
        assert!(text.contains("No such file or directory"));
        assert_eq!(hotspots.buttons.len(), 1);
        let mut grid = Grid::new(80, 20);
        assert!(
            failed(&mut grid, "FFMPEG WAS NOT FOUND", "...", false, None)
                .buttons
                .is_empty()
        );
    }

    #[test]
    fn tiny_windows_ask_for_room() {
        let mut grid = Grid::new(30, 5);
        too_small(&mut grid);
        assert_eq!(grid.row_text(2), "    make the window bigger");
    }

    #[test]
    fn formats_numbers_for_people() {
        assert_eq!(fps_label(25.0), "25");
        assert_eq!(fps_label(30000.0 / 1001.0), "29.97");
        assert_eq!(fps_label(24000.0 / 1001.0), "23.98");
        assert_eq!(format_hms(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(format_hms(Duration::from_secs(75)), "1:15");
    }
}
