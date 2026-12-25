//! Discovering the video files of a project folder and its sub-folders.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::project_file::EXTENSION;
use crate::util::natural_cmp;

/// Extensions treated as videos unless the settings say otherwise.
pub const DEFAULT_VIDEO_EXTENSIONS: &[&str] = &[
    "3g2", "3gp", "asf", "avi", "dif", "divx", "dv", "f4v", "flv", "m2t", "m2ts", "m2v", "m4v",
    "mjpeg", "mjpg", "mkv", "mod", "mov", "mp4", "mpe", "mpeg", "mpg", "mts", "mxf", "ogm", "ogv",
    "qt", "rm", "rmvb", "tod", "ts", "vob", "webm", "wmv", "xvid",
];

/// System folders of removable drives, never worth scanning.
pub(crate) const SKIPPED_FOLDERS: &[&str] = &["$RECYCLE.BIN", "System Volume Information"];

/// Decides which files are videos, by extension (case-insensitive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFilter {
    extensions: HashSet<String>,
}

impl VideoFilter {
    /// Extensions may be given with or without their dot.
    pub fn new<S: AsRef<str>>(extensions: impl IntoIterator<Item = S>) -> Self {
        let extensions = extensions
            .into_iter()
            .map(|extension| {
                extension
                    .as_ref()
                    .trim()
                    .trim_start_matches('.')
                    .to_lowercase()
            })
            .filter(|extension| !extension.is_empty())
            .collect();
        Self { extensions }
    }

    pub fn matches(&self, path: &Path) -> bool {
        path.extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| self.extensions.contains(&extension.to_lowercase()))
    }
}

impl Default for VideoFilter {
    fn default() -> Self {
        Self::new(DEFAULT_VIDEO_EXTENSIONS)
    }
}

/// How deep in the sub-folders the videos of a project are looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Subfolders {
    /// Every sub-folder, however deep.
    #[default]
    All,
    /// This many levels down: 0 is the folder alone, 1 adds its sub-folders...
    Levels(usize),
}

impl Subfolders {
    /// Whether videos `level` folders down are part of the project.
    pub fn includes(self, level: usize) -> bool {
        match self {
            Self::All => true,
            Self::Levels(levels) => level <= levels,
        }
    }

    /// The same depth, seen from a sub-folder `level` folders down.
    pub fn below(self, level: usize) -> Self {
        match self {
            Self::All => Self::All,
            Self::Levels(levels) => Self::Levels(levels.saturating_sub(level)),
        }
    }
}

/// Lists the videos under `root` (down to `subfolders`), as paths relative to
/// it, sorted.
///
/// Hidden entries (including the `._*` files macOS leaves on external drives)
/// are skipped, and symbolic links to folders are not followed (no loops).
/// Unreadable sub-folders are skipped; an unreadable `root` is an error.
pub fn find_videos(
    root: &Path,
    filter: &VideoFilter,
    subfolders: Subfolders,
) -> io::Result<Vec<PathBuf>> {
    find_videos_and_projects(root, filter, subfolders).map(|(videos, _)| videos)
}

/// Like [`find_videos`], and also the project files of the sub-folders down
/// to `subfolders` (one per folder: the first by name), relative to `root`.
pub fn find_videos_and_projects(
    root: &Path,
    filter: &VideoFilter,
    subfolders: Subfolders,
) -> io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let Walk {
        mut videos,
        inner_projects: mut projects,
    } = walk(root, filter)?;
    videos.retain(|video| subfolders.includes(level_of(video)));
    projects.retain(|project| subfolders.includes(level_of(project)));
    projects.sort();
    projects.dedup_by(|later, first| later.parent() == first.parent());
    Ok((videos, projects))
}

/// How many folders down a relative path is.
fn level_of(relative: &Path) -> usize {
    relative.components().count().saturating_sub(1)
}

/// What a walk through the folders found.
struct Walk {
    videos: Vec<PathBuf>,
    /// Project files in sub-folders (not the folder's own).
    inner_projects: Vec<PathBuf>,
}

