//! Opening a project: reading its project file, scanning its folder and probing
//! every video (in parallel, in the background).
//!
//! The project is ready before its videos are probed: its clips are
//! [`Media::Pending`] at first, ordered by file date, and each probed video is
//! reported as soon as it is read (oldest file first), so that playback can
//! start while the others are being read.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::SystemTime;

use unicode_normalization::UnicodeNormalization;

use crate::media::{self, MediaInfo, RecordingDate, Tools};
use crate::project::{Clip, ClipEdit, InnerFile, Media, Project, ProjectLocation};
use crate::project_file::{self, Document, Entry, ParseError};
use crate::scan::{self, FolderTree, Subfolders, VideoFilter};
use crate::util::{Waker, lock};

/// ffprobe runs started at the same time.
const MAX_PROBE_THREADS: usize = 8;

/// Reads a video file's metadata (ffprobe, or a fake in tests).
pub type ProbeFn<'a> = &'a (dyn Fn(&Path) -> Result<MediaInfo, String> + Sync);

/// Called with (files probed, files to probe).
pub type Progress<'a> = &'a (dyn Fn(usize, usize) + Sync);

/// Called with each video read, and how many are read so far.
pub type OnProbed<'a> = &'a (dyn Fn(ProbedFile, usize) + Sync);

/// Why a project could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("cannot open {}: {source}", path.display())]
    Open { path: PathBuf, source: io::Error },
    #[error("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("{}, {source}", path.display())]
    Invalid { path: PathBuf, source: ParseError },
}

/// News from a project being opened in the background, in this order:
/// `Started` (or `Failed`), then a `Probed` for each video, then `Finished`.
#[derive(Debug)]
pub enum LoadEvent {
    /// The project, its videos still to be read ([`Media::Pending`]).
    Started {
        project: Project,
        total: usize,
    },
    /// A video was read; `done` of the `total` are.
    Probed {
        file: ProbedFile,
        done: usize,
    },
    Finished,
    Failed(LoadError),
}

/// What probing a video found, for every clip that reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbedFile {
    pub key: String,
    pub media: Media,
    pub date: Option<RecordingDate>,
}

impl ProbedFile {
    /// Gives the clips of `project` that read this video what was found.
    pub fn apply(&self, project: &mut Project) -> bool {
        project.set_media(&self.key, &self.media, self.date)
    }
}

/// A project whose videos are known but not probed yet.
pub struct Opened {
    pub project: Project,
    /// The videos to probe, oldest file first.
    files: Vec<(String, PathBuf)>,
}

impl Opened {
    pub fn files_to_probe(&self) -> usize {
        self.files.len()
    }

    /// Probes the videos, `MAX_PROBE_THREADS` at a time, calling `on_probed`
    /// as each one is read.
    pub fn probe(&self, probe: ProbeFn<'_>, cache: &ProbeCache, on_probed: OnProbed<'_>) {
        probe_files(&self.files, probe, cache, on_probed);
    }
}

/// Everything needed to open a project.
#[derive(Clone)]
pub struct LoadRequest {
    pub target: PathBuf,
    pub tools: Tools,
    pub filter: VideoFilter,
    /// How deep to look for videos, when not what the project file says.
    pub subfolders: Option<Subfolders>,
    pub cache: ProbeCache,
}

/// A project being opened in the background. Dropping it stops the work:
/// the videos not probed yet are not probed.
pub struct LoadHandle {
    pub events: Receiver<LoadEvent>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for LoadHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// Opens a project on a background thread.
pub fn spawn(request: LoadRequest, waker: Waker) -> io::Result<LoadHandle> {
    let (sender, receiver) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&cancelled);
    thread::Builder::new()
        .name("project-loader".into())
        .spawn(move || {
            // The receiver is gone if the opening was cancelled: nothing to do.
            let send = |event: LoadEvent| {
                let _ = sender.send(event);
                waker();
            };
            let opened = match open_project(&request.target, &request.filter, request.subfolders) {
                Ok(opened) => opened,
                Err(error) => return send(LoadEvent::Failed(error)),
            };
            let total = opened.files_to_probe();
            let Opened { project, files } = opened;
            send(LoadEvent::Started { project, total });
            let probe = |path: &Path| {
                if stop.load(Ordering::Relaxed) {
                    return Err("cancelled".to_string()); // errors are not cached
                }
                media::probe_file(&request.tools, path).map_err(|error| error.to_string())
            };
            let on_probed = |file: ProbedFile, done: usize| send(LoadEvent::Probed { file, done });
            probe_files(&files, &probe, &request.cache, &on_probed);
            send(LoadEvent::Finished);
        })?;
    Ok(LoadHandle {
        events: receiver,
        cancelled,
    })
}

