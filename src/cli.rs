//! The command line: `archive_video_editor [FOLDER | PROJECT.ave | VIDEO]`.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::project_file::EXTENSION;

pub const USAGE: &str = "\
Archive Video Editor: plays the videos of a folder, oldest first, and lets you
trim or exclude them. Your choices are saved in a small .ave text file in the
folder: the videos themselves are never modified.

usage: archive_video_editor [FOLDER | PROJECT.ave | VIDEO]

With no argument, it opens the project next to the application, if there is one.
";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Launch {
    /// Opens the window, with this folder or file if any.
    Open(Option<PathBuf>),
    Help,
    Version,
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
    let mut target = None;
    for arg in args {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Launch::Help),
            Some("-V" | "--version") => return Ok(Launch::Version),
            // Added by old versions of macOS when started from the Finder.
            Some(text) if text.starts_with("-psn_") => {}
            Some(text) if text.len() > 1 && text.starts_with('-') => {
                return Err(format!("unknown option `{text}`"));
            }
            _ if target.is_some() => return Err("give at most one folder or file".into()),
            _ => target = Some(PathBuf::from(arg)),
        }
    }
    Ok(Launch::Open(target))
}

/// `app_dir`, if it holds a project file: the application, copied onto an
/// archive drive next to the drive's project, opens that project.
pub fn project_next_to(app_dir: &Path) -> Option<PathBuf> {
    let has_project = fs::read_dir(app_dir)
        .ok()?
        .filter_map(Result::ok)
        .any(|entry| {
            let path = entry.path();
            let visible = !entry.file_name().to_string_lossy().starts_with('.');
            visible
                && path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
        });
    has_project.then(|| app_dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Launch, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn opens_at_most_one_target() {
        assert_eq!(parse_strs(&[]), Ok(Launch::Open(None)));
        assert_eq!(
            parse_strs(&["/Volumes/Archive"]),
            Ok(Launch::Open(Some("/Volumes/Archive".into())))
        );
        assert_eq!(parse_strs(&["-"]), Ok(Launch::Open(Some("-".into()))));
        assert!(parse_strs(&["a", "b"]).is_err());
    }

    #[test]
    fn knows_its_options() {
        assert_eq!(parse_strs(&["--help"]), Ok(Launch::Help));
        assert_eq!(parse_strs(&["folder", "-V"]), Ok(Launch::Version));
        assert_eq!(parse_strs(&["-psn_0_12345"]), Ok(Launch::Open(None)));
        assert_eq!(
            parse_strs(&["--fullscreen"]),
            Err("unknown option `--fullscreen`".into())
        );
    }

    #[test]
    fn finds_a_project_next_to_the_application() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(project_next_to(dir.path()), None);
        fs::write(dir.path().join(".hidden.ave"), "").unwrap();
        assert_eq!(project_next_to(dir.path()), None);
        fs::write(dir.path().join("Archive.AVE"), "").unwrap();
        assert_eq!(project_next_to(dir.path()), Some(dir.path().to_path_buf()));
        assert_eq!(project_next_to(&dir.path().join("missing")), None);
    }
}