fn walk(root: &Path, filter: &VideoFilter) -> io::Result<Walk> {
    let mut found = Walk {
        videos: Vec::new(),
        inner_projects: Vec::new(),
    };
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        let entries = match fs::read_dir(root.join(&folder)) {
            Ok(entries) => entries,
            Err(error) if folder.as_os_str().is_empty() => return Err(error),
            Err(error) => {
                log::warn!("skipping {}: {error}", root.join(&folder).display());
                continue;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if is_hidden(&name) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let relative = folder.join(&name);
            if file_type.is_dir() {
                if !SKIPPED_FOLDERS.iter().any(|skipped| name == *skipped) {
                    folders.push(relative);
                }
            } else if filter.matches(&relative) && (file_type.is_file() || entry.path().is_file()) {
                found.videos.push(relative);
            } else if !folder.as_os_str().is_empty()
                && relative
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
            {
                found.inner_projects.push(relative);
            }
        }
    }
    found.videos.sort();
    Ok(found)
}

/// The folders of a project that hold videos (themselves or deeper down).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderTree {
    pub name: String,
    /// Videos directly in this folder.
    pub videos: usize,
    /// The folder has its own project file (its videos' edits).
    pub has_project_file: bool,
    pub children: Vec<FolderTree>,
}

/// A line of the tree as text: `|-- day1/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeLine {
    /// The branches before the name, and the name.
    pub text: String,
    /// How many folders down (0 for the project folder).
    pub level: usize,
    pub videos: usize,
    pub has_project_file: bool,
}

impl FolderTree {
    fn new(name: String) -> Self {
        Self {
            name,
            videos: 0,
            has_project_file: false,
            children: Vec::new(),
        }
    }

    /// How many levels down the deepest videos are.
    pub fn depth(&self) -> usize {
        self.children
            .iter()
            .map(|child| child.depth() + 1)
            .max()
            .unwrap_or(0)
    }

    /// How many videos the project would have, down to `subfolders`.
    pub fn count(&self, subfolders: Subfolders) -> usize {
        self.count_from(0, subfolders)
    }

    fn count_from(&self, level: usize, subfolders: Subfolders) -> usize {
        if !subfolders.includes(level) {
            return 0;
        }
        self.videos
            + self
                .children
                .iter()
                .map(|child| child.count_from(level + 1, subfolders))
                .sum::<usize>()
    }

    /// The tree drawn with ASCII branches, one line per folder.
    pub fn lines(&self) -> Vec<TreeLine> {
        let mut lines = vec![TreeLine {
            text: format!("{}/", self.name),
            level: 0,
            videos: self.videos,
            has_project_file: false,
        }];
        self.push_children(&mut lines, "", 1);
        lines
    }

    fn push_children(&self, lines: &mut Vec<TreeLine>, indent: &str, level: usize) {
        for (i, child) in self.children.iter().enumerate() {
            let last = i + 1 == self.children.len();
            let branch = if last { "`-- " } else { "|-- " };
            lines.push(TreeLine {
                text: format!("{indent}{branch}{}/", child.name),
                level,
                videos: child.videos,
                has_project_file: child.has_project_file,
            });
            let indent = format!("{indent}{}", if last { "    " } else { "|   " });
            child.push_children(lines, &indent, level + 1);
        }
    }

    fn child(&mut self, name: &str) -> &mut FolderTree {
        let index = match self.children.iter().position(|child| child.name == name) {
            Some(index) => index,
            None => {
                self.children.push(Self::new(name.to_string()));
                self.children.len() - 1
            }
        };
        &mut self.children[index]
    }

    fn find(&mut self, folders: &[String]) -> Option<&mut FolderTree> {
        let Some((first, rest)) = folders.split_first() else {
            return Some(self);
        };
        let index = self
            .children
            .iter()
            .position(|child| &child.name == first)?;
        self.children[index].find(rest)
    }

    fn sort(&mut self) {
        self.children.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        self.children.iter_mut().for_each(Self::sort);
    }
}

