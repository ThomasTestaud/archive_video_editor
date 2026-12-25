//! The editing session: which clip is shown, and what the user's actions do to
//! the project and to playback. Independent of the user interface toolkit.

use std::time::{Duration, Instant};

use crate::loader::ProbedFile;
use crate::playback::{ClipRequest, PlaybackControl, clamp_position};
use crate::project::{Clip, ClipEdit, MIN_CLIP_LENGTH, Media, Project};
use crate::timecode::format_clock;
use crate::util::FileWatch;

/// What a drag on the trim bar moves: the start or the end of a section (by
/// its index), or the playhead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BarTarget {
    Start(usize),
    End(usize),
    Playhead,
}

/// Something the user asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    TogglePlay,
    NextClip,
    PreviousClip,
    /// Excludes the clip from playback, or includes it again.
    ToggleExclude,
    /// Adds another read of the clip's video right after it, to keep another
    /// part of the video (a way to cut it in pieces).
    Duplicate,
    SeekForward(Duration),
    SeekBackward(Duration),
    SeekTo(Duration),
    StepForward,
    StepBackward,
    GoToStart,
    /// Sets a start point at the playhead: the section there (or the next
    /// one) starts at the playhead. After the last section, a new section
    /// starts there.
    MarkStart,
    /// Sets an end point at the playhead: the section there (or the one
    /// before) ends at the playhead. Before the first section, a new section
    /// ends there.
    MarkEnd,
    /// Removes the section at the playhead (never the last one); in a part
    /// that was cut, keeps that part again, joining the sections around it.
    DeleteHere,
    ResetTrim,
    Undo,
    Redo,
    Save,
    /// The pointer was pressed on the trim bar, at `at`, to move `target`.
    /// Trim points then move as much as the pointer does; the playhead
    /// follows the pointer.
    BarPress {
        target: BarTarget,
        at: Duration,
    },
    BarDrag {
        at: Duration,
    },
    BarRelease,
}

/// A message for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub is_error: bool,
}

/// Where to pick up when a project is opened again (after a reload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resume {
    pub key: String,
    /// Which read of the video (from 1), when it is read several times.
    pub read: usize,
    pub at: Duration,
    pub playing: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Drag {
    target: BarTarget,
    /// The clip's edit when the drag started.
    original: ClipEdit,
    /// The edit as the drag would leave it.
    draft: ClipEdit,
    /// Where the pointer was pressed, and where it is now, in the video.
    pressed_at: Duration,
    pointer_at: Duration,
    /// The playhead when the drag started.
    resume_at: Duration,
    was_playing: bool,
}

pub struct Editor {
    project: Project,
    current: usize,
    /// While the user drags on the trim bar. Other actions wait for its end.
    drag: Option<Drag>,
    /// The current clip's video is still being read: whether to play it once
    /// it is.
    play_when_read: bool,
    /// The project files (the folder's, and its sub-folders'), to notice
    /// when another program changes one.
    project_files: Vec<FileWatch>,
    notices: Vec<Notice>,
}

impl Editor {
    /// Opens `project` where `resume` says, or else paused at the start of the
    /// first clip that plays.
    pub fn open(
        project: Project,
        resume: Option<&Resume>,
        player: &mut dyn PlaybackControl,
    ) -> Self {
        let resumed = resume.and_then(|resume| {
            let index = project
                .position_of_read(&resume.key, resume.read)
                .or_else(|| project.position_of(&resume.key))?;
            Some((index, resume))
        });
        let current = resumed
            .map(|(index, _)| index)
            .or_else(|| project.first_playable())
            .unwrap_or(0);
        let project_files = project
            .project_files()
            .into_iter()
            .map(FileWatch::new)
            .collect();
        let mut editor = Self {
            project,
            current,
            drag: None,
            play_when_read: false,
            project_files,
            notices: Vec::new(),
        };
        match resumed {
            Some((_, resume)) => editor.open_current(resume.playing, Some(resume.at), player),
            None => editor.open_current(false, None, player),
        }
        editor
    }

