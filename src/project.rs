//! The project: every video of a folder, in playback order, with its edits.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::media::{MediaInfo, RecordingDate};
pub use crate::project_file::Section;
use crate::project_file::{self, Document, EXTENSION, Entry};
use crate::scan::Subfolders;
use crate::util::natural_cmp;

/// Shortest part of a video that can be kept.
pub const MIN_CLIP_LENGTH: Duration = Duration::from_millis(100);

/// An end point this close to the end of the video means "until the end"
/// (absorbs the millisecond rounding of the project file).
const END_TOLERANCE: Duration = Duration::from_millis(1);

/// Number of edits that can be undone.
const HISTORY_LIMIT: usize = 1000;

/// Where a project lives: its folder, and its project file in that folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectLocation {
    pub root: PathBuf,
    /// May not exist yet: it is written on the first edit.
    pub file: PathBuf,
}

impl ProjectLocation {
    /// Finds the project for `target`: a project file, a folder (using its first
    /// `*.ave` file, or `<folder name>.ave` once something is saved), or any file
    /// inside a project folder.
    pub fn resolve(target: &Path) -> io::Result<Self> {
        let target = fs::canonicalize(target)?;
        if target.is_dir() {
            return Self::for_folder(target);
        }
        let parent = target.parent().map(Path::to_path_buf).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a project folder or project file",
            )
        })?;
        if has_project_extension(&target) {
            Ok(Self {
                root: parent,
                file: target,
            })
        } else {
            Self::for_folder(parent)
        }
    }

    fn for_folder(root: PathBuf) -> io::Result<Self> {
        let file = match project_file_in(&root)? {
            Some(file) => file,
            None => default_project_file(&root),
        };
        Ok(Self { root, file })
    }

    /// The project's name: its folder's name.
    pub fn name(&self) -> String {
        self.root.file_name().map_or_else(
            || self.root.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    /// How the project file refers to `path`: relative to the project folder
    /// with `/` separators, or absolute when outside of it.
    pub fn key_for(&self, path: &Path) -> String {
        match path.strip_prefix(&self.root) {
            Ok(relative) => relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => path.to_string_lossy().into_owned(),
        }
    }

    /// The file a key (or a hand-written path) refers to.
    pub fn path_for(&self, key: &str) -> PathBuf {
        let path = Path::new(key);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        }
    }

    /// The canonical key of a hand-written path: `./a//b.mp4` gives `a/b.mp4`,
    /// and absolute paths inside the project folder become relative.
    pub fn normalize_key(&self, written: &str) -> String {
        let path: PathBuf = self
            .path_for(written)
            .components()
            .filter(|component| *component != Component::CurDir)
            .collect();
        self.key_for(&path)
    }
}

/// The project file of `folder`: its first `*.ave` file by name, if any.
fn project_file_in(folder: &Path) -> io::Result<Option<PathBuf>> {
    let mut project_files: Vec<PathBuf> = fs::read_dir(folder)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| has_project_extension(path) && path.is_file() && !is_hidden(path))
        .collect();
    project_files.sort();
    Ok(project_files.into_iter().next())
}

/// `<folder name>.ave`, the project file written in a folder without one.
fn default_project_file(folder: &Path) -> PathBuf {
    let name = folder
        .file_name()
        .map_or("project".into(), |name| name.to_string_lossy());
    folder.join(format!("{name}.{EXTENSION}"))
}

fn has_project_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

/// The user's edits of one clip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipEdit {
    /// The sections of the video that play, in order and apart from each
    /// other; never none. Only the last one may go on to the end of the
    /// video (`None` end).
    pub sections: Vec<Section>,
    /// Excluded clips are skipped during playback.
    pub excluded: bool,
}

impl Default for ClipEdit {
    /// The whole video, included.
    fn default() -> Self {
        Self {
            sections: vec![Section::WHOLE],
            excluded: false,
        }
    }
}

impl ClipEdit {
    pub fn from_entry(entry: &Entry) -> Self {
        Self {
            sections: entry.sections.clone(),
            excluded: entry.excluded,
        }
    }

    /// The sections `[start, end)` of a video lasting `duration`.
    pub fn parts(&self, duration: Duration) -> Vec<(Duration, Duration)> {
        self.sections
            .iter()
            .map(|section| {
                let end = section.end.unwrap_or(duration).min(duration);
                (section.start.min(end), end)
            })
            .collect()
    }

    /// From the start of the first section to the end of the last one.
    pub fn span(&self, duration: Duration) -> (Duration, Duration) {
        let parts = self.parts(duration);
        (
            parts.first().map_or(Duration::ZERO, |&(start, _)| start),
            parts.last().map_or(duration, |&(_, end)| end),
        )
    }

    /// Makes the sections valid for a video lasting `duration`: inside the
    /// video, at least [`MIN_CLIP_LENGTH`] long, and in order. Sections that
    /// overlap or touch become one.
    pub fn normalized(&self, duration: Duration) -> Self {
        let min_length = MIN_CLIP_LENGTH.min(duration);
        let mut parts: Vec<(Duration, Duration)> = self
            .sections
            .iter()
            .map(|section| {
                let start = section.start.min(duration - min_length);
                let end = section
                    .end
                    .unwrap_or(duration)
                    .min(duration)
                    .max(start + min_length);
                (start, end)
            })
            .collect();
        parts.sort_by_key(|&(start, _)| start);
        let mut joined: Vec<(Duration, Duration)> = Vec::with_capacity(parts.len());
        for (start, end) in parts {
            match joined.last_mut() {
                Some(last) if start <= last.1 + END_TOLERANCE => last.1 = last.1.max(end),
                _ => joined.push((start, end)),
            }
        }
        if joined.is_empty() {
            joined.push((Duration::ZERO, duration));
        }
        Self::from_parts(&joined, self.excluded, duration)
    }