/// The folders under `root` that hold videos (at any depth), as a tree.
pub fn folder_tree(root: &Path, filter: &VideoFilter) -> io::Result<FolderTree> {
    let found = walk(root, filter)?;
    let folders_of = |path: &Path| -> Vec<String> {
        path.parent()
            .into_iter()
            .flat_map(Path::components)
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect()
    };
    let name = root.file_name().map_or_else(
        || root.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let mut tree = FolderTree::new(name);
    for video in &found.videos {
        let mut node = &mut tree;
        for folder in folders_of(video) {
            node = node.child(&folder);
        }
        node.videos += 1;
    }
    for project in &found.inner_projects {
        if let Some(node) = tree.find(&folders_of(project)) {
            node.has_project_file = true;
        }
    }
    tree.sort();
    Ok(tree)
}

fn is_hidden(name: &OsStr) -> bool {
    name.to_string_lossy().starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(root: &Path, relative: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }

    #[test]
    fn finds_videos_in_sub_folders() {
        let dir = tempfile::tempdir().unwrap();
        for file in [
            "project.ave",
            "notes.txt",
            "folder_one/video.mp4",
            "folder_one/Video.MOV",
            "folder_two/deeper/clip.avi",
            "folder_two/._clip.avi",
            ".hidden/secret.mp4",
            "$RECYCLE.BIN/deleted.mp4",
            "top.mkv",
        ] {
            touch(dir.path(), file);
        }
        let found = find_videos(dir.path(), &VideoFilter::default(), Subfolders::All).unwrap();
        let expected: Vec<PathBuf> = [
            "folder_one/Video.MOV",
            "folder_one/video.mp4",
            "folder_two/deeper/clip.avi",
            "top.mkv",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn filter_ignores_case_and_dots() {
        let filter = VideoFilter::new([".MP4", " avi ", ""]);
        assert!(filter.matches(Path::new("a/b.mp4")));
        assert!(filter.matches(Path::new("B.AVI")));
        assert!(!filter.matches(Path::new("c.mov")));
        assert!(!filter.matches(Path::new("mp4")));
    }

    #[test]
    fn missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        assert!(find_videos(&missing, &VideoFilter::default(), Subfolders::All).is_err());
        assert!(folder_tree(&missing, &VideoFilter::default()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_folder_links() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a/clip.mp4");
        std::os::unix::fs::symlink(dir.path(), dir.path().join("a/loop")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("a/clip.mp4"), dir.path().join("linked.mp4"))
            .unwrap();
        let found = find_videos(dir.path(), &VideoFilter::default(), Subfolders::All).unwrap();
        assert_eq!(
            found,
            [PathBuf::from("a/clip.mp4"), PathBuf::from("linked.mp4")]
        );
    }

    fn sample_folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for file in [
            "top.mp4",
            "day10/a.mp4",
            "day2/a.mp4",
            "day2/b.mp4",
            "day2/raw/c.mp4",
            "day2/raw/deeper/d.mp4",
            "day2/raw/other.ave",
            "empty/notes.txt",
            "summer.ave",
        ] {
            touch(dir.path(), file);
        }
        dir
    }

    #[test]
    fn stops_at_the_chosen_level() {
        let dir = sample_folder();
        let count = |subfolders| {
            find_videos(dir.path(), &VideoFilter::default(), subfolders)
                .unwrap()
                .len()
        };
        assert_eq!(count(Subfolders::Levels(0)), 1, "the folder alone");
        assert_eq!(count(Subfolders::Levels(1)), 4);
        assert_eq!(count(Subfolders::Levels(2)), 5);
        assert_eq!(count(Subfolders::Levels(3)), 6);
        assert_eq!(count(Subfolders::All), 6);
        assert!(Subfolders::All.includes(99));
        assert!(!Subfolders::Levels(1).includes(2));
    }

    #[test]
    fn draws_the_folders_that_hold_videos_as_a_tree() {
        let dir = sample_folder();
        let tree = folder_tree(dir.path(), &VideoFilter::default()).unwrap();
        let name = dir.path().file_name().unwrap().to_string_lossy();
        let lines: Vec<String> = tree.lines().into_iter().map(|line| line.text).collect();
        assert_eq!(
            lines,
            [
                format!("{name}/"),
                "|-- day2/".to_string(),
                "|   `-- raw/".to_string(),
                "|       `-- deeper/".to_string(),
                "`-- day10/".to_string(),
            ],
            "natural order; no empty folders"
        );
        let raw = &tree.lines()[2];
        assert_eq!((raw.level, raw.videos, raw.has_project_file), (2, 1, true));
        assert!(
            !tree.lines()[0].has_project_file,
            "its own file is not inner"
        );
        assert_eq!(tree.depth(), 3);
        assert_eq!(tree.count(Subfolders::Levels(1)), 4);
        assert_eq!(tree.count(Subfolders::All), 6);
    }
}
