//! Finding and running the `ffmpeg` and `ffprobe` executables.
//!
//! For a portable setup, put both programs next to the editor (or next to its
//! `.app` bundle): they are looked for there first, then in the `PATH`, then
//! in the usual install folders (a macOS app started from the Finder does not
//! get the shell's `PATH`).

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::paths;

/// Install folders searched after the `PATH`.
#[cfg(unix)]
const FALLBACK_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];
#[cfg(not(unix))]
const FALLBACK_DIRS: &[&str] = &[];

/// The located ffmpeg programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

/// A program that could not be found.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "`{program}` was not found. Put ffmpeg and ffprobe next to the editor, or install them (searched: {searched})"
)]
pub struct ToolsNotFound {
    pub program: &'static str,
    pub searched: String,
}

impl Tools {
    /// Looks for the programs next to the application first, then in the `PATH`.
    pub fn locate() -> Result<Self, ToolsNotFound> {
        let executable = std::env::current_exe().ok();
        let path_variable = std::env::var_os("PATH");
        Self::locate_in(&search_dirs(
            executable.as_deref(),
            path_variable.as_deref(),
        ))
    }

    /// Looks for the programs in `dirs`, in order.
    pub fn locate_in(dirs: &[PathBuf]) -> Result<Self, ToolsNotFound> {
        let find = |program: &'static str| {
            find_executable(program, dirs).ok_or_else(|| ToolsNotFound {
                program,
                searched: dirs
                    .iter()
                    .map(|dir| dir.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
            })
        };
        Ok(Self {
            ffmpeg: find("ffmpeg")?,
            ffprobe: find("ffprobe")?,
        })
    }

    /// An `ffmpeg` command that only reports errors and never reads the keyboard.
    pub fn ffmpeg(&self) -> Command {
        let mut command = quiet_command(&self.ffmpeg);
        command.arg("-nostdin");
        command
    }

    /// An `ffprobe` command that only reports errors.
    pub fn ffprobe(&self) -> Command {
        quiet_command(&self.ffprobe)
    }
}

/// Where to look for the programs, in order: the application's folders, the
/// `PATH`, then the usual install folders.
pub fn search_dirs(executable: Option<&Path>, path_variable: Option<&OsStr>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(executable_dir) = executable.and_then(Path::parent) {
        dirs.push(executable_dir.to_path_buf());
        dirs.push(executable_dir.join("ffmpeg"));
        dirs.extend(paths::bundle_parent(executable_dir));
    }
    if let Some(path_variable) = path_variable {
        dirs.extend(std::env::split_paths(path_variable));
    }
    dirs.extend(FALLBACK_DIRS.iter().map(PathBuf::from));

    let mut unique = Vec::with_capacity(dirs.len());
    for dir in dirs {
        if !dir.as_os_str().is_empty() && !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    unique
}

fn find_executable(program: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let file_name = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    dirs.iter()
        .map(|dir| dir.join(&file_name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

fn quiet_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .args(["-hide_banner", "-loglevel", "error"])
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Without this flag, every ffmpeg run would flash a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn fake_program(dir: &Path, name: &str, executable: bool) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, "#!/bin/sh\n").unwrap();
        let mode = if executable { 0o755 } else { 0o644 };
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn searches_next_to_the_application_first() {
        let dirs = search_dirs(
            Some(Path::new("/drive/editor/ave")),
            Some(OsStr::new("/bin:/drive/editor")),
        );
        assert_eq!(dirs[0], PathBuf::from("/drive/editor"));
        assert_eq!(dirs[1], PathBuf::from("/drive/editor/ffmpeg"));
        assert_eq!(dirs[2], PathBuf::from("/bin"));
        assert_eq!(
            dirs.iter()
                .filter(|d| **d == Path::new("/drive/editor"))
                .count(),
            1,
            "no duplicates"
        );
    }

    #[test]
    fn searches_next_to_a_macos_bundle() {
        let dirs = search_dirs(
            Some(Path::new("/drive/Editor.app/Contents/MacOS/ave")),
            None,
        );
        assert!(dirs.contains(&PathBuf::from("/drive")));
    }

    #[cfg(unix)]
    #[test]
    fn finds_the_first_executable_copy() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        fake_program(first.path(), "ffmpeg", false); // not executable: skipped
        fake_program(second.path(), "ffmpeg", true);
        fake_program(second.path(), "ffprobe", true);
        fake_program(first.path(), "ffprobe", true);
        let dirs = [first.path().to_path_buf(), second.path().to_path_buf()];
        let tools = Tools::locate_in(&dirs).unwrap();
        assert_eq!(tools.ffmpeg, second.path().join("ffmpeg"));
        assert_eq!(tools.ffprobe, first.path().join("ffprobe"));
    }

    #[test]
    fn names_the_missing_program() {
        let empty = tempfile::tempdir().unwrap();
        let error = Tools::locate_in(&[empty.path().to_path_buf()]).unwrap_err();
        assert_eq!(error.program, "ffmpeg");
        assert!(
            error
                .to_string()
                .contains(&empty.path().display().to_string())
        );
    }
}