    /// The edit keeping `parts` (in order, apart from each other) of a video
    /// lasting `duration`.
    pub fn from_parts(parts: &[(Duration, Duration)], excluded: bool, duration: Duration) -> Self {
        let last = parts.len().saturating_sub(1);
        let sections = parts
            .iter()
            .enumerate()
            .map(|(index, &(start, end))| Section {
                start,
                // The last one may go on to the end of the video.
                end: (index < last || end + END_TOLERANCE < duration).then_some(end),
            })
            .collect();
        Self { sections, excluded }
    }

    /// Moves the start of section `index`, keeping it after the end of the
    /// section before, and [`MIN_CLIP_LENGTH`] before its own end. Sections
    /// that come to touch are left apart (until [`ClipEdit::normalized`]),
    /// so that a dragged section stays where it is in the list.
    pub fn with_start(&self, index: usize, start: Duration, duration: Duration) -> Self {
        let mut parts = self.parts(duration);
        let Some(&(_, end)) = parts.get(index) else {
            return self.clone();
        };
        let floor = index
            .checked_sub(1)
            .map_or(Duration::ZERO, |before| parts[before].1);
        let ceiling = end.saturating_sub(MIN_CLIP_LENGTH).max(floor);
        parts[index].0 = start.clamp(floor, ceiling);
        Self::from_parts(&parts, self.excluded, duration)
    }

    /// Moves the end of section `index`, keeping it before the start of the
    /// next section, and [`MIN_CLIP_LENGTH`] after its own start (see
    /// [`ClipEdit::with_start`]).
    pub fn with_end(&self, index: usize, end: Duration, duration: Duration) -> Self {
        let mut parts = self.parts(duration);
        let Some(&(start, _)) = parts.get(index) else {
            return self.clone();
        };
        let ceiling = parts.get(index + 1).map_or(duration, |&(next, _)| next);
        let floor = (start + MIN_CLIP_LENGTH).min(ceiling);
        parts[index].1 = end.clamp(floor, ceiling);
        Self::from_parts(&parts, self.excluded, duration)
    }

    /// The same edit, keeping the whole video.
    pub fn untrimmed(&self) -> Self {
        Self {
            sections: vec![Section::WHOLE],
            excluded: self.excluded,
        }
    }

    pub fn is_trimmed(&self) -> bool {
        self.sections != [Section::WHOLE]
    }
}

/// The project file of a sub-folder, read when the project was opened: it
/// holds the edits of the videos of that folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnerFile {
    pub folder: PathBuf,
    pub file: PathBuf,
    /// Its own `subfolders` line (used when that folder is opened), kept.
    pub subfolders: Option<Subfolders>,
}

/// What is known about a clip's file.
#[derive(Debug, Clone, PartialEq)]
pub enum Media {
    /// Not read yet: the project is still being opened.
    Pending,
    Ready(MediaInfo),
    /// ffprobe could not read the file: the reason.
    Unreadable(String),
    /// Listed in the project file, but not found on disk.
    Missing,
}

/// One video of the project.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    /// How the project file refers to the video.
    pub key: String,
    pub path: PathBuf,
    pub media: Media,
    /// The date that orders the clip; unknown for missing files.
    pub date: Option<RecordingDate>,
    pub edit: ClipEdit,
}

impl Clip {
    pub fn info(&self) -> Option<&MediaInfo> {
        match &self.media {
            Media::Ready(info) => Some(info),
            Media::Pending | Media::Unreadable(_) | Media::Missing => None,
        }
    }

    /// Still being read (the project is being opened).
    pub fn is_pending(&self) -> bool {
        self.media == Media::Pending
    }

    /// Plays, or will once read: not excluded, and not known to be unreadable.
    pub fn may_play(&self) -> bool {
        !self.edit.excluded && (self.is_pending() || self.info().is_some())
    }

    pub fn duration(&self) -> Option<Duration> {
        self.info().map(|info| info.duration)
    }

    /// From the start of the first section to the end of the last one.
    pub fn span(&self) -> Option<(Duration, Duration)> {
        self.duration().map(|duration| self.edit.span(duration))
    }

    /// The parts of the video that play: its sections, `[start, end)`.
    pub fn kept_parts(&self) -> Vec<(Duration, Duration)> {
        self.duration()
            .map(|duration| self.edit.parts(duration))
            .unwrap_or_default()
    }

    /// How long the clip plays.
    pub fn kept_duration(&self) -> Option<Duration> {
        self.duration()?;
        Some(
            self.kept_parts()
                .iter()
                .map(|(start, end)| *end - *start)
                .sum(),
        )
    }

    pub fn frame_duration(&self) -> Option<Duration> {
        self.info()
            .map(|info| info.video.frame_rate.frame_duration())
    }

    /// Whether the user changed anything about the clip (a read of a video
    /// listed several times counts too).
    fn is_edited(&self) -> bool {
        self.edit.is_trimmed() || self.edit.excluded
    }

    /// Played when the project plays: readable and not excluded.
    pub fn is_playable(&self) -> bool {
        !self.edit.excluded && self.info().is_some()
    }