/// Reads the tree of the folders of `root` that hold videos, on a background
/// thread.
pub fn spawn_folder_tree(
    root: PathBuf,
    filter: VideoFilter,
    waker: Waker,
) -> io::Result<Receiver<io::Result<FolderTree>>> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("folder-tree".into())
        .spawn(move || {
            let _ = sender.send(scan::folder_tree(&root, &filter));
            waker();
        })?;
    Ok(receiver)
}

/// Opens the project for `target` (a folder or a project file), looking for
/// videos down to `subfolders`, or else as deep as the project file says
/// (every level when it does not say), and probes all its videos.
pub fn load_project(
    target: &Path,
    filter: &VideoFilter,
    subfolders: Option<Subfolders>,
    cache: &ProbeCache,
    probe: ProbeFn<'_>,
    progress: Progress<'_>,
) -> Result<Project, LoadError> {
    let opened = open_project(target, filter, subfolders)?;
    let total = opened.files_to_probe();
    let probed = Mutex::new(Vec::with_capacity(total));
    progress(0, total);
    opened.probe(probe, cache, &|file, done| {
        lock(&probed).push(file);
        progress(done, total);
    });
    let mut project = opened.project;
    for file in probed.into_inner().unwrap_or_else(PoisonError::into_inner) {
        file.apply(&mut project);
    }
    project.stop_reading("not probed");
    Ok(project)
}

/// Opens the project for `target` like [`load_project`], without probing its
/// videos: they are [`Media::Pending`] (or [`Media::Missing`]), dated by
/// their file's modification time until probed.
pub fn open_project(
    target: &Path,
    filter: &VideoFilter,
    subfolders: Option<Subfolders>,
) -> Result<Opened, LoadError> {
    let location = ProjectLocation::resolve(target).map_err(|source| LoadError::Open {
        path: target.to_path_buf(),
        source,
    })?;
    let document = read_document(&location.file)?;
    let subfolders = subfolders.or(document.subfolders).unwrap_or_default();
    let (scanned, inner) = scan::find_videos_and_projects(&location.root, filter, subfolders)
        .map_err(|source| LoadError::Open {
            path: location.root.clone(),
            source,
        })?;
    let mut files = vec![(location.root.clone(), document)];
    let mut inner_files = Vec::new();
    for relative in inner {
        let file = location.root.join(&relative);
        let folder = file
            .parent()
            .map_or_else(|| location.root.clone(), Path::to_path_buf);
        let document = read_document(&file)?;
        inner_files.push(InnerFile {
            folder: folder.clone(),
            file,
            subfolders: document.subfolders,
        });
        files.push((folder, document));
    }
    let entries = nearest_entries(&location, files);
    let sources = merge_sources(&location, &scanned, &entries, Path::is_file);
    let clips = sources
        .into_iter()
        .map(|source| {
            let modified = source
                .exists
                .then(|| fs::metadata(&source.path).ok())
                .flatten()
                .map(|metadata| metadata.modified().ok());
            let (media, date) = match modified {
                Some(modified) => (Media::Pending, RecordingDate::resolve(None, modified)),
                None => (Media::Missing, None),
            };
            Clip {
                key: source.key,
                path: source.path,
                media,
                date,
                edit: source.edit,
            }
        })
        .collect();
    let project = Project::new(location, clips)
        .with_subfolders(subfolders)
        .with_inner_files(inner_files);
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for clip in project.clips().iter().filter(|clip| clip.is_pending()) {
        if !files.iter().any(|(key, _)| *key == clip.key) {
            files.push((clip.key.clone(), clip.path.clone()));
        }
    }
    Ok(Opened { project, files })
}