    /// Where to pick up if the project is opened again.
    pub fn resume_point(&self, player: &dyn PlaybackControl) -> Option<Resume> {
        let clip = self.current_clip()?;
        Some(Resume {
            key: clip.key.clone(),
            read: self
                .project
                .read_number(self.current)
                .map_or(1, |(number, _)| number),
            at: player.position(),
            playing: player.is_playing(),
        })
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// The project, with its undo history, to open it again later.
    pub fn into_project(self) -> Project {
        self.project
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn current_clip(&self) -> Option<&Clip> {
        self.project.clip(self.current)
    }

    /// The current clip's edit, including a trim point being dragged.
    pub fn shown_edit(&self) -> Option<&ClipEdit> {
        self.drag
            .as_ref()
            .map(|drag| &drag.draft)
            .or_else(|| self.current_clip().map(|clip| &clip.edit))
    }

    pub fn drag_target(&self) -> Option<BarTarget> {
        self.drag.as_ref().map(|drag| drag.target)
    }

    /// The playhead to show: it follows the pointer while scrubbing.
    pub fn playhead(&self, player: &dyn PlaybackControl) -> Duration {
        match (&self.drag, self.current_video()) {
            (Some(drag), Some((duration, frame))) if drag.target == BarTarget::Playhead => {
                clamp_position(drag.pointer_at, Duration::ZERO, duration, frame)
            }
            _ => player.position(),
        }
    }

    /// Messages for the user since the last call.
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    /// True once each time another program changed a project file.
    pub fn project_file_changed(&mut self, now: Instant) -> bool {
        // Every watch is polled (not just up to the first change), so that
        // each change is reported once.
        let mut changed = false;
        for watch in &mut self.project_files {
            changed |= watch.poll(now);
        }
        changed
    }

    pub fn apply(&mut self, action: Action, player: &mut dyn PlaybackControl) {
        match action {
            _ if self.project.is_empty() => {}
            Action::BarPress { target, at } => {
                self.finish_drag(player); // in case its release was missed
                self.begin_drag(target, at, player);
            }
            Action::BarDrag { at } => self.update_drag(at, player),
            Action::BarRelease => self.finish_drag(player),
            _ if self.drag.is_some() => {} // the trim bar has the pointer
            Action::TogglePlay => self.toggle_play(player),
            Action::NextClip => self.step_clip(true, player),
            Action::PreviousClip => self.step_clip(false, player),
            Action::ToggleExclude => self.toggle_exclude(player),
            Action::Duplicate => self.duplicate(player),
            Action::SeekForward(step) => self.seek(player.position() + step, player),
            Action::SeekBackward(step) => self.seek(player.position().saturating_sub(step), player),
            Action::SeekTo(at) => self.seek(at, player),
            Action::StepForward => self.step_frame(true, player),
            Action::StepBackward => self.step_frame(false, player),
            Action::GoToStart => self.go_to_start(player),
            Action::MarkStart => self.mark(Point::Start, player),
            Action::MarkEnd => self.mark(Point::End, player),
            Action::DeleteHere => self.delete_here(player),
            Action::ResetTrim => self.reset_trim(player),
            Action::Undo => self.undo(player),
            Action::Redo => self.redo(player),
            Action::Save => {
                if self.save() {
                    let file = self.project.location().file.file_name().unwrap_or_default();
                    let text = format!("Saved {}", file.to_string_lossy());
                    self.info(text);
                }
            }
        }
    }

    /// A video of the project was read (while the project opens): its clips
    /// can play, and move to their place in playback order. The current clip
    /// stays shown; if it was waiting for this video, it is loaded (and plays
    /// if playback was going on).
    pub fn video_read(&mut self, file: &ProbedFile, player: &mut dyn PlaybackControl) {
        let waiting = self.current_clip().is_some_and(Clip::is_pending);
        let current = self.current_clip().map(|clip| clip.key.clone());
        let read = current
            .as_ref()
            .and_then(|_| self.project.read_number(self.current))
            .map_or(1, |(number, _)| number);
        if !file.apply(&mut self.project) {
            return;
        }
        if let Some(key) = current
            && let Some(index) = self.project.position_of_read(&key, read)
        {
            self.current = index;
        }
        if waiting && self.current_clip().is_some_and(|clip| clip.key == file.key) {
            let play = self.play_when_read;
            match file.media {
                Media::Ready(_) => self.open_current(play, None, player),
                _ if play => self.play_next(player), // cannot be read: skipped
                _ => self.open_current(false, None, player),
            }
        }
    }

    /// The project is no longer being read (the reading stopped).
    pub fn stop_reading(&mut self, reason: &str, player: &mut dyn PlaybackControl) {
        if self.project.is_reading() {
            self.project.stop_reading(reason);
            self.open_current(false, None, player);
        }
    }

    /// Playback goes on, or will once the current clip's video is read.
    fn wants_to_play(&self, player: &dyn PlaybackControl) -> bool {
        player.is_playing() || self.play_when_read
    }

    /// Playback reached the end of the current clip: go on with the next one.
    pub fn clip_finished(&mut self, player: &mut dyn PlaybackControl) {
        if self.drag.is_none() {
            self.play_next(player);
        }
    }

    fn toggle_play(&mut self, player: &mut dyn PlaybackControl) {
        match self.current_clip() {
            Some(clip) if clip.info().is_some() => player.set_playing(!player.is_playing()),
            Some(clip) if clip.is_pending() => {
                self.play_when_read = !self.play_when_read;
                if self.play_when_read {
                    self.info("This video is being read: it plays as soon as it is");
                }
            }
            Some(_) => self.error("This clip cannot be played"),
            None => {}
        }
    }

    /// Visits every clip, excluded ones included (to review them).
    fn step_clip(&mut self, forward: bool, player: &mut dyn PlaybackControl) {
        let target = if forward {
            Some(self.current + 1)
        } else {
            self.current.checked_sub(1)
        };
        match target.filter(|&index| index < self.project.len()) {
            Some(index) => {
                let play = self.wants_to_play(player);
                self.select(index, play, player);
            }
            None => self.info(if forward {
                "This is the last clip"
            } else {
                "This is the first clip"
            }),
        }
    }

    /// Goes on with the next clip that plays (waiting for it if it is still
    /// being read), or stops at the end of the project.
    fn play_next(&mut self, player: &mut dyn PlaybackControl) {
        match self.project.next_to_play_after(self.current) {
            Some(next) => self.select(next, true, player),
            None => {
                player.set_playing(false);
                self.info("End of the project");
            }
        }
    }

    /// While playing, excluding a clip skips it at once; while paused, it stays
    /// shown so that it can be reviewed.
    fn toggle_exclude(&mut self, player: &mut dyn PlaybackControl) {
        let Some(edit) = self.current_clip().map(|clip| clip.edit.clone()) else {
            return;
        };
        let excluded = !edit.excluded;
        if !self.commit(ClipEdit { excluded, ..edit }, player) {
            return;
        }
        if !excluded {
            self.info("Included again");
        } else if self.wants_to_play(player) {
            self.info("Excluded: skipped (undo brings it back)");
            self.play_next(player);
        } else {
            self.info("Excluded: this clip will be skipped");
        }
    }

    /// Shows the new read where the playhead was, playing if it was.
    fn duplicate(&mut self, player: &mut dyn PlaybackControl) {
        let Some(index) = self.project.duplicate(self.current) else {
            return;
        };
        self.save();
        let (at, playing) = (player.position(), player.is_playing());
        self.current = index;
        self.open_current(playing, Some(at), player);
        if let Some((number, total)) = self.project.read_number(index) {
            self.info(format!(
                "Read {number}/{total} of this video: set its start and end (undo removes it)"
            ));
        }
    }

    /// Moves the playhead anywhere in the video, cut parts included (to set
    /// the trim points again).
    fn seek(&mut self, at: Duration, player: &mut dyn PlaybackControl) {
        if let Some((duration, frame)) = self.current_video() {
            player.seek(clamp_position(at, Duration::ZERO, duration, frame));
        }
    }

    fn go_to_start(&mut self, player: &mut dyn PlaybackControl) {
        if let Some((start, _)) = self.current_clip().and_then(Clip::span) {
            self.seek(start, player);
        }
    }

    fn step_frame(&mut self, forward: bool, player: &mut dyn PlaybackControl) {
        let Some((_, frame)) = self.current_video() else {
            return;
        };
        player.set_playing(false);
        let position = player.position();
        self.seek(
            if forward {
                position + frame
            } else {
                position.saturating_sub(frame)
            },
            player,
        );
    }

    /// Sets a start or an end point at the playhead (see [`mark_start`] and
    /// [`mark_end`]).
    fn mark(&mut self, point: Point, player: &mut dyn PlaybackControl) {
        let Some((edit, duration)) = self
            .current_clip()
            .and_then(|clip| Some((&clip.edit, clip.duration()?)))
        else {
            return;
        };
        let at = player.position();
        let (marked, what) = match point {
            Point::Start => mark_start(edit, at, duration),
            Point::End => mark_end(edit, at, duration),
        };
        let text = describe_mark(point, what, &marked.parts(duration), at);
        if self.commit(marked, player) {
            self.info(text);
        }
    }

    /// Removes the section at the playhead, or the cut there (see
    /// [`delete_at`]).
    fn delete_here(&mut self, player: &mut dyn PlaybackControl) {
        let Some((edit, duration)) = self
            .current_clip()
            .and_then(|clip| Some((&clip.edit, clip.duration()?)))
        else {
            return;
        };
        match delete_at(edit, player.position(), duration) {
            Ok((edit, text)) => {
                if self.commit(edit, player) {
                    self.info(text);
                }
            }
            Err(text) => self.info(text),
        }
    }

    fn reset_trim(&mut self, player: &mut dyn PlaybackControl) {
        let Some(edit) = self.current_clip().map(|clip| clip.edit.untrimmed()) else {
            return;
        };
        if self.commit(edit, player) {
            self.info("Trim removed: the whole video plays");
        }
    }

    /// Loads the current clip again where the playhead is (after an undo or
    /// a redo).
    fn reload_here(&mut self, player: &mut dyn PlaybackControl) {
        let (at, playing) = (player.position(), player.is_playing());
        self.open_current(playing, Some(at), player);
    }

    fn undo(&mut self, player: &mut dyn PlaybackControl) {
        let clips = self.project.len();
        match self.project.undo() {
            Some(index) => {
                self.show_changed_clip(index, clips, player);
                self.save();
                self.info("Undone");
            }
            None => self.info("Nothing to undo"),
        }
    }

    fn redo(&mut self, player: &mut dyn PlaybackControl) {
        let clips = self.project.len();
        match self.project.redo() {
            Some(index) => {
                self.show_changed_clip(index, clips, player);
                self.save();
                self.info("Redone");
            }
            None => self.info("Nothing to redo"),
        }
    }

    fn begin_drag(&mut self, target: BarTarget, at: Duration, player: &mut dyn PlaybackControl) {
        let Some(edit) = self
            .current_clip()
            .filter(|clip| clip.info().is_some())
            .map(|clip| clip.edit.clone())
        else {
            return;
        };
        let was_playing = player.is_playing();
        player.set_playing(false);
        self.drag = Some(Drag {
            target,
            original: edit.clone(),
            draft: edit,
            pressed_at: at,
            pointer_at: at,
            resume_at: player.position(),
            was_playing,
        });
        self.update_drag(at, player);
    }

    /// Follows the pointer, and previews the picture under it.
    fn update_drag(&mut self, at: Duration, player: &mut dyn PlaybackControl) {
        let Some((duration, frame)) = self.current_video() else {
            return;
        };
        let Some(drag) = &mut self.drag else { return };
        drag.pointer_at = at.min(duration);
        let parts = drag.original.parts(duration);
        let moved = |point: Duration| shift(point, drag.pressed_at, drag.pointer_at);
        let preview_at = match drag.target {
            BarTarget::Start(index) => {
                let Some(&(start, _)) = parts.get(index) else {
                    return;
                };
                drag.draft = drag.original.with_start(index, moved(start), duration);
                drag.draft.parts(duration)[index].0
            }
            BarTarget::End(index) => {
                let Some(&(_, end)) = parts.get(index) else {
                    return;
                };
                drag.draft = drag.original.with_end(index, moved(end), duration);
                let (start, end) = drag.draft.parts(duration)[index];
                end.saturating_sub(frame).max(start) // the last picture kept
            }
            BarTarget::Playhead => clamp_position(drag.pointer_at, Duration::ZERO, duration, frame),
        };
        player.preview(preview_at);
    }

    /// Keeps the dragged trim point (as one undo step), then resumes playback:
    /// where it was, or where the pointer scrubbed to. A playhead that the
    /// dragged section left behind moves into it.
    fn finish_drag(&mut self, player: &mut dyn PlaybackControl) {
        let Some(drag) = self.drag.take() else { return };
        let resume_at = match drag.target {
            BarTarget::Playhead => drag.pointer_at,
            BarTarget::Start(index) | BarTarget::End(index) => {
                if self.project.set_edit(self.current, drag.draft.clone()) {
                    self.save();
                }
                let section = |edit: &ClipEdit, duration| edit.parts(duration).get(index).copied();
                match self.current_video() {
                    Some((duration, frame)) => match (
                        section(&drag.original, duration),
                        section(&drag.draft, duration),
                    ) {
                        (Some((start, end)), Some((new_start, new_end)))
                            if (start..end).contains(&drag.resume_at)
                                && !(new_start..new_end).contains(&drag.resume_at) =>
                        {
                            clamp_position(drag.resume_at, new_start, new_end, frame)
                        }
                        _ => drag.resume_at,
                    },
                    None => drag.resume_at,
                }
            }
        };
        // Reloading also ends the preview and shows the picture at the playhead.
        self.open_current(drag.was_playing, Some(resume_at), player);
    }

    fn select(&mut self, index: usize, play: bool, player: &mut dyn PlaybackControl) {
        self.current = index;
        self.open_current(play, None, player);
    }

    /// Loads the current clip, from `at` or from its start point.
    fn open_current(&mut self, play: bool, at: Option<Duration>, player: &mut dyn PlaybackControl) {
        self.play_when_read = play && self.current_clip().is_some_and(Clip::is_pending);
        match self.current_request() {
            Some(request) => {
                let at = at.unwrap_or_else(|| request.start());
                player.load(request, at, play);
            }
            None => player.unload(),
        }
    }

    fn current_request(&self) -> Option<ClipRequest> {
        let clip = self.current_clip()?;
        let info = clip.info()?;
        Some(ClipRequest {
            path: clip.path.clone(),
            video: info.video.clone(),
            has_audio: info.has_audio,
            duration: info.duration,
            sections: clip.kept_parts(),
        })
    }

    /// Length and frame duration of the current clip's video.
    fn current_video(&self) -> Option<(Duration, Duration)> {
        let clip = self.current_clip()?;
        Some((clip.duration()?, clip.frame_duration()?))
    }

    /// Sets the current clip's edit, updates playback and saves.
    /// Returns false when that changed nothing.
    fn commit(&mut self, edit: ClipEdit, player: &mut dyn PlaybackControl) -> bool {
        if !self.project.set_edit(self.current, edit) {
            return false;
        }
        if let Some(clip) = self.current_clip() {
            player.set_sections(clip.kept_parts());
        }
        self.save();
        true
    }

    /// After an undo or a redo; `clips` is how many clips there were before
    /// (when a read was added or removed, the current index may now name
    /// another clip).
    fn show_changed_clip(&mut self, index: usize, clips: usize, player: &mut dyn PlaybackControl) {
        if index == self.current && clips == self.project.len() {
            self.reload_here(player); // the sections changed
        } else {
            self.select(index, false, player);
        }
    }

    /// Writes the project file. Returns false (and tells the user) on failure.
    fn save(&mut self) -> bool {
        match self.project.save() {
            Ok(written) => {
                for file in written {
                    match self
                        .project_files
                        .iter_mut()
                        .find(|watch| watch.path() == file)
                    {
                        Some(watch) => watch.mark_seen(),
                        None => self.project_files.push(FileWatch::new(file)),
                    }
                }
                true
            }
            Err(error) => {
                let file = self.project.location().file.display().to_string();
                self.error(format!("Could not save {file}: {error}"));
                false
            }
        }
    }

    fn info(&mut self, text: impl Into<String>) {
        self.notices.push(Notice {
            text: text.into(),
            is_error: false,
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.notices.push(Notice {
            text: text.into(),
            is_error: true,
        });
    }
}

/// A start or an end point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Point {
    Start,
    End,
}

/// What setting a start or an end point did to the sections of a clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marked {
    /// The section at this index starts (or ends) at the point now.
    Moved(usize),
    /// A new section, at this index.
    Added(usize),
    /// Two sections met at the point: they became one.
    Joined,
}

/// The `i` key at `at`: the section the playhead is in, or the next one,
/// starts at `at`. After the last section, a new section starts there and
/// goes on to the end of the video.
fn mark_start(edit: &ClipEdit, at: Duration, duration: Duration) -> (ClipEdit, Marked) {
    let mut parts = edit.parts(duration);
    let marked = match parts.iter().position(|&(_, end)| end > at) {
        Some(index) => {
            let end = parts[index].1;
            parts[index].0 = at.min(end.saturating_sub(MIN_CLIP_LENGTH));
            Marked::Moved(index)
        }
        None => {
            parts.push((at, duration));
            Marked::Added(parts.len() - 1)
        }
    };
    settle(edit, &parts, marked, duration)
}

/// The `o` key at `at`: the section the playhead is in, or the one before,
/// ends at `at`. Before the first section, a new section goes from the start
/// of the video to there.
fn mark_end(edit: &ClipEdit, at: Duration, duration: Duration) -> (ClipEdit, Marked) {
    let mut parts = edit.parts(duration);
    let marked = match parts.iter().rposition(|&(start, _)| start < at) {
        Some(index) => {
            let start = parts[index].0;
            parts[index].1 = at.max(start + MIN_CLIP_LENGTH);
            Marked::Moved(index)
        }
        None => {
            parts.insert(0, (Duration::ZERO, at));
            Marked::Added(0)
        }
    };
    settle(edit, &parts, marked, duration)
}

/// The delete key at `at`: the section there is removed, unless it is the
/// only one (an `Err` says why). In a part that was cut, that part is kept
/// again: the sections before and after it become one, or the first one
/// starts at the start of the video, or the last one goes on to its end.
/// Returns the new edit and what to tell the user.
fn delete_at(
    edit: &ClipEdit,
    at: Duration,
    duration: Duration,
) -> Result<(ClipEdit, String), String> {
    let mut parts = edit.parts(duration);
    // At the very end of the video, the playhead is on its last instant.
    let at = at.min(duration.saturating_sub(Duration::from_millis(1)));
    let count = parts.len();
    let text = match parts
        .iter()
        .position(|&(start, end)| start <= at && at < end)
    {
        Some(_) if count == 1 => {
            return Err("A clip keeps at least one section (x excludes the whole clip)".into());
        }
        Some(index) => {
            let (start, end) = parts.remove(index);
            format!(
                "Section {}/{count} removed ({} to {})",
                index + 1,
                format_clock(start),
                format_clock(end)
            )
        }
        None => match parts.iter().position(|&(start, _)| start > at) {
            Some(0) => {
                parts[0].0 = Duration::ZERO;
                "Cut removed: the clip starts at the start of the video".to_string()
            }
            Some(index) => {
                let (_, end) = parts.remove(index);
                parts[index - 1].1 = end;
                format!("Cut removed: sections {index} and {} joined", index + 1)
            }
            None => {
                if let Some(last) = parts.last_mut() {
                    last.1 = duration;
                }
                "Cut removed: the clip goes on to the end of the video".to_string()
            }
        },
    };
    let edit = ClipEdit::from_parts(&parts, edit.excluded, duration).normalized(duration);
    Ok((edit, text))
}

/// The edit keeping `parts`, made valid: sections that met became one.
fn settle(
    edit: &ClipEdit,
    parts: &[(Duration, Duration)],
    marked: Marked,
    duration: Duration,
) -> (ClipEdit, Marked) {
    let settled = ClipEdit::from_parts(parts, edit.excluded, duration).normalized(duration);
    if settled.sections.len() < parts.len() {
        (settled, Marked::Joined)
    } else {
        (settled, marked)
    }
}

/// What the user is told after setting a point at `at`, given the sections
/// it left (`parts`).
fn describe_mark(
    point: Point,
    marked: Marked,
    parts: &[(Duration, Duration)],
    at: Duration,
) -> String {
    let section = |index: usize| parts.get(index).copied().unwrap_or((at, at));
    let which = |index: usize| match parts.len() {
        1 => String::new(),
        count => format!(" (section {}/{count})", index + 1),
    };
    match (point, marked) {
        (Point::Start, Marked::Moved(index)) => {
            let start = format_clock(section(index).0);
            format!("Start set at {start}{}", which(index))
        }
        (Point::End, Marked::Moved(index)) => {
            let end = format_clock(section(index).1);
            format!("End set at {end}{}", which(index))
        }
        (Point::Start, Marked::Added(index)) => {
            let start = format_clock(section(index).0);
            format!("New section from {start} to the end of the video")
        }
        (Point::End, Marked::Added(index)) => {
            let end = format_clock(section(index).1);
            format!("New section from the start of the video to {end}")
        }
        (_, Marked::Joined) => format!("Sections joined at {}", format_clock(at)),
    }
}

/// `point` moved by as much as the pointer moved from `from` to `to`.
fn shift(point: Duration, from: Duration, to: Duration) -> Duration {
    if to >= from {
        point + (to - from)
    } else {
        point.saturating_sub(from - to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::fake::FakePlayer;
    use crate::project::Media;
    use crate::project::tests::{clip, edit, location, secs};
    use crate::project_file;
    use std::fs;
    use tempfile::TempDir;

    fn setup(clips: Vec<Clip>) -> (Editor, FakePlayer, TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::new(location(dir.path()), clips);
        let mut player = FakePlayer::default();
        let editor = Editor::open(project, None, &mut player);
        (editor, player, dir)
    }

    /// Three clips of 10 s at 25 frames per second, recorded in this order.
    fn three_clips() -> Vec<Clip> {
        vec![
            clip("1.mp4", 10.0, 1),
            clip("2.mp4", 10.0, 2),
            clip("3.mp4", 10.0, 3),
        ]
    }

    fn loaded(player: &FakePlayer) -> &str {
        player
            .clip
            .as_ref()
            .map_or("", |clip| clip.path.file_name().unwrap().to_str().unwrap())
    }

    fn saved(dir: &TempDir) -> Vec<project_file::Entry> {
        project_file::parse(&fs::read_to_string(dir.path().join("test.ave")).unwrap()).unwrap()
    }

    fn notices(editor: &mut Editor) -> Vec<String> {
        editor
            .take_notices()
            .into_iter()
            .map(|notice| notice.text)
            .collect()
    }

    /// `parts` in seconds (exact to the millisecond, to compare with literals).
    fn in_seconds(parts: &[(Duration, Duration)]) -> Vec<(f64, f64)> {
        let seconds = |time: &Duration| time.as_millis() as f64 / 1000.0;
        parts
            .iter()
            .map(|(start, end)| (seconds(start), seconds(end)))
            .collect()
    }

    /// The sections of the current clip, in seconds.
    fn kept(editor: &Editor) -> Vec<(f64, f64)> {
        in_seconds(&editor.current_clip().unwrap().kept_parts())
    }

    /// The sections the player was given, in seconds.
    fn playing(player: &FakePlayer) -> Vec<(f64, f64)> {
        in_seconds(&player.clip.as_ref().unwrap().sections)
    }

    /// Moves the playhead to `at` (seconds), then presses `i` or `o`.
    fn mark(editor: &mut Editor, player: &mut FakePlayer, at: f64, action: Action) {
        editor.apply(Action::SeekTo(secs(at)), player);
        editor.apply(action, player);
    }

    #[test]
    fn delete_removes_the_section_or_the_cut_at_the_playhead() {
        use Action::{DeleteHere, MarkEnd, MarkStart, Undo};
        let (mut editor, mut player, _dir) = setup(three_clips());
        mark(&mut editor, &mut player, 3.0, DeleteHere);
        assert_eq!(kept(&editor), [(0.0, 10.0)], "the only section stays");
        assert_eq!(
            notices(&mut editor),
            ["A clip keeps at least one section (x excludes the whole clip)"]
        );
        for (at, action) in [
            (2.0, MarkEnd),
            (5.0, MarkStart),
            (7.0, MarkEnd),
            (8.0, MarkStart),
        ] {
            mark(&mut editor, &mut player, at, action);
        }
        assert_eq!(kept(&editor), [(0.0, 2.0), (5.0, 7.0), (8.0, 10.0)]);
        notices(&mut editor);

        // In a section: it goes.
        mark(&mut editor, &mut player, 6.0, DeleteHere);
        assert_eq!(kept(&editor), [(0.0, 2.0), (8.0, 10.0)]);
        assert_eq!(playing(&player), kept(&editor), "the player knows");
        // In the cut between two sections: they become one.
        mark(&mut editor, &mut player, 4.0, DeleteHere);
        assert_eq!(kept(&editor), [(0.0, 10.0)]);
        assert_eq!(
            notices(&mut editor),
            [
                "Section 2/3 removed (00:05.00 to 00:07.00)",
                "Cut removed: sections 1 and 2 joined"
            ]
        );
        editor.apply(Undo, &mut player);
        editor.apply(Undo, &mut player);
        assert_eq!(kept(&editor), [(0.0, 2.0), (5.0, 7.0), (8.0, 10.0)]);

        // Before the first section, after the last: the cut goes.
        mark(&mut editor, &mut player, 1.0, MarkStart);
        mark(&mut editor, &mut player, 0.5, DeleteHere);
        assert_eq!(kept(&editor)[0], (0.0, 2.0));
        mark(&mut editor, &mut player, 9.0, MarkEnd);
        mark(&mut editor, &mut player, 9.5, DeleteHere);
        assert_eq!(kept(&editor), [(0.0, 2.0), (5.0, 7.0), (8.0, 10.0)]);
        let told = notices(&mut editor);
        assert!(told.contains(&"Cut removed: the clip starts at the start of the video".into()));
        assert!(told.contains(&"Cut removed: the clip goes on to the end of the video".into()));
        // At the very end of the video, the playhead is in the last section.
        mark(&mut editor, &mut player, 10.0, DeleteHere);
        assert_eq!(kept(&editor), [(0.0, 2.0), (5.0, 7.0)]);
    }

    #[test]
    fn i_after_the_end_starts_another_section() {
        use Action::{MarkEnd, MarkStart};
        let (mut editor, mut player, dir) = setup(three_clips());
        // The clip lasts 10 s: o at 2 s cuts the last 8 s...
        mark(&mut editor, &mut player, 2.0, MarkEnd);
        assert_eq!(kept(&editor), [(0.0, 2.0)]);
        // ... and i at 5 s, after the end, starts a section to the end.
        mark(&mut editor, &mut player, 5.0, MarkStart);
        assert_eq!(kept(&editor), [(0.0, 2.0), (5.0, 10.0)]);
        assert_eq!(
            notices(&mut editor),
            [
                "End set at 00:02.00",
                "New section from 00:05.00 to the end of the video"
            ]
        );
        assert_eq!(playing(&player), kept(&editor), "the player knows them");
        assert_eq!(player.position, secs(5.0), "the playhead stays");
        assert_eq!(
            editor.current_clip().unwrap().kept_duration(),
            Some(secs(7.0))
        );
        let sections: Vec<_> = saved(&dir)[0]
            .sections
            .iter()
            .map(|section| (section.start, section.end))
            .collect();
        assert_eq!(
            sections,
            [
                (Duration::ZERO, Some(secs(2.0))),
                (secs(5.0), Some(secs(10.0)))
            ]
        );

        // As many sections as wanted.
        mark(&mut editor, &mut player, 7.0, MarkEnd);
        mark(&mut editor, &mut player, 8.0, MarkStart);
        assert_eq!(kept(&editor), [(0.0, 2.0), (5.0, 7.0), (8.0, 10.0)]);
        // o after the end moves the end there.
        mark(&mut editor, &mut player, 9.0, MarkEnd);
        mark(&mut editor, &mut player, 9.5, MarkEnd);
        assert_eq!(kept(&editor), [(0.0, 2.0), (5.0, 7.0), (8.0, 9.5)]);
        notices(&mut editor);
        mark(&mut editor, &mut player, 9.8, MarkStart);
        assert_eq!(
            kept(&editor),
            [(0.0, 2.0), (5.0, 7.0), (8.0, 9.5), (9.8, 10.0)]
        );
        assert_eq!(
            notices(&mut editor),
            ["New section from 00:09.80 to the end of the video"]
        );

        // Each mark is one undo step.
        editor.apply(Action::Undo, &mut player);
        assert_eq!(kept(&editor), [(0.0, 2.0), (5.0, 7.0), (8.0, 9.5)]);
        assert_eq!(playing(&player), kept(&editor));
        editor.apply(Action::ResetTrim, &mut player);
        assert_eq!(kept(&editor), [(0.0, 10.0)]);
    }

    #[test]
    fn o_before_the_start_ends_another_section() {
        use Action::{MarkEnd, MarkStart};
        let (mut editor, mut player, _dir) = setup(three_clips());
        mark(&mut editor, &mut player, 6.0, MarkStart);
        assert_eq!(kept(&editor), [(6.0, 10.0)]);
        notices(&mut editor);
        // o before the start: a section from the start of the video.
        mark(&mut editor, &mut player, 2.0, MarkEnd);
        assert_eq!(kept(&editor), [(0.0, 2.0), (6.0, 10.0)]);
        assert_eq!(
            notices(&mut editor),
            ["New section from the start of the video to 00:02.00"]
        );
        // i before the start moves the start there.
        mark(&mut editor, &mut player, 1.0, MarkStart);
        mark(&mut editor, &mut player, 0.5, MarkStart);
        assert_eq!(kept(&editor), [(0.5, 2.0), (6.0, 10.0)]);
        assert_eq!(
            notices(&mut editor),
            [
                "Start set at 00:01.00 (section 1/2)",
                "Start set at 00:00.50 (section 1/2)"
            ]
        );
        assert_eq!(player.position, secs(0.5));
    }

    #[test]
    fn between_two_sections_i_and_o_move_the_closest_point() {
        use Action::{MarkEnd, MarkStart};
        let mut clips = three_clips();
        clips[0].media = Media::Ready(crate::project::tests::media_info(secs(20.0)));
        clips[0].edit = edit(&[(1.0, Some(3.0)), (8.0, Some(12.0)), (15.0, None)]);
        let (mut editor, mut player, _dir) = setup(clips);
        // In a cut part, i starts the next section there, o ends the one before.
        mark(&mut editor, &mut player, 5.0, MarkStart);
        assert_eq!(kept(&editor), [(1.0, 3.0), (5.0, 12.0), (15.0, 20.0)]);
        mark(&mut editor, &mut player, 4.0, MarkEnd);
        assert_eq!(kept(&editor), [(1.0, 4.0), (5.0, 12.0), (15.0, 20.0)]);
        // Inside a section, they trim it.
        mark(&mut editor, &mut player, 10.0, MarkEnd);
        mark(&mut editor, &mut player, 16.0, MarkStart);
        assert_eq!(kept(&editor), [(1.0, 4.0), (5.0, 10.0), (16.0, 20.0)]);
        assert_eq!(
            notices(&mut editor),
            [
                "Start set at 00:05.00 (section 2/3)",
                "End set at 00:04.00 (section 1/3)",
                "End set at 00:10.00 (section 2/3)",
                "Start set at 00:16.00 (section 3/3)"
            ]
        );
        // Sections that meet become one.
        mark(&mut editor, &mut player, 10.0, MarkStart);
        assert_eq!(kept(&editor), [(1.0, 4.0), (5.0, 20.0)]);
        mark(&mut editor, &mut player, 5.0, MarkEnd);
        assert_eq!(kept(&editor), [(1.0, 20.0)]);
        assert_eq!(
            notices(&mut editor),
            ["Sections joined at 00:10.00", "Sections joined at 00:05.00"]
        );
    }

    #[test]
    fn sections_are_never_shorter_than_the_minimum() {
        use Action::{MarkEnd, MarkStart};
        let (mut editor, mut player, _dir) = setup(three_clips());
        mark(&mut editor, &mut player, 4.0, MarkEnd);
        mark(&mut editor, &mut player, 3.98, MarkStart);
        assert_eq!(
            kept(&editor),
            [(3.9, 4.0)],
            "the start stops before the end"
        );
        mark(&mut editor, &mut player, 3.92, MarkEnd);
        assert_eq!(kept(&editor), [(3.9, 4.0)], "the end stops after the start");
        assert_eq!(
            notices(&mut editor).last().unwrap(),
            "Start set at 00:03.90"
        );
    }

    #[test]
    fn a_clip_with_several_sections_opens_at_its_first_one() {
        let mut clips = three_clips();
        clips[1].edit = edit(&[(3.0, Some(4.0)), (6.0, None)]);
        let (mut editor, mut player, _dir) = setup(clips);
        editor.clip_finished(&mut player);
        assert_eq!((loaded(&player), player.position), ("2.mp4", secs(3.0)));
        assert_eq!(playing(&player), [(3.0, 4.0), (6.0, 10.0)]);
        editor.apply(Action::SeekTo(secs(8.0)), &mut player);
        editor.apply(Action::GoToStart, &mut player);
        assert_eq!(player.position, secs(3.0));
    }

    #[test]
    fn plays_while_the_other_videos_are_read() {
        let mut clips = three_clips();
        clips[1].media = Media::Pending;
        clips[2].media = Media::Pending;
        let ready = |clip: &Clip| ProbedFile {
            key: clip.key.clone(),
            media: clip.media.clone(),
            date: clip.date,
        };
        let (second, third) = (ready(&three_clips()[1]), ready(&three_clips()[2]));
        let (mut editor, mut player, _dir) = setup(clips);
        assert_eq!(loaded(&player), "1.mp4");
        editor.apply(Action::TogglePlay, &mut player);

        // The first clip ends before the second is read: it waits for it.
        editor.clip_finished(&mut player);
        assert_eq!(editor.current_index(), 1);
        assert_eq!(loaded(&player), "", "nothing to load yet");
        editor.video_read(&third, &mut player);
        assert_eq!(loaded(&player), "", "still waiting for 2.mp4");
        editor.video_read(&second, &mut player);
        assert_eq!(loaded(&player), "2.mp4");
        assert!(player.playing, "plays as soon as it is read");
    }

    #[test]
    fn the_shown_clip_stays_when_clips_move() {
        let mut clips = three_clips();
        clips[0].media = Media::Pending;
        let mut first = ProbedFile {
            key: "1.mp4".into(),
            media: three_clips()[0].media.clone(),
            date: None,
        };
        first.date = three_clips()[2].date.map(|mut date| {
            date.time += chrono::TimeDelta::seconds(10); // recorded last after all
            date
        });
        let (mut editor, mut player, _dir) = setup(clips);
        assert_eq!(loaded(&player), "2.mp4", "the first clip that can play");
        editor.video_read(&first, &mut player);
        assert_eq!(editor.current_clip().unwrap().key, "2.mp4");
        assert_eq!(editor.current_index(), 0);
        assert_eq!(editor.project().clips()[2].key, "1.mp4");
    }

    #[test]
    fn duplicating_reads_the_video_again_to_keep_another_part() {
        let (mut editor, mut player, dir) = setup(three_clips());
        editor.apply(Action::SeekTo(secs(2.0)), &mut player);
        editor.apply(Action::MarkEnd, &mut player);
        editor.apply(Action::SeekTo(secs(6.0)), &mut player);
        notices(&mut editor);

        editor.apply(Action::Duplicate, &mut player);
        assert_eq!(editor.current_index(), 1, "the new read is shown");
        assert_eq!((loaded(&player), player.position), ("1.mp4", secs(6.0)));
        assert_eq!(
            notices(&mut editor),
            ["Read 2/2 of this video: set its start and end (undo removes it)"]
        );
        // The second read keeps another part.
        editor.apply(Action::ResetTrim, &mut player);
        editor.apply(Action::MarkStart, &mut player);
        let lines: Vec<_> = saved(&dir)
            .into_iter()
            .map(|entry| (entry.path, entry.sections))
            .collect();
        let section = |start: f64, end: f64| project_file::Section {
            start: secs(start),
            end: Some(secs(end)),
        };
        assert_eq!(
            lines,
            [
                ("1.mp4".to_string(), vec![section(0.0, 2.0)]),
                ("1.mp4".to_string(), vec![section(6.0, 10.0)]),
                ("2.mp4".to_string(), vec![section(0.0, 10.0)]),
                ("3.mp4".to_string(), vec![section(0.0, 10.0)]),
            ]
        );
        assert_eq!(
            editor.resume_point(&player).map(|resume| resume.read),
            Some(2)
        );

        // Undo the edits, then the duplicate: back on the first read.
        editor.apply(Action::Undo, &mut player);
        editor.apply(Action::Undo, &mut player);
        assert_eq!(kept(&editor), [(0.0, 2.0)], "the copy as it was made");
        editor.apply(Action::Undo, &mut player);
        assert_eq!(editor.project().len(), 3);
        assert_eq!(editor.current_index(), 0);
        assert_eq!(saved(&dir).len(), 3);
        // Redo while another clip is shown at the copy's place.
        editor.apply(Action::NextClip, &mut player);
        assert_eq!(loaded(&player), "2.mp4");
        editor.apply(Action::Redo, &mut player);
        assert_eq!(editor.current_index(), 1);
        assert_eq!(loaded(&player), "1.mp4", "the copy is loaded, not 2.mp4");
    }

    #[test]
    fn opens_paused_on_the_first_clip_that_plays() {
        let mut excluded = clip("1.mp4", 10.0, 1);
        excluded.edit.excluded = true;
        let (editor, player, _dir) = setup(vec![excluded, clip("2.mp4", 10.0, 2)]);
        assert_eq!(editor.current_index(), 1);
        assert_eq!(loaded(&player), "2.mp4");
        assert!(!player.playing);
        assert_eq!(player.position, Duration::ZERO);
    }

    #[test]
    fn reopens_where_it_was() {
        let (editor, mut player, dir) = setup(three_clips());
        let mut resume = editor.resume_point(&player).unwrap();
        assert_eq!(
            resume,
            Resume {
                key: "1.mp4".into(),
                read: 1,
                at: Duration::ZERO,
                playing: false
            }
        );

        resume = Resume {
            key: "3.mp4".into(),
            read: 1,
            at: secs(4.0),
            playing: true,
        };
        let project = Project::new(location(dir.path()), three_clips());
        let editor = Editor::open(project, Some(&resume), &mut player);
        assert_eq!(editor.current_index(), 2);
        assert_eq!((player.position, player.playing), (secs(4.0), true));

        resume.key = "gone.mp4".into();
        let project = Project::new(location(dir.path()), three_clips());
        let editor = Editor::open(project, Some(&resume), &mut player);
        assert_eq!(
            editor.current_index(),
            0,
            "back to the start when the clip is gone"
        );
        assert!(!player.playing);
    }

    #[test]
    fn previous_and_next_visit_every_clip_and_keep_playing() {
        let mut clips = three_clips();
        clips[1].edit.excluded = true;
        let (mut editor, mut player, _dir) = setup(clips);
        editor.apply(Action::TogglePlay, &mut player);
        editor.apply(Action::NextClip, &mut player);
        assert_eq!(loaded(&player), "2.mp4", "excluded clips can be reviewed");
        assert!(player.playing);
        editor.apply(Action::NextClip, &mut player);
        editor.apply(Action::NextClip, &mut player);
        assert_eq!(editor.current_index(), 2);
        assert_eq!(notices(&mut editor), ["This is the last clip"]);
        editor.apply(Action::PreviousClip, &mut player);
        assert_eq!(editor.current_index(), 1);
    }

    #[test]
    fn playback_goes_on_with_the_next_included_clip() {
        let mut clips = three_clips();
        clips[1].edit.excluded = true;
        clips[2].edit = edit(&[(4.0, None)]);
        let (mut editor, mut player, _dir) = setup(clips);
        editor.clip_finished(&mut player);
        assert_eq!(loaded(&player), "3.mp4");
        assert!(player.playing);
        assert_eq!(player.position, secs(4.0), "from its start point");

        editor.clip_finished(&mut player);
        assert_eq!(editor.current_index(), 2);
        assert!(!player.playing);
        assert_eq!(notices(&mut editor), ["End of the project"]);
    }

    #[test]
    fn excluding_while_paused_keeps_the_clip_shown() {
        let (mut editor, mut player, dir) = setup(three_clips());
        editor.apply(Action::ToggleExclude, &mut player);
        assert!(editor.current_clip().unwrap().edit.excluded);
        assert_eq!(loaded(&player), "1.mp4");
        assert!(saved(&dir)[0].excluded);
        assert_eq!(saved(&dir).len(), 3, "every clip is listed");

        editor.apply(Action::ToggleExclude, &mut player);
        assert!(!saved(&dir)[0].excluded);
        assert_eq!(
            notices(&mut editor),
            ["Excluded: this clip will be skipped", "Included again"]
        );
    }

    #[test]
    fn excluding_while_playing_skips_the_clip() {
        let (mut editor, mut player, dir) = setup(three_clips());
        editor.apply(Action::TogglePlay, &mut player);
        editor.apply(Action::ToggleExclude, &mut player);
        assert!(saved(&dir)[0].excluded);
        assert_eq!(loaded(&player), "2.mp4");
        assert!(player.playing);

        editor.apply(Action::Undo, &mut player);
        assert_eq!(editor.current_index(), 0, "undo shows the clip again");
        assert!(!editor.current_clip().unwrap().edit.excluded);
        assert!(!player.playing);
    }

    #[test]
    fn marks_trim_points_at_the_playhead() {
        let (mut editor, mut player, dir) = setup(three_clips());
        editor.apply(Action::SeekTo(secs(2.5)), &mut player);
        editor.apply(Action::MarkStart, &mut player);
        editor.apply(Action::SeekTo(secs(7.0)), &mut player);
        editor.apply(Action::MarkEnd, &mut player);
        assert_eq!(kept(&editor), [(2.5, 7.0)]);
        assert_eq!(playing(&player), [(2.5, 7.0)], "playback follows");
        assert_eq!(
            saved(&dir)[0].sections,
            [project_file::Section {
                start: secs(2.5),
                end: Some(secs(7.0))
            }]
        );
        assert_eq!(
            notices(&mut editor),
            ["Start set at 00:02.50", "End set at 00:07.00"]
        );

        editor.apply(Action::ResetTrim, &mut player);
        assert_eq!(kept(&editor), [(0.0, 10.0)]);
    }

    #[test]
    fn seeking_reaches_the_parts_that_were_cut() {
        let mut clips = three_clips();
        clips[0].edit = edit(&[(2.0, Some(6.0))]);
        let (mut editor, mut player, _dir) = setup(clips);
        assert_eq!(player.position, secs(2.0), "opens at the start point");
        editor.apply(Action::SeekBackward(secs(5.0)), &mut player);
        assert_eq!(player.position, Duration::ZERO);
        editor.apply(Action::SeekForward(secs(60.0)), &mut player);
        assert_eq!(
            player.position,
            secs(9.96),
            "one frame before the end of the video"
        );
        editor.apply(Action::GoToStart, &mut player);
        assert_eq!(player.position, secs(2.0));
        editor.apply(Action::StepBackward, &mut player);
        assert_eq!(player.position, secs(1.96));
        editor.apply(Action::StepForward, &mut player);
        assert_eq!(player.position, secs(2.0));
    }

    #[test]
    fn marking_past_the_other_trim_point_adds_a_section() {
        use Action::{MarkEnd, MarkStart};
        let mut clips = three_clips();
        clips[0].edit = edit(&[(2.0, Some(6.0))]);
        let (mut editor, mut player, _dir) = setup(clips);
        mark(&mut editor, &mut player, 8.0, MarkStart);
        assert_eq!(kept(&editor), [(2.0, 6.0), (8.0, 10.0)]);
        mark(&mut editor, &mut player, 1.0, MarkEnd);
        assert_eq!(kept(&editor), [(0.0, 1.0), (2.0, 6.0), (8.0, 10.0)]);
        // Inside the kept part, the other point stays.
        mark(&mut editor, &mut player, 0.5, MarkStart);
        assert_eq!(kept(&editor), [(0.5, 1.0), (2.0, 6.0), (8.0, 10.0)]);
    }

    #[test]
    fn dragging_the_start_previews_then_keeps_the_trim_and_resumes() {
        let (mut editor, mut player, dir) = setup(three_clips());
        editor.apply(Action::SeekTo(secs(5.0)), &mut player);
        editor.apply(Action::TogglePlay, &mut player);

        editor.apply(
            Action::BarPress {
                target: BarTarget::Start(0),
                at: Duration::ZERO,
            },
            &mut player,
        );
        assert!(!player.playing, "paused while dragging");
        assert_eq!(player.preview, Some(Duration::ZERO));
        editor.apply(Action::BarDrag { at: secs(6.5) }, &mut player);
        assert_eq!(player.preview, Some(secs(6.5)));
        assert_eq!(
            editor.shown_edit(),
            Some(&edit(&[(6.5, None)])),
            "the bar shows the draft"
        );
        assert_eq!(kept(&editor), [(0.0, 10.0)], "not kept yet");

        editor.apply(Action::BarRelease, &mut player);
        assert_eq!(kept(&editor), [(6.5, 10.0)]);
        assert_eq!(saved(&dir)[0].sections[0].start, secs(6.5));
        assert_eq!(player.preview, None);
        assert!(player.playing, "playback resumes");
        assert_eq!(
            player.position,
            secs(6.5),
            "the playhead moved into the kept part"
        );

        editor.apply(Action::Undo, &mut player);
        assert_eq!(kept(&editor), [(0.0, 10.0)], "one undo step");
    }

    #[test]
    fn trim_points_move_as_much_as_the_pointer() {
        let (mut editor, mut player, dir) = setup(three_clips());
        editor.apply(
            Action::BarPress {
                target: BarTarget::Start(0),
                at: secs(0.3),
            },
            &mut player,
        );
        assert_eq!(
            editor.shown_edit(),
            Some(&ClipEdit::default()),
            "pressing does not move it"
        );
        editor.apply(Action::BarDrag { at: secs(2.3) }, &mut player);
        assert_eq!(editor.shown_edit(), Some(&edit(&[(2.0, None)])));
        editor.apply(Action::BarDrag { at: secs(0.3) }, &mut player);
        editor.apply(Action::BarRelease, &mut player);
        assert_eq!(editor.current_clip().unwrap().edit, ClipEdit::default());
        assert!(
            !dir.path().join("test.ave").exists(),
            "a click changes nothing"
        );
    }

    #[test]
    fn dragging_the_end_previews_the_last_kept_picture() {
        let (mut editor, mut player, _dir) = setup(three_clips());
        editor.apply(
            Action::BarPress {
                target: BarTarget::End(0),
                at: secs(10.0),
            },
            &mut player,
        );
        assert_eq!(player.preview, Some(secs(9.96)));
        editor.apply(Action::BarDrag { at: secs(4.0) }, &mut player);
        assert_eq!(player.preview, Some(secs(3.96)));
        editor.apply(Action::BarRelease, &mut player);
        assert_eq!(kept(&editor), [(0.0, 4.0)]);
        assert!(!player.playing);
    }

    #[test]
    fn each_section_has_its_own_handles() {
        let mut clips = three_clips();
        clips[0].edit = edit(&[(1.0, Some(3.0)), (5.0, Some(7.0)), (8.0, None)]);
        let (mut editor, mut player, _dir) = setup(clips);
        editor.apply(Action::SeekTo(secs(6.0)), &mut player);
        let drag = |editor: &mut Editor, player: &mut FakePlayer, target, from: f64, to: f64| {
            editor.apply(
                Action::BarPress {
                    target,
                    at: secs(from),
                },
                player,
            );
            editor.apply(Action::BarDrag { at: secs(to) }, player);
            editor.apply(Action::BarRelease, player);
        };
        drag(&mut editor, &mut player, BarTarget::End(1), 7.0, 7.5);
        assert_eq!(kept(&editor), [(1.0, 3.0), (5.0, 7.5), (8.0, 10.0)]);
        // A dragged point stops at the next section; once there, they join.
        drag(&mut editor, &mut player, BarTarget::End(1), 7.5, 9.0);
        assert_eq!(kept(&editor), [(1.0, 3.0), (5.0, 10.0)]);
        assert_eq!(player.position, secs(6.0), "the playhead stays");
        // A playhead left out of the dragged section moves into it.
        drag(&mut editor, &mut player, BarTarget::Start(1), 5.0, 6.5);
        assert_eq!(kept(&editor), [(1.0, 3.0), (6.5, 10.0)]);
        assert_eq!(player.position, secs(6.5));
        drag(&mut editor, &mut player, BarTarget::Start(0), 1.0, 0.0);
        assert_eq!(kept(&editor), [(0.0, 3.0), (6.5, 10.0)]);
        assert_eq!(player.position, secs(6.5), "another section: it stays");
        // A handle that is no longer there moves nothing.
        drag(&mut editor, &mut player, BarTarget::End(5), 3.0, 4.0);
        assert_eq!(kept(&editor), [(0.0, 3.0), (6.5, 10.0)]);
    }

    #[test]
    fn scrubbing_the_playhead_seeks_on_release() {
        let (mut editor, mut player, _dir) = setup(three_clips());
        editor.apply(
            Action::BarPress {
                target: BarTarget::Playhead,
                at: secs(3.0),
            },
            &mut player,
        );
        editor.apply(Action::BarDrag { at: secs(8.0) }, &mut player);
        assert_eq!(editor.playhead(&player), secs(8.0));
        assert_eq!(player.position, Duration::ZERO, "not moved yet");
        editor.apply(Action::BarRelease, &mut player);
        assert_eq!(player.position, secs(8.0));
        assert_eq!(editor.current_clip().unwrap().edit, ClipEdit::default());
    }

    #[test]
    fn other_actions_wait_for_the_end_of_a_drag() {
        let (mut editor, mut player, _dir) = setup(three_clips());
        editor.apply(
            Action::BarPress {
                target: BarTarget::Start(0),
                at: Duration::ZERO,
            },
            &mut player,
        );
        editor.apply(Action::BarDrag { at: secs(3.0) }, &mut player);
        editor.apply(Action::NextClip, &mut player);
        editor.apply(Action::ToggleExclude, &mut player);
        editor.clip_finished(&mut player);
        assert_eq!(editor.current_index(), 0);
        assert_eq!(editor.drag_target(), Some(BarTarget::Start(0)));

        editor.apply(
            Action::BarPress {
                target: BarTarget::End(0),
                at: secs(10.0),
            },
            &mut player,
        );
        assert_eq!(
            kept(&editor),
            [(3.0, 10.0)],
            "a missed release is a release"
        );
        editor.apply(Action::BarDrag { at: secs(8.0) }, &mut player);
        editor.apply(Action::BarRelease, &mut player);
        assert_eq!(kept(&editor), [(3.0, 8.0)]);
        assert!(!editor.current_clip().unwrap().edit.excluded);
    }

    #[test]
    fn undo_and_redo_show_the_clip_they_change() {
        let (mut editor, mut player, _dir) = setup(three_clips());
        editor.apply(Action::ToggleExclude, &mut player);
        editor.apply(Action::NextClip, &mut player);
        editor.apply(Action::Undo, &mut player);
        assert_eq!(editor.current_index(), 0);
        assert!(!editor.current_clip().unwrap().edit.excluded);
        editor.apply(Action::Redo, &mut player);
        assert!(editor.current_clip().unwrap().edit.excluded);
        editor.take_notices();
        editor.apply(Action::Redo, &mut player);
        assert_eq!(notices(&mut editor), ["Nothing to redo"]);
    }

    #[test]
    fn unplayable_clips_are_shown_but_not_played() {
        let mut clips = three_clips();
        clips[1].media = Media::Unreadable("invalid data".into());
        let (mut editor, mut player, _dir) = setup(clips);
        editor.apply(Action::NextClip, &mut player);
        assert!(player.clip.is_none());
        editor.apply(Action::TogglePlay, &mut player);
        assert!(!player.playing);
        assert!(editor.take_notices().last().unwrap().is_error);
        editor.apply(
            Action::BarPress {
                target: BarTarget::Start(0),
                at: secs(1.0),
            },
            &mut player,
        );
        assert_eq!(editor.drag_target(), None, "nothing to trim");
    }

    #[test]
    fn an_empty_project_ignores_actions() {
        let (mut editor, mut player, dir) = setup(Vec::new());
        for action in [
            Action::TogglePlay,
            Action::NextClip,
            Action::ToggleExclude,
            Action::Undo,
            Action::Save,
        ] {
            editor.apply(action, &mut player);
        }
        assert!(editor.take_notices().is_empty());
        assert!(player.clip.is_none());
        assert!(!dir.path().join("test.ave").exists());
    }

    #[test]
    fn save_failures_are_reported() {
        let (mut editor, mut player, dir) = setup(three_clips());
        fs::create_dir(dir.path().join("test.ave")).unwrap(); // a folder is in the way
        editor.apply(Action::ToggleExclude, &mut player);
        let notices = editor.take_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.is_error && notice.text.starts_with("Could not save"))
        );
    }
}
