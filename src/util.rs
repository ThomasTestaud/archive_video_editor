//! Small helpers shared by several modules.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// Wakes the user interface up (asks it to repaint) from any thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Locks a mutex, recovering the data if another thread panicked while holding it.
///
/// Every mutex of this crate guards plain data that is consistent between
/// statements, so carrying on after a poisoned lock is safe.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Compares strings the way people sort file names: runs of digits by their
/// numeric value (`clip2` before `clip10`), other text case-insensitively.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut left = Chunks(a);
    let mut right = Chunks(b);
    loop {
        match (left.next(), right.next()) {
            // Equal for humans ("a01" vs "a1", "A" vs "a"): fall back to a strict order.
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => match compare_chunks(x, y) {
                Ordering::Equal => {}
                unequal => return unequal,
            },
        }
    }
}

/// Splits a string into maximal runs of ASCII digits and of other characters.
struct Chunks<'a>(&'a str);

impl<'a> Iterator for Chunks<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let digits = self.0.chars().next()?.is_ascii_digit();
        let end = self
            .0
            .find(|c: char| c.is_ascii_digit() != digits)
            .unwrap_or(self.0.len());
        let (chunk, rest) = self.0.split_at(end);
        self.0 = rest;
        Some(chunk)
    }
}

fn compare_chunks(x: &str, y: &str) -> Ordering {
    let both_numbers =
        x.starts_with(|c: char| c.is_ascii_digit()) && y.starts_with(|c: char| c.is_ascii_digit());
    if both_numbers {
        let x = x.trim_start_matches('0');
        let y = y.trim_start_matches('0');
        x.len().cmp(&y.len()).then_with(|| x.cmp(y))
    } else {
        let lower = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<String>();
        lower(x).cmp(&lower(y))
    }
}

/// Notices when another program changes a file, by polling its size and
/// modification time (at most once per [`FileWatch::INTERVAL`]).
#[derive(Debug)]
pub struct FileWatch {
    path: PathBuf,
    signature: Option<(SystemTime, u64)>,
    next_check: Instant,
}

impl FileWatch {
    pub const INTERVAL: Duration = Duration::from_secs(1);

    /// Starts watching `path`, taking its current state as known.
    pub fn new(path: PathBuf) -> Self {
        let signature = signature(&path);
        Self {
            path,
            signature,
            next_check: Instant::now() + Self::INTERVAL,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Takes the file's current state as known: call it after writing the file yourself.
    pub fn mark_seen(&mut self) {
        self.signature = signature(&self.path);
    }

    /// Returns true once for each change of the file (creation and deletion included).
    pub fn poll(&mut self, now: Instant) -> bool {
        if now < self.next_check {
            return false;
        }
        self.next_check = now + Self::INTERVAL;
        let current = signature(&self.path);
        if current == self.signature {
            return false;
        }
        self.signature = current;
        true
    }
}

fn signature(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_compares_numbers_by_value() {
        let mut names = vec![
            "clip10.mp4",
            "clip2.mp4",
            "Clip1.mp4",
            "clip02.mp4",
            "b.mp4",
            "a.mp4",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            [
                "a.mp4",
                "b.mp4",
                "Clip1.mp4",
                "clip02.mp4",
                "clip2.mp4",
                "clip10.mp4"
            ]
        );
    }

    #[test]
    fn natural_order_is_case_insensitive_but_total() {
        assert_eq!(natural_cmp("abc", "ABD"), Ordering::Less);
        assert_ne!(natural_cmp("abc", "ABC"), Ordering::Equal);
        assert_eq!(natural_cmp("same", "same"), Ordering::Equal);
        assert_eq!(natural_cmp("", "a"), Ordering::Less);
    }

    #[test]
    fn natural_order_handles_huge_numbers() {
        assert_eq!(
            natural_cmp("x99999999999999999999999", "x100000000000000000000000"),
            Ordering::Less
        );
    }

    #[test]
    fn file_watch_reports_each_change_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watched.txt");
        fs::write(&path, "one").unwrap();
        let mut watch = FileWatch::new(path.clone());
        let later = Instant::now() + Duration::from_secs(2);
        assert!(!watch.poll(later), "unchanged file");

        fs::write(&path, "two, longer").unwrap();
        assert!(watch.poll(later + Duration::from_secs(2)));
        assert!(
            !watch.poll(later + Duration::from_secs(4)),
            "already reported"
        );

        fs::remove_file(&path).unwrap();
        assert!(
            watch.poll(later + Duration::from_secs(6)),
            "deletion is a change"
        );
    }

    #[test]
    fn file_watch_ignores_own_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("own.txt");
        let mut watch = FileWatch::new(path.clone());
        fs::write(&path, "written by us").unwrap();
        watch.mark_seen();
        assert!(!watch.poll(Instant::now() + Duration::from_secs(2)));
    }

    #[test]
    fn file_watch_checks_at_most_once_per_interval() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rate.txt");
        let mut watch = FileWatch::new(path.clone());
        fs::write(&path, "new").unwrap();
        assert!(!watch.poll(Instant::now()), "too early to check");
    }
}