/// The lines of the project files of a folder and of its sub-folders, with
/// their paths relative to the project folder. A video is described by the
/// project file closest to it: lines about it in files further up (written
/// before its folder had its own) are left out.
fn nearest_entries(location: &ProjectLocation, files: Vec<(PathBuf, Document)>) -> Vec<Entry> {
    let mut lines: Vec<(usize, String, Entry)> = Vec::new();
    for (folder, document) in files {
        let depth = folder.components().count();
        let here = ProjectLocation {
            root: folder,
            file: PathBuf::new(),
        };
        for entry in document.entries {
            let path = here.path_for(&here.normalize_key(&entry.path));
            let key = location.key_for(&path);
            lines.push((depth, loose_key(&key), Entry { path: key, ..entry }));
        }
    }
    let mut nearest: HashMap<&str, usize> = HashMap::new();
    for (depth, key, _) in &lines {
        let deepest = nearest.entry(key).or_default();
        *deepest = (*deepest).max(*depth);
    }
    let nearest: HashMap<String, usize> = nearest
        .into_iter()
        .map(|(key, depth)| (key.to_string(), depth))
        .collect();
    lines
        .into_iter()
        .filter(|(depth, key, _)| nearest[key] == *depth)
        .map(|(_, _, entry)| entry)
        .collect()
}

fn read_document(file: &Path) -> Result<Document, LoadError> {
    match fs::read_to_string(file) {
        Ok(text) => project_file::parse_document(&text).map_err(|source| LoadError::Invalid {
            path: file.to_path_buf(),
            source,
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Document::default()),
        Err(source) => Err(LoadError::Read {
            path: file.to_path_buf(),
            source,
        }),
    }
}

/// A video of the project before probing.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipSource {
    pub key: String,
    pub path: PathBuf,
    pub edit: ClipEdit,
    pub exists: bool,
}

/// Combines the videos found in the folder with the lines of the project file.
///
/// Every scanned video is part of the project (untrimmed unless listed). A
/// listed path matches a scanned video exactly, or else ignoring letter case
/// and Unicode normalization (macOS stores `é` decomposed, editors write it
/// composed). Listed videos that were not scanned are kept too: files outside
/// the folder, and missing files (so that saving never drops their line).
/// A video listed several times is read several times (one part each).
pub fn merge_sources(
    location: &ProjectLocation,
    scanned: &[PathBuf],
    entries: &[Entry],
    exists: impl Fn(&Path) -> bool,
) -> Vec<ClipSource> {
    let mut sources: Vec<ClipSource> = scanned
        .iter()
        .map(|relative| {
            let path = location.root.join(relative);
            ClipSource {
                key: location.key_for(&path),
                path,
                edit: ClipEdit::default(),
                exists: true,
            }
        })
        .collect();
    let mut exact: HashMap<String, usize> = HashMap::new();
    let mut loose: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, source) in sources.iter().enumerate() {
        exact.insert(source.key.clone(), index);
        loose.entry(loose_key(&source.key)).or_default().push(index);
    }

    let mut listed = vec![false; sources.len()];
    for entry in entries {
        let key = location.normalize_key(&entry.path);
        let edit = ClipEdit::from_entry(entry);
        let found = exact.get(&key).copied().or_else(|| {
            match loose.get(&loose_key(&key)).map(Vec::as_slice) {
                Some([only]) => Some(*only),
                _ => None,
            }
        });
        match found {
            Some(index) if listed[index] => {
                let again = ClipSource {
                    edit,
                    ..sources[index].clone()
                };
                sources.push(again);
            }
            Some(index) => {
                listed[index] = true;
                sources[index].edit = edit;
            }
            None => {
                let path = location.path_for(&key);
                exact.insert(key.clone(), sources.len());
                listed.push(true);
                sources.push(ClipSource {
                    exists: exists(&path),
                    key,
                    path,
                    edit,
                });
            }
        }
    }
    sources
}

fn loose_key(key: &str) -> String {
    key.nfc().flat_map(char::to_lowercase).collect()
}

/// Probes `files` in their order, a few at a time.
fn probe_files(
    files: &[(String, PathBuf)],
    probe: ProbeFn<'_>,
    cache: &ProbeCache,
    on_probed: OnProbed<'_>,
) {
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let workers = thread::available_parallelism()
        .map_or(4, usize::from)
        .clamp(1, MAX_PROBE_THREADS)
        .min(files.len().max(1));
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((key, path)) = files.get(index) else {
                        break;
                    };
                    let (media, date) = probe_one(path, probe, cache);
                    let file = ProbedFile {
                        key: key.clone(),
                        media,
                        date,
                    };
                    on_probed(file, done.fetch_add(1, Ordering::Relaxed) + 1);
                }
            });
        }
    });
}