    /// The clip as a line of the project file (with an explicit end point).
    pub fn to_entry(&self) -> Entry {
        let mut sections = self.edit.sections.clone();
        if let Some(last) = sections.last_mut() {
            last.end = last.end.or(self.duration());
        }
        Entry {
            path: self.key.clone(),
            sections,
            excluded: self.edit.excluded,
        }
    }

    fn normalize(&self, edit: ClipEdit) -> ClipEdit {
        match self.duration() {
            Some(duration) => edit.normalized(duration),
            None => edit,
        }
    }

    /// Makes the edit valid for the video's length.
    fn make_valid(&mut self) {
        if let Some(duration) = self.duration() {
            self.edit = self.edit.normalized(duration);
        }
    }
}

/// Oldest recordings first; clips of unknown date (missing files) last; equal
/// dates by file name. Reads of the same video compare equal: the (stable)
/// sort keeps them in the order of the project file.
fn playback_order(a: &Clip, b: &Clip) -> Ordering {
    let by_date = match (&a.date, &b.date) {
        (Some(a), Some(b)) => a.time.cmp(&b.time),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    by_date.then_with(|| natural_cmp(&a.key, &b.key))
}

/// Names a clip for as long as the project is open, wherever it moves (clips
/// move when the dates of videos still being read arrive).
type ClipId = u64;

#[derive(Debug, Clone, PartialEq)]
enum Change {
    Edit {
        clip: ClipId,
        before: ClipEdit,
        after: ClipEdit,
    },
    /// The clip `id` was inserted right after `source` (a second read of its
    /// video).
    Insert {
        id: ClipId,
        source: ClipId,
        clip: Box<Clip>,
    },
}

#[derive(Debug, Default)]
struct History {
    undo: Vec<Change>,
    redo: Vec<Change>,
}

impl History {
    fn record(&mut self, change: Change) {
        if self.undo.len() == HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(change);
        self.redo.clear();
    }
}

/// Every video of a folder, in playback order, with its edits.
#[derive(Debug)]
pub struct Project {
    location: ProjectLocation,
    clips: Vec<Clip>,
    /// The id of each clip, in the same order.
    ids: Vec<ClipId>,
    next_id: ClipId,
    /// How deep the videos are looked for (saved in the project file).
    subfolders: Subfolders,
    /// The project files of sub-folders read on opening.
    inner_files: Vec<InnerFile>,
    history: History,
}

impl Project {
    /// Puts `clips` in playback order (by date) and makes their edits valid.
    pub fn new(location: ProjectLocation, mut clips: Vec<Clip>) -> Self {
        for clip in &mut clips {
            clip.make_valid();
        }
        clips.sort_by(playback_order);
        let ids = (0..clips.len() as ClipId).collect();
        Self {
            location,
            next_id: clips.len() as ClipId,
            clips,
            ids,
            subfolders: Subfolders::All,
            inner_files: Vec::new(),
            history: History::default(),
        }
    }

    /// The same project, whose sub-folders' project files are `inner_files`.
    pub fn with_inner_files(self, inner_files: Vec<InnerFile>) -> Self {
        Self {
            inner_files,
            ..self
        }
    }

    /// Every project file the project was read from (the folder's own first),
    /// to notice when another program changes one.
    pub fn project_files(&self) -> Vec<PathBuf> {
        let mut files = vec![self.location.file.clone()];
        files.extend(self.inner_files.iter().map(|inner| inner.file.clone()));
        files
    }

    /// Where the clip `id` is now.
    fn index_of(&self, id: ClipId) -> Option<usize> {
        self.ids.iter().position(|&other| other == id)
    }

    /// Puts the clips back in playback order (stable: reads of a video keep
    /// their order).
    fn sort(&mut self) {
        let mut pairs: Vec<(ClipId, Clip)> = self.ids.drain(..).zip(self.clips.drain(..)).collect();
        pairs.sort_by(|(_, a), (_, b)| playback_order(a, b));
        (self.ids, self.clips) = pairs.into_iter().unzip();
    }

    /// What reading the video `key` found, for every read of it that was
    /// waiting for it. The clips then move to their place in playback order.
    /// Returns false when no clip was waiting for it.
    pub fn set_media(&mut self, key: &str, media: &Media, date: Option<RecordingDate>) -> bool {
        let mut changed = false;
        for clip in &mut self.clips {
            if clip.key == key && clip.is_pending() {
                clip.media = media.clone();
                clip.date = date;
                clip.make_valid();
                changed = true;
            }
        }
        if changed {
            self.sort();
        }
        changed
    }

    /// Whether some videos are still being read.
    pub fn is_reading(&self) -> bool {
        self.clips.iter().any(Clip::is_pending)
    }

    /// Videos that will not be read after all: they become unreadable.
    pub fn stop_reading(&mut self, reason: &str) {
        for clip in &mut self.clips {
            if clip.is_pending() {
                clip.media = Media::Unreadable(reason.to_string());
            }
        }
    }

    /// Whether the first clip to play is read, so that playback can start
    /// while the other videos are still being read.
    pub fn first_clip_is_read(&self) -> bool {
        self.clips
            .iter()
            .find(|clip| clip.may_play())
            .is_none_or(|clip| !clip.is_pending())
    }

    /// The same project, looking for videos down to `subfolders`.
    pub fn with_subfolders(self, subfolders: Subfolders) -> Self {
        Self { subfolders, ..self }
    }

    pub fn subfolders(&self) -> Subfolders {
        self.subfolders
    }

    pub fn location(&self) -> &ProjectLocation {
        &self.location
    }

    pub fn name(&self) -> String {
        self.location.name()
    }

    pub fn clips(&self) -> &[Clip] {
        &self.clips
    }

    pub fn clip(&self, index: usize) -> Option<&Clip> {
        self.clips.get(index)
    }

    pub fn len(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn position_of(&self, key: &str) -> Option<usize> {
        self.clips.iter().position(|clip| clip.key == key)
    }

    pub fn first_playable(&self) -> Option<usize> {
        self.clips.iter().position(Clip::is_playable)
    }

    /// The next clip that plays after `index`.
    pub fn next_playable_after(&self, index: usize) -> Option<usize> {
        (index + 1..self.clips.len()).find(|&next| self.clips[next].is_playable())
    }

    /// The next clip that plays after `index`, or will once read.
    pub fn next_to_play_after(&self, index: usize) -> Option<usize> {
        (index + 1..self.clips.len()).find(|&next| self.clips[next].may_play())
    }

    pub fn playable_count(&self) -> usize {
        self.clips.iter().filter(|clip| clip.is_playable()).count()
    }

    /// Total length of the project as it plays.
    pub fn playable_duration(&self) -> Duration {
        self.clips
            .iter()
            .filter(|clip| clip.is_playable())
            .filter_map(Clip::kept_duration)
            .sum()
    }

    /// Changes a clip's edit (made valid first). Returns false if nothing changed.
    pub fn set_edit(&mut self, index: usize, edit: ClipEdit) -> bool {
        let Some(clip) = self.clips.get_mut(index) else {
            return false;
        };
        let edit = clip.normalize(edit);
        if edit == clip.edit {
            return false;
        }
        let change = Change::Edit {
            clip: self.ids[index],
            before: std::mem::replace(&mut clip.edit, edit.clone()),
            after: edit,
        };
        self.history.record(change);
        true
    }

    /// Adds another read of the clip at `index` (same video, same edit) right
    /// after it, so that the video can be cut into several parts. Returns the
    /// new clip's index.
    pub fn duplicate(&mut self, index: usize) -> Option<usize> {
        let clip = self.clips.get(index)?.clone();
        let (at, id, source) = (index + 1, self.next_id, self.ids[index]);
        self.next_id += 1;
        self.clips.insert(at, clip.clone());
        self.ids.insert(at, id);
        self.history.record(Change::Insert {
            id,
            source,
            clip: Box::new(clip),
        });
        Some(at)
    }

    /// Which read of its video the clip at `index` is, and how many there
    /// are: `Some((2, 3))` for the second of three; `None` for a single read.
    pub fn read_number(&self, index: usize) -> Option<(usize, usize)> {
        let key = &self.clips.get(index)?.key;
        let same = |clip: &&Clip| &clip.key == key;
        let total = self.clips.iter().filter(same).count();
        let number = self.clips[..=index].iter().filter(same).count();
        (total > 1).then_some((number, total))
    }

    /// The index of the `number`th read (from 1) of the video `key`.
    pub fn position_of_read(&self, key: &str, number: usize) -> Option<usize> {
        self.clips
            .iter()
            .enumerate()
            .filter(|(_, clip)| clip.key == key)
            .nth(number.checked_sub(1)?)
            .map(|(index, _)| index)
    }

    /// Reverts the last change; returns the index of the clip to show: the
    /// one changed, or the one a removed read was copied from.
    pub fn undo(&mut self) -> Option<usize> {
        let change = self.history.undo.pop()?;
        let shown = match &change {
            Change::Edit { clip, before, .. } => {
                let index = self.index_of(*clip)?;
                self.clips[index].edit.clone_from(before);
                index
            }
            Change::Insert { id, source, .. } => {
                let index = self.index_of(*id)?;
                self.clips.remove(index);
                self.ids.remove(index);
                self.index_of(*source)?
            }
        };
        self.history.redo.push(change);
        Some(shown)
    }

    /// Re-applies the last undone change; returns the index of the clip it
    /// changed.
    pub fn redo(&mut self) -> Option<usize> {
        let change = self.history.redo.pop()?;
        let shown = match &change {
            Change::Edit { clip, after, .. } => {
                let index = self.index_of(*clip)?;
                self.clips[index].edit.clone_from(after);
                index
            }
            Change::Insert { id, source, clip } => {
                let index = self.index_of(*source)? + 1;
                let mut clip = (**clip).clone();
                // The video may have been read since the copy was made.
                if let Some(read) = self.clips.get(index - 1) {
                    (clip.media, clip.date) = (read.media.clone(), read.date);
                }
                self.clips.insert(index, clip);
                self.ids.insert(index, *id);
                index
            }
        };
        self.history.undo.push(change);
        Some(shown)
    }

    /// The project file's lines, in playback order.
    pub fn entries(&self) -> Vec<Entry> {
        self.clips.iter().map(Clip::to_entry).collect()
    }

    /// The folder whose project file holds the edits of the video at `path`:
    /// the video's own folder, or the deepest one above it that is part of the
    /// project and still exists. Videos outside the project folder: its own.
    fn home_folder(&self, path: &Path) -> PathBuf {
        let root = &self.location.root;
        let Some(folders) = path.strip_prefix(root).ok().and_then(Path::parent) else {
            return root.clone();
        };
        let mut home = root.clone();
        for (level, folder) in folders.components().enumerate() {
            let deeper = home.join(folder);
            if !self.subfolders.includes(level + 1) || !deeper.is_dir() {
                break;
            }
            home = deeper;
        }
        home
    }

    /// Writes the edits: each video's line goes into the project file of its
    /// own folder (see [`Project::home_folder`]), with its path relative to
    /// that folder, so that opening that folder alone finds them too. The
    /// project folder's file is always written (with how deep to look); a
    /// sub-folder's only once one of its clips is edited, or if it has one.
    /// Each file is written atomically. Returns the files written.
    pub fn save(&self) -> io::Result<Vec<PathBuf>> {
        let root = &self.location.root;
        let mut reads: HashMap<&str, usize> = HashMap::new();
        for clip in &self.clips {
            *reads.entry(clip.key.as_str()).or_default() += 1;
        }
        let mut folders: BTreeMap<PathBuf, Vec<&Clip>> = BTreeMap::new();
        folders.insert(root.clone(), Vec::new());
        for clip in &self.clips {
            folders
                .entry(self.home_folder(&clip.path))
                .or_default()
                .push(clip);
        }
        let mut written = Vec::new();
        for (folder, clips) in &folders {
            let (file, subfolders) = if folder == root {
                (self.location.file.clone(), Some(self.subfolders))
            } else {
                let known = self
                    .inner_files
                    .iter()
                    .find(|inner| inner.folder == *folder);
                let existing = match known {
                    Some(inner) => Some(inner.file.clone()),
                    None => project_file_in(folder)?,
                };
                let edited = clips
                    .iter()
                    .any(|clip| clip.is_edited() || reads[clip.key.as_str()] > 1);
                let file = match existing {
                    Some(file) => file,
                    None if edited => default_project_file(folder),
                    None => continue,
                };
                let level = folder
                    .strip_prefix(root)
                    .map_or(0, |relative| relative.components().count());
                let subfolders = match known {
                    Some(inner) => inner.subfolders,
                    None => Some(self.subfolders.below(level)),
                };
                (file, subfolders)
            };
            let here = ProjectLocation {
                root: folder.clone(),
                file: file.clone(),
            };
            let entries = clips
                .iter()
                .map(|clip| Entry {
                    path: if folder == root {
                        clip.key.clone()
                    } else {
                        here.key_for(&clip.path)
                    },
                    ..clip.to_entry()
                })
                .collect();
            write_document(
                &file,
                &Document {
                    subfolders,
                    entries,
                },
            )?;
            written.push(file);
        }
        Ok(written)
    }
}

/// Writes a project file atomically: a crash never leaves half a file.
fn write_document(file: &Path, document: &Document) -> io::Result<()> {
    let temporary = file.with_extension(format!("{EXTENSION}.tmp"));
    fs::write(&temporary, project_file::serialize_document(document))?;
    fs::rename(&temporary, file).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::media::{DateSource, FrameRate, VideoInfo};
    use chrono::{DateTime, Utc};

    /// Exact to the millisecond, so that test values compare without float noise.
    pub(crate) fn secs(seconds: f64) -> Duration {
        Duration::from_millis((seconds * 1000.0).round() as u64)
    }

    pub(crate) fn media_info(duration: Duration) -> MediaInfo {
        MediaInfo {
            duration,
            video: VideoInfo {
                stream_index: 0,
                codec: "h264".into(),
                width: 640,
                height: 480,
                frame_rate: FrameRate::new(25, 1).unwrap(),
                progressive: true,
                bit_rate: None,
            },
            has_audio: true,
            recorded: None,
        }
    }

    fn date(timestamp: i64) -> Option<RecordingDate> {
        Some(RecordingDate {
            time: DateTime::<Utc>::from_timestamp(timestamp, 0).unwrap(),
            source: DateSource::Metadata,
        })
    }

    /// A readable clip of `duration` seconds recorded at `timestamp`.
    pub(crate) fn clip(key: &str, duration: f64, timestamp: i64) -> Clip {
        Clip {
            key: key.into(),
            path: PathBuf::from("/project").join(key),
            media: Media::Ready(media_info(secs(duration))),
            date: date(timestamp),
            edit: ClipEdit::default(),
        }
    }

    /// An edit keeping `sections` of the video: (start, end) in seconds,
    /// `None` for the end of the video.
    pub(crate) fn edit(sections: &[(f64, Option<f64>)]) -> ClipEdit {
        ClipEdit {
            sections: sections
                .iter()
                .map(|&(start, end)| Section {
                    start: secs(start),
                    end: end.map(secs),
                })
                .collect(),
            excluded: false,
        }
    }

    pub(crate) fn location(root: &Path) -> ProjectLocation {
        ProjectLocation {
            root: root.to_path_buf(),
            file: root.join("test.ave"),
        }
    }

    pub(crate) fn project(clips: Vec<Clip>) -> Project {
        Project::new(location(Path::new("/project")), clips)
    }

    fn keys(project: &Project) -> Vec<&str> {
        project
            .clips()
            .iter()
            .map(|clip| clip.key.as_str())
            .collect()
    }

    #[test]
    fn normalizing_keeps_trims_inside_the_video_and_in_order() {
        let duration = secs(10.0);
        let one = |start: f64, end: Option<f64>| edit(&[(start, end)]);
        assert_eq!(
            one(2.0, Some(5.0)).normalized(duration),
            one(2.0, Some(5.0))
        );
        assert_eq!(
            one(2.0, Some(12.0)).normalized(duration),
            one(2.0, None),
            "end past the video"
        );
        let mut almost_the_end = one(2.0, None);
        almost_the_end.sections[0].end = Some(Duration::from_micros(9_999_500));
        assert_eq!(
            almost_the_end.normalized(duration),
            one(2.0, None),
            "within the rounding tolerance"
        );
        assert_eq!(
            one(15.0, None).normalized(duration),
            one(9.9, None),
            "start past the video"
        );
        assert_eq!(
            one(5.0, Some(3.0)).normalized(duration),
            one(5.0, Some(5.1)),
            "end before start"
        );
        let tiny = secs(0.05);
        assert_eq!(
            one(1.0, Some(2.0)).normalized(tiny),
            one(0.0, None),
            "video shorter than the minimum"
        );
        assert_eq!(
            ClipEdit {
                sections: Vec::new(),
                excluded: true
            }
            .normalized(duration),
            ClipEdit {
                excluded: true,
                ..ClipEdit::default()
            },
            "no section: the whole video"
        );
    }

    #[test]
    fn sections_are_put_in_order_and_joined_when_they_meet() {
        let duration = secs(10.0);
        assert_eq!(
            edit(&[(6.0, None), (1.0, Some(2.0))]).normalized(duration),
            edit(&[(1.0, Some(2.0)), (6.0, None)]),
            "in order"
        );
        assert_eq!(
            edit(&[
                (0.0, Some(3.0)),
                (2.0, Some(4.0)),
                (4.0, Some(5.0)),
                (7.0, None)
            ])
            .normalized(duration),
            edit(&[(0.0, Some(5.0)), (7.0, None)]),
            "overlapping and touching sections become one"
        );
        assert_eq!(
            edit(&[(1.0, None), (3.0, Some(4.0))]).normalized(duration),
            edit(&[(1.0, None)]),
            "a section to the end of the video takes in those after it"
        );
        assert_eq!(
            edit(&[(1.0, Some(2.0)), (2.05, Some(2.1))]).normalized(duration),
            edit(&[(1.0, Some(2.0)), (2.05, Some(2.15))]),
            "a short gap stays, a short section is made longer"
        );
        let sections = edit(&[(1.0, Some(2.0)), (5.0, None)]);
        assert_eq!(
            sections.parts(duration),
            [(secs(1.0), secs(2.0)), (secs(5.0), secs(10.0))]
        );
        assert_eq!(sections.span(duration), (secs(1.0), secs(10.0)));
        assert!(sections.is_trimmed());
    }

    #[test]
    fn moving_one_trim_point_keeps_the_other() {
        let duration = secs(10.0);
        let excluded = |mut edit: ClipEdit| {
            edit.excluded = true;
            edit
        };
        let trimmed = excluded(edit(&[(2.0, Some(8.0))]));
        assert_eq!(
            trimmed.with_start(0, secs(3.0), duration),
            excluded(edit(&[(3.0, Some(8.0))]))
        );
        assert_eq!(
            trimmed.with_start(0, secs(9.0), duration),
            excluded(edit(&[(7.9, Some(8.0))])),
            "stops before the end"
        );
        assert_eq!(
            trimmed.with_end(0, secs(6.0), duration),
            excluded(edit(&[(2.0, Some(6.0))]))
        );
        assert_eq!(
            trimmed.with_end(0, secs(1.0), duration),
            excluded(edit(&[(2.0, Some(2.1))])),
            "stops after the start"
        );
        assert_eq!(
            trimmed.with_end(0, secs(10.0), duration),
            excluded(edit(&[(2.0, None)])),
            "back to the end of the video"
        );
        assert_eq!(
            trimmed.with_end(3, secs(1.0), duration),
            trimmed,
            "no such section"
        );
        assert_eq!(trimmed.untrimmed(), excluded(ClipEdit::default()));
        assert!(trimmed.is_trimmed());
        assert!(!trimmed.untrimmed().is_trimmed());
    }

    #[test]
    fn a_moved_trim_point_stops_at_the_next_section() {
        let duration = secs(10.0);
        let sections = edit(&[(1.0, Some(2.0)), (4.0, Some(6.0)), (8.0, None)]);
        assert_eq!(
            sections.with_start(1, secs(0.5), duration),
            edit(&[(1.0, Some(2.0)), (2.0, Some(6.0)), (8.0, None)]),
            "touching the section before, not joined yet"
        );
        assert_eq!(
            sections.with_end(1, secs(9.0), duration),
            edit(&[(1.0, Some(2.0)), (4.0, Some(8.0)), (8.0, None)])
        );
        assert_eq!(
            sections.with_end(2, secs(9.0), duration),
            edit(&[(1.0, Some(2.0)), (4.0, Some(6.0)), (8.0, Some(9.0))])
        );
        assert_eq!(
            sections
                .with_start(1, secs(0.5), duration)
                .normalized(duration),
            edit(&[(1.0, Some(6.0)), (8.0, None)]),
            "joined once kept"
        );
    }

    #[test]
    fn clips_play_oldest_first_then_by_name() {
        let mut missing = clip("lost.mp4", 1.0, 0);
        missing.media = Media::Missing;
        missing.date = None;
        let project = project(vec![
            missing,
            clip("b/clip10.mp4", 1.0, 200),
            clip("new.mp4", 1.0, 300),
            clip("b/clip9.mp4", 1.0, 200),
            clip("old.mp4", 1.0, 100),
        ]);
        assert_eq!(
            keys(&project),
            [
                "old.mp4",
                "b/clip9.mp4",
                "b/clip10.mp4",
                "new.mp4",
                "lost.mp4"
            ]
        );
    }

    #[test]
    fn playback_skips_excluded_and_unplayable_clips() {
        let mut excluded = clip("2.mp4", 4.0, 2);
        excluded.edit.excluded = true;
        let mut unreadable = clip("3.mp4", 4.0, 3);
        unreadable.media = Media::Unreadable("broken".into());
        let mut trimmed = clip("4.mp4", 10.0, 4);
        trimmed.edit = edit(&[(1.0, Some(3.5))]);
        let mut sections = clip("5.mp4", 10.0, 5);
        sections.edit = edit(&[(1.0, Some(2.0)), (5.0, None)]);
        let project = project(vec![
            clip("1.mp4", 4.0, 1),
            excluded,
            unreadable,
            trimmed,
            sections,
        ]);

        assert_eq!(project.first_playable(), Some(0));
        assert_eq!(project.next_playable_after(0), Some(3));
        assert_eq!(project.next_playable_after(4), None);
        assert_eq!(project.playable_count(), 3);
        assert_eq!(project.playable_duration(), secs(4.0 + 2.5 + 1.0 + 5.0));
        assert_eq!(project.position_of("3.mp4"), Some(2));
    }

    #[test]
    fn edits_can_be_undone_and_redone() {
        let mut project = project(vec![clip("a.mp4", 10.0, 1), clip("b.mp4", 10.0, 2)]);
        let trimmed = edit(&[(1.0, None)]);
        assert!(project.set_edit(1, trimmed.clone()));
        assert!(
            !project.set_edit(1, trimmed.clone()),
            "no change, nothing recorded"
        );
        assert!(project.set_edit(
            0,
            ClipEdit {
                excluded: true,
                ..ClipEdit::default()
            }
        ));

        assert_eq!(project.undo(), Some(0));
        assert!(!project.clips()[0].edit.excluded);
        assert_eq!(project.undo(), Some(1));
        assert_eq!(project.clips()[1].edit, ClipEdit::default());
        assert_eq!(project.undo(), None);

        assert_eq!(project.redo(), Some(1));
        assert_eq!(project.clips()[1].edit, trimmed);
        assert!(project.set_edit(1, ClipEdit::default()));
        assert_eq!(project.redo(), None, "a new edit clears the redo history");
    }

    #[test]
    fn a_video_can_be_read_several_times() {
        let mut project = project(vec![clip("a.mp4", 10.0, 1), clip("b.mp4", 10.0, 2)]);
        let trimmed = edit(&[(1.0, None)]);
        project.set_edit(0, trimmed.clone());
        assert_eq!(project.read_number(0), None, "a single read");

        assert_eq!(project.duplicate(0), Some(1));
        assert_eq!(keys(&project), ["a.mp4", "a.mp4", "b.mp4"]);
        assert_eq!(project.clips()[1].edit, trimmed, "the copy keeps the trim");
        assert_eq!(project.read_number(0), Some((1, 2)));
        assert_eq!(project.read_number(1), Some((2, 2)));
        assert_eq!(project.position_of_read("a.mp4", 2), Some(1));
        assert_eq!(project.position_of_read("a.mp4", 3), None);

        // Each read has its own edit, undone separately.
        project.set_edit(1, ClipEdit::default());
        assert_eq!(project.clips()[0].edit, trimmed);
        assert_eq!(project.undo(), Some(1));
        assert_eq!(project.undo(), Some(0), "shows the read it was copied from");
        assert_eq!(keys(&project), ["a.mp4", "b.mp4"]);
        assert_eq!(project.redo(), Some(1));
        assert_eq!(keys(&project), ["a.mp4", "a.mp4", "b.mp4"]);
        assert_eq!(project.duplicate(9), None, "no such clip");
    }

    #[test]
    fn history_follows_clips_moved_by_videos_read_late() {
        let mut pending = clip("late.mp4", 10.0, 3);
        pending.media = Media::Pending;
        let mut project = project(vec![
            clip("a.mp4", 10.0, 1),
            clip("b.mp4", 10.0, 2),
            pending,
        ]);
        let trimmed = edit(&[(1.0, None)]);
        project.set_edit(1, trimmed.clone()); // b.mp4
        assert_eq!(project.duplicate(0), Some(1)); // a.mp4, read twice
        assert_eq!(keys(&project), ["a.mp4", "a.mp4", "b.mp4", "late.mp4"]);
        assert_eq!(project.next_to_play_after(2), Some(3), "waits for late.mp4");
        assert_eq!(project.next_playable_after(2), None);

        // The late video was recorded first: it moves to the front.
        assert!(project.set_media("late.mp4", &Media::Ready(media_info(secs(5.0))), date(0)));
        assert_eq!(keys(&project), ["late.mp4", "a.mp4", "a.mp4", "b.mp4"]);
        assert!(!project.is_reading());

        assert_eq!(
            project.undo(),
            Some(1),
            "the copy goes, its source is shown"
        );
        assert_eq!(keys(&project), ["late.mp4", "a.mp4", "b.mp4"]);
        assert_eq!(project.undo(), Some(2), "b.mp4, where it is now");
        assert_eq!(project.clips()[2].edit, ClipEdit::default());
        assert_eq!(project.redo(), Some(2));
        assert_eq!(project.clips()[2].edit, trimmed);
        assert_eq!(project.redo(), Some(2));
        assert_eq!(keys(&project), ["late.mp4", "a.mp4", "a.mp4", "b.mp4"]);
    }

    #[test]
    fn several_sections_play_one_after_the_other() {
        let mut project = project(vec![clip("a.mp4", 10.0, 1)]);
        let sections = edit(&[(0.0, Some(2.0)), (5.0, None)]);
        assert!(project.set_edit(0, sections.clone()));
        let clip = &project.clips()[0];
        assert_eq!(
            clip.kept_parts(),
            [(Duration::ZERO, secs(2.0)), (secs(5.0), secs(10.0))]
        );
        assert_eq!(clip.kept_duration(), Some(secs(7.0)));
        assert_eq!(clip.span(), Some((Duration::ZERO, secs(10.0))));
        assert_eq!(
            project.entries()[0].sections,
            [
                Section {
                    start: Duration::ZERO,
                    end: Some(secs(2.0))
                },
                Section {
                    start: secs(5.0),
                    end: Some(secs(10.0))
                }
            ],
            "the last end is written"
        );
        // A copy keeps the sections; undo and redo restore them.
        project.duplicate(0);
        assert_eq!(project.clips()[1].edit, sections);
        assert_eq!(project.undo(), Some(0));
        assert_eq!(project.undo(), Some(0));
        assert_eq!(project.clips()[0].edit, ClipEdit::default());
        assert_eq!(project.redo(), Some(0));
        assert_eq!(project.clips()[0].edit, sections);
    }

    #[test]
    fn reads_of_a_video_keep_their_order() {
        let first = clip("a.mp4", 10.0, 1);
        let mut second = clip("a.mp4", 10.0, 1);
        second.edit = edit(&[(5.0, None)]);
        let project = project(vec![clip("b.mp4", 10.0, 2), first, second]);
        let starts: Vec<Duration> = project
            .clips()
            .iter()
            .map(|c| c.edit.sections[0].start)
            .collect();
        assert_eq!(starts, [Duration::ZERO, secs(5.0), Duration::ZERO]);
    }

    #[test]
    fn edits_are_made_valid() {
        let mut project = project(vec![clip("a.mp4", 10.0, 1)]);
        assert!(project.set_edit(0, edit(&[(20.0, Some(30.0)), (1.0, Some(1.05))])));
        assert_eq!(
            project.clips()[0].kept_parts(),
            [(secs(1.0), secs(1.1)), (secs(9.9), secs(10.0))]
        );
        assert!(!project.set_edit(5, ClipEdit::default()), "no such clip");
    }

    #[test]
    fn saves_every_clip_with_explicit_end_points() {
        let dir = tempfile::tempdir().unwrap();
        let mut missing = clip("gone.mp4", 1.0, 0);
        missing.media = Media::Missing;
        missing.date = None;
        missing.edit = ClipEdit {
            excluded: true,
            ..edit(&[(1.0, Some(2.0)), (3.0, None)])
        };
        let mut precise = clip("a.mp4", 1.0, 1);
        precise.media = Media::Ready(media_info(Duration::from_nanos(64_932_684_000)));
        let mut project = Project::new(location(dir.path()), vec![missing, precise]);
        project.set_edit(0, edit(&[(3.4, None)]));
        project.save().unwrap();

        let saved =
            project_file::parse(&fs::read_to_string(dir.path().join("test.ave")).unwrap()).unwrap();
        assert_eq!(
            saved,
            [
                Entry {
                    path: "a.mp4".into(),
                    sections: edit(&[(3.4, Some(64.933))]).sections,
                    excluded: false,
                },
                Entry {
                    path: "gone.mp4".into(),
                    sections: edit(&[(1.0, Some(2.0)), (3.0, None)]).sections,
                    excluded: true,
                },
            ]
        );
        assert!(!dir.path().join("test.ave.tmp").exists());
    }

    #[test]
    fn resolves_project_locations() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let folder = root.join("Summer 2003");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("clip.mp4"), b"").unwrap();

        let fresh = ProjectLocation::resolve(&folder).unwrap();
        assert_eq!(
            fresh,
            ProjectLocation {
                root: folder.clone(),
                file: folder.join("Summer 2003.ave")
            }
        );
        assert_eq!(fresh.name(), "Summer 2003");
        assert_eq!(
            ProjectLocation::resolve(&folder.join("clip.mp4")).unwrap(),
            fresh,
            "a video opens its folder"
        );

        fs::write(folder.join("b.ave"), b"").unwrap();
        fs::write(folder.join("a.AVE"), b"").unwrap();
        fs::write(folder.join(".hidden.ave"), b"").unwrap();
        assert_eq!(
            ProjectLocation::resolve(&folder).unwrap().file,
            folder.join("a.AVE")
        );
        assert_eq!(
            ProjectLocation::resolve(&folder.join("b.ave"))
                .unwrap()
                .file,
            folder.join("b.ave")
        );
        assert!(ProjectLocation::resolve(&root.join("nowhere")).is_err());
    }

    #[test]
    fn keys_are_relative_with_slashes_or_absolute() {
        let location = location(Path::new("/project"));
        assert_eq!(location.key_for(Path::new("/project/a/b.mp4")), "a/b.mp4");
        assert_eq!(
            location.key_for(Path::new("/elsewhere/c.mp4")),
            "/elsewhere/c.mp4"
        );
        assert_eq!(
            location.path_for("a/b.mp4"),
            PathBuf::from("/project/a/b.mp4")
        );
        assert_eq!(
            location.path_for("/elsewhere/c.mp4"),
            PathBuf::from("/elsewhere/c.mp4")
        );
        assert_eq!(location.normalize_key("./a//b.mp4"), "a/b.mp4");
        assert_eq!(location.normalize_key("/project/a/b.mp4"), "a/b.mp4");
        assert_eq!(
            location.normalize_key("/elsewhere/./c.mp4"),
            "/elsewhere/c.mp4"
        );
    }
}
