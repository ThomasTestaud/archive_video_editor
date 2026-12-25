//! Where the application lives on disk, so that its settings and its ffmpeg
//! copies can travel with it (on an external drive, for instance).

use std::path::{Path, PathBuf};

/// The folder the user sees the application in: the executable's folder, or
/// the folder containing the `.app` bundle on macOS.
pub fn app_dir() -> Option<PathBuf> {
    app_dir_for(&std::env::current_exe().ok()?)
}

/// [`app_dir`] for a given executable path.
pub fn app_dir_for(executable: &Path) -> Option<PathBuf> {
    let executable_dir = executable.parent()?;
    Some(bundle_parent(executable_dir).unwrap_or_else(|| executable_dir.to_path_buf()))
}

/// `X/Name.app/Contents/MacOS` gives `X`; any other folder gives `None`.
pub fn bundle_parent(executable_dir: &Path) -> Option<PathBuf> {
    let contents = executable_dir.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = executable_dir.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app";
    if is_bundle {
        bundle.parent().map(Path::to_path_buf)
    } else {
        None
    }
}

/// The user's home folder.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Where exported videos go by default: the user's Movies (or Videos)
/// folder, else their home folder.
pub fn videos_dir() -> Option<PathBuf> {
    let home = home_dir()?;
    ["Movies", "Videos"]
        .iter()
        .map(|name| home.join(name))
        .find(|dir| dir.is_dir())
        .or(Some(home))
}

/// Shows a file in the system's file manager (selected, where possible).
pub fn reveal(path: &Path) -> std::io::Result<()> {
    use std::process::Command;
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg("-R").arg(path);
        command
    } else if cfg!(windows) {
        let mut command = Command::new("explorer");
        command.arg(format!("/select,{}", path.display()));
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(path.parent().unwrap_or(path));
        command
    };
    command.spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_executable_lives_in_its_folder() {
        assert_eq!(
            app_dir_for(Path::new("/Volumes/Drive/editor/ave")),
            Some(PathBuf::from("/Volumes/Drive/editor"))
        );
    }

    #[test]
    fn bundled_executable_lives_next_to_its_bundle() {
        let exe = Path::new(
            "/Volumes/Drive/Archive Video Editor.app/Contents/MacOS/archive_video_editor",
        );
        assert_eq!(app_dir_for(exe), Some(PathBuf::from("/Volumes/Drive")));
    }

    #[test]
    fn folders_that_look_almost_like_a_bundle_are_not_one() {
        assert_eq!(bundle_parent(Path::new("/a/Name.app/Other/MacOS")), None);
        assert_eq!(bundle_parent(Path::new("/a/Name/Contents/MacOS")), None);
        assert_eq!(bundle_parent(Path::new("/MacOS")), None);
    }
}