fn probe_one(
    path: &Path,
    probe: ProbeFn<'_>,
    cache: &ProbeCache,
) -> (Media, Option<RecordingDate>) {
    let Ok(metadata) = fs::metadata(path) else {
        return (Media::Missing, None);
    };
    let modified = metadata.modified().ok();
    match cache.get_or_probe(path, metadata.len(), modified, || probe(path)) {
        Ok(info) => (
            Media::Ready(info.clone()),
            RecordingDate::resolve(info.recorded, modified),
        ),
        Err(reason) => (
            Media::Unreadable(reason),
            RecordingDate::resolve(None, modified),
        ),
    }
}

/// Remembers probe results while files are unchanged, so that reopening a
/// project is quick. Failures are not remembered: they are retried.
#[derive(Clone, Default)]
pub struct ProbeCache {
    entries: Arc<Mutex<HashMap<PathBuf, CachedProbe>>>,
}

struct CachedProbe {
    len: u64,
    modified: Option<SystemTime>,
    info: MediaInfo,
}

impl ProbeCache {
    /// The cached result for this version of the file, or `probe`'s result.
    pub fn get_or_probe(
        &self,
        path: &Path,
        len: u64,
        modified: Option<SystemTime>,
        probe: impl FnOnce() -> Result<MediaInfo, String>,
    ) -> Result<MediaInfo, String> {
        if let Some(cached) = lock(&self.entries).get(path)
            && cached.len == len
            && cached.modified == modified
        {
            return Ok(cached.info.clone());
        }
        let info = probe()?;
        lock(&self.entries).insert(
            path.to_path_buf(),
            CachedProbe {
                len,
                modified,
                info: info.clone(),
            },
        );
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::{edit, media_info, secs};
    use chrono::DateTime;
    use std::cell::Cell;

    fn location() -> ProjectLocation {
        ProjectLocation {
            root: PathBuf::from("/p"),
            file: PathBuf::from("/p/p.ave"),
        }
    }

    fn entry(path: &str) -> Entry {
        Entry::new(path)
    }

    /// An entry keeping `sections` of the video (see [`edit`]).
    fn trimmed(path: &str, sections: &[(f64, Option<f64>)]) -> Entry {
        Entry {
            sections: edit(sections).sections,
            ..entry(path)
        }
    }

    #[test]
    fn listed_paths_find_their_scanned_video() {
        let decomposed = "e\u{301}te\u{301}.mp4"; // as macOS stores "été.mp4"
        let scanned: Vec<PathBuf> = ["a.mp4", "Folder/B.mov", decomposed, "c.mp4", "d.mp4"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let entries = [
            trimmed("./a.mp4", &[(1.0, None)]),
            Entry {
                excluded: true,
                ..entry("folder/b.MOV")
            },
            trimmed("été.mp4", &[(2.0, None)]),
            trimmed("/p/c.mp4", &[(0.0, Some(3.0)), (5.0, None)]),
        ];
        let sources = merge_sources(&location(), &scanned, &entries, |_| false);
        let edits: Vec<(&str, ClipEdit)> = sources
            .iter()
            .map(|s| (s.key.as_str(), s.edit.clone()))
            .collect();
        assert_eq!(
            edits,
            [
                ("a.mp4", edit(&[(1.0, None)])),
                (
                    "Folder/B.mov",
                    ClipEdit {
                        excluded: true,
                        ..ClipEdit::default()
                    }
                ),
                (decomposed, edit(&[(2.0, None)])),
                ("c.mp4", edit(&[(0.0, Some(3.0)), (5.0, None)])),
                ("d.mp4", ClipEdit::default()),
            ]
        );
        assert!(sources.iter().all(|source| source.exists));
    }

    #[test]
    fn listed_videos_outside_the_scan_are_kept() {
        let entries = [
            entry("/elsewhere/x.mp4"),
            Entry {
                excluded: true,
                ..entry("gone.mp4")
            },
        ];
        let sources = merge_sources(&location(), &[], &entries, |path| {
            path == Path::new("/elsewhere/x.mp4")
        });
        assert_eq!(
            sources,
            [
                ClipSource {
                    key: "/elsewhere/x.mp4".into(),
                    path: "/elsewhere/x.mp4".into(),
                    edit: ClipEdit::default(),
                    exists: true
                },
                ClipSource {
                    key: "gone.mp4".into(),
                    path: "/p/gone.mp4".into(),
                    edit: ClipEdit {
                        excluded: true,
                        ..ClipEdit::default()
                    },
                    exists: false
                },
            ]
        );
    }

    #[test]
    fn ambiguous_lines_do_not_steal_videos_and_repeated_lines_read_again() {
        let scanned: Vec<PathBuf> = ["A.mp4", "a.MP4"].iter().map(PathBuf::from).collect();
        // Two files differ only by case: a loose match would be a guess.
        let sources = merge_sources(&location(), &scanned, &[entry("a.mp4")], |_| false);
        assert_eq!(sources.len(), 3);
        assert!(!sources[2].exists);
        // The same video listed twice (written differently): two reads of it.
        let entries = [
            trimmed("A.mp4", &[(1.0, None)]),
            trimmed("./A.mp4", &[(2.0, None)]),
        ];
        let sources = merge_sources(&location(), &scanned, &entries, |_| false);
        assert_eq!(sources.len(), 3);
        assert_eq!(sources[0].edit, edit(&[(1.0, None)]));
        assert_eq!(
            (sources[2].key.as_str(), &sources[2].edit),
            ("A.mp4", &edit(&[(2.0, None)]))
        );
    }

    #[test]
    fn opens_a_project_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        for file in ["new.mp4", "sub/old.mp4", "sub/broken.mp4"] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), file).unwrap();
        }
        fs::write(
            root.join("my.ave"),
            "video \"new.mp4\" from 2s to 4s\nvideo sub/old.mp4 excluded\nvideo gone.mp4 from 1s\n",
        )
        .unwrap();
        // Fake ffprobe: "old" was recorded before "new"; "broken" cannot be read.
        let probe = |path: &Path| -> Result<MediaInfo, String> {
            let name = path.file_name().unwrap().to_string_lossy();
            let year = match name.as_ref() {
                "old.mp4" => 2001,
                "new.mp4" => 2020,
                _ => return Err("invalid data".into()),
            };
            let mut info = media_info(secs(10.0));
            info.recorded = DateTime::parse_from_rfc3339(&format!("{year}-01-01T00:00:00Z"))
                .ok()
                .map(Into::into);
            Ok(info)
        };
        let last_progress = Mutex::new((0, 0));
        let progress = |done: usize, total: usize| *lock(&last_progress) = (done, total);
        let project = load_project(
            &root,
            &VideoFilter::default(),
            None,
            &ProbeCache::default(),
            &probe,
            &progress,
        )
        .unwrap();

        assert_eq!(project.location().file, root.join("my.ave"));
        let summary: Vec<(&str, bool, bool)> = project
            .clips()
            .iter()
            .map(|clip| (clip.key.as_str(), clip.edit.excluded, clip.info().is_some()))
            .collect();
        // The unreadable file is dated by its modification time (now): after 2020.
        assert_eq!(
            summary,
            [
                ("sub/old.mp4", true, true),
                ("new.mp4", false, true),
                ("sub/broken.mp4", false, false),
                ("gone.mp4", false, false)
            ]
        );
        assert_eq!(project.clips()[1].kept_parts(), [(secs(2.0), secs(4.0))]);
        assert_eq!(project.clips()[3].media, Media::Missing);
        assert_eq!(
            *lock(&last_progress),
            (3, 3),
            "the missing file is not probed"
        );
    }

    #[test]
    fn opens_before_probing_with_the_oldest_files_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        for (file, age) in [("b.mp4", 0), ("a.mp4", 10), ("c.mp4", 5)] {
            let path = root.join(file);
            fs::write(&path, file).unwrap();
            let modified = old - std::time::Duration::from_secs(age);
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        }
        fs::write(
            root.join("p.ave"),
            "video b.mp4\nvideo b.mp4 from 1s\nvideo gone.mp4\n",
        )
        .unwrap();
        let opened = open_project(&root, &VideoFilter::default(), None).unwrap();
        let clips: Vec<(&str, bool)> = opened
            .project
            .clips()
            .iter()
            .map(|clip| (clip.key.as_str(), clip.is_pending()))
            .collect();
        assert_eq!(
            clips,
            [
                ("a.mp4", true),
                ("c.mp4", true),
                ("b.mp4", true),
                ("b.mp4", true),
                ("gone.mp4", false)
            ]
        );
        let keys: Vec<&str> = opened.files.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            keys,
            ["a.mp4", "c.mp4", "b.mp4"],
            "each file once, oldest first"
        );
        assert!(!opened.project.first_clip_is_read());

        // b turns out to be the oldest recording: both its reads move first.
        let mut project = opened.project;
        let mut info = media_info(secs(10.0));
        info.recorded = DateTime::parse_from_rfc3339("1990-01-01T00:00:00Z")
            .ok()
            .map(Into::into);
        let file = ProbedFile {
            key: "b.mp4".into(),
            media: Media::Ready(info.clone()),
            date: RecordingDate::resolve(info.recorded, None),
        };
        assert!(file.apply(&mut project));
        assert!(!file.apply(&mut project), "already read");
        let starts: Vec<(&str, Option<f64>)> = project
            .clips()
            .iter()
            .map(|clip| {
                (
                    clip.key.as_str(),
                    clip.span().map(|(start, _)| start.as_secs_f64()),
                )
            })
            .collect();
        assert_eq!(
            starts,
            [
                ("b.mp4", Some(0.0)),
                ("b.mp4", Some(1.0)),
                ("a.mp4", None),
                ("c.mp4", None),
                ("gone.mp4", None)
            ]
        );
        assert!(project.first_clip_is_read());
        assert!(project.is_reading());
    }

    /// Opens `target` with a fake ffprobe (every video lasts 10 s).
    fn open_at(target: &Path, subfolders: Option<Subfolders>) -> Result<Project, LoadError> {
        let probe = |_: &Path| -> Result<MediaInfo, String> { Ok(media_info(secs(10.0))) };
        load_project(
            target,
            &VideoFilter::default(),
            subfolders,
            &ProbeCache::default(),
            &probe,
            &|_, _| {},
        )
    }

    fn keys(project: &Project) -> Vec<String> {
        let mut keys: Vec<String> = project
            .clips()
            .iter()
            .map(|clip| clip.key.clone())
            .collect();
        keys.sort();
        keys
    }

    fn start_of(project: &Project, key: &str) -> std::time::Duration {
        project.clips()[project.position_of(key).unwrap()]
            .edit
            .sections[0]
            .start
    }

    fn write_files(root: &Path, files: &[&str]) {
        for file in files {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), file).unwrap();
        }
    }

    #[test]
    fn looks_as_deep_as_asked_and_reads_sub_folder_project_files_down_there() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        write_files(&root, &["a.mp4", "day/b.mp4", "day/raw/c.mp4"]);
        fs::write(root.join("day/raw/raw.ave"), "video c.mp4 excluded\n").unwrap();

        let project = open_at(&root, None).unwrap();
        assert_eq!(keys(&project), ["a.mp4", "day/b.mp4", "day/raw/c.mp4"]);
        assert_eq!(project.subfolders(), Subfolders::All);
        let c = project.position_of("day/raw/c.mp4").unwrap();
        assert!(project.clips()[c].edit.excluded, "read from raw/raw.ave");

        let project = open_at(&root, Some(Subfolders::Levels(1))).unwrap();
        assert_eq!(keys(&project), ["a.mp4", "day/b.mp4"], "raw is too deep");
        // Saved, the choice is used the next time; untouched folders get no file.
        project.save().unwrap();
        assert!(
            fs::read_to_string(&project.location().file)
                .unwrap()
                .contains("subfolders 1")
        );
        assert!(!root.join("day/day.ave").exists());
        assert!(
            fs::read_to_string(root.join("day/raw/raw.ave"))
                .unwrap()
                .contains("excluded"),
            "a file too deep is left alone"
        );
        let project = open_at(&root, None).unwrap();
        assert_eq!(keys(&project), ["a.mp4", "day/b.mp4"]);

        // A broken file in a sub-folder is reported, with its path.
        fs::write(root.join("day/day.ave"), "nonsense\n").unwrap();
        let error = open_at(&root, None).unwrap_err().to_string();
        assert!(error.contains("day.ave, line 1"), "{error}");
    }

    #[test]
    fn edits_live_next_to_their_videos_and_are_found_from_any_level() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        write_files(
            &root,
            &[
                "own.mp4",
                "trip/day1/a.mp4",
                "trip/day1/b.mp4",
                "trip/day2/c.mp4",
            ],
        );
        let trim = |project: &mut Project, key: &str, start: f64| {
            let index = project.position_of(key).unwrap();
            let edit = ClipEdit {
                excluded: project.clips()[index].edit.excluded,
                ..edit(&[(start, None)])
            };
            assert!(project.set_edit(index, edit));
            project.save().unwrap()
        };

        // From the top: a trim in day1 goes into day1's own file.
        let mut project = open_at(&root, None).unwrap();
        let written = trim(&mut project, "trip/day1/a.mp4", 2.0);
        let day1 = root.join("trip/day1/day1.ave");
        assert_eq!(written, [project.location().file.clone(), day1.clone()]);
        let text = fs::read_to_string(&day1).unwrap();
        assert!(text.contains("video \"a.mp4\""), "{text}");
        assert!(
            text.contains("video \"b.mp4\""),
            "the folder's other videos too"
        );
        assert!(text.contains("subfolders all"), "{text}");
        assert!(!root.join("trip/trip.ave").exists(), "no videos of its own");
        assert!(
            !root.join("trip/day2/day2.ave").exists(),
            "nothing edited there"
        );
        let top = fs::read_to_string(&project.location().file).unwrap();
        assert!(top.contains("own.mp4") && !top.contains("day1"), "{top}");

        // Opened from the clip's own folder: the trim is there.
        let mut day1_project = open_at(&root.join("trip/day1"), None).unwrap();
        assert_eq!(start_of(&day1_project, "a.mp4"), secs(2.0));
        // Edited there...
        trim(&mut day1_project, "b.mp4", 3.0);
        // ...and seen from one level up, and from the top.
        let trip = open_at(&root.join("trip"), None).unwrap();
        assert_eq!(start_of(&trip, "day1/a.mp4"), secs(2.0));
        assert_eq!(start_of(&trip, "day1/b.mp4"), secs(3.0));
        let project = open_at(&root, None).unwrap();
        assert_eq!(start_of(&project, "trip/day1/b.mp4"), secs(3.0));
        assert_eq!(project.project_files().len(), 2);
    }

    #[test]
    fn the_file_nearest_to_a_video_wins_and_old_projects_move_their_lines() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        write_files(&root, &["day/a.mp4", "day/b.mp4"]);
        // Written by an earlier version: every line in the top file.
        let top = root.join("p.ave");
        fs::write(&top, "video day/a.mp4 from 1s\nvideo day/b.mp4 from 4s\n").unwrap();
        fs::write(root.join("day/day.ave"), "video a.mp4 from 2s\n").unwrap();

        let project = open_at(&root, None).unwrap();
        assert_eq!(
            start_of(&project, "day/a.mp4"),
            secs(2.0),
            "the nearest file"
        );
        assert_eq!(
            start_of(&project, "day/b.mp4"),
            secs(4.0),
            "only the top file has it"
        );
        project.save().unwrap();
        assert!(!fs::read_to_string(&top).unwrap().contains("day/"));
        let project = open_at(&root.join("day"), None).unwrap();
        assert_eq!(
            start_of(&project, "b.mp4"),
            secs(4.0),
            "moved next to the video"
        );
        assert_eq!(start_of(&project, "a.mp4"), secs(2.0));
    }

    #[test]
    fn reports_errors_in_the_project_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("p.ave"), "video a.mp4\nnonsense\n").unwrap();
        let probe = |_: &Path| -> Result<MediaInfo, String> { unreachable!("nothing is probed") };
        let ignore_progress = |_: usize, _: usize| {};
        let error = load_project(
            dir.path(),
            &VideoFilter::default(),
            None,
            &ProbeCache::default(),
            &probe,
            &ignore_progress,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("p.ave, line 2: expected a line like"),
            "{error}"
        );
    }

    #[test]
    fn cache_reuses_results_while_the_file_is_unchanged() {
        let cache = ProbeCache::default();
        let calls = Cell::new(0);
        let probe = || {
            calls.set(calls.get() + 1);
            Ok(media_info(secs(5.0)))
        };
        let path = Path::new("/v.mp4");
        let time = SystemTime::UNIX_EPOCH;
        cache.get_or_probe(path, 10, Some(time), probe).unwrap();
        cache.get_or_probe(path, 10, Some(time), probe).unwrap();
        assert_eq!(calls.get(), 1);
        cache.get_or_probe(path, 11, Some(time), probe).unwrap();
        assert_eq!(calls.get(), 2, "size changed");

        let failing = || Err("busy".to_string());
        assert!(
            cache
                .get_or_probe(Path::new("/w.mp4"), 1, None, failing)
                .is_err()
        );
        assert!(
            cache
                .get_or_probe(Path::new("/w.mp4"), 1, None, probe)
                .is_ok(),
            "failures are retried"
        );
    }
}
