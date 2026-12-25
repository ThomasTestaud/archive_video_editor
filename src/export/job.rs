//! Running an export in the background: one ffmpeg run per part, then one to
//! join them. The parts are written in a hidden folder next to the result,
//! removed at the end.

use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use super::plan::{ExportPlan, concat_list, progress_time};
use crate::media::Tools;
use crate::util::Waker;

/// Share of the progress bar given to the encoding of the parts; joining
/// them (copying the picture) is quick.
const ENCODING_SHARE: f64 = 0.97;

/// How far an export is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExportProgress {
    /// From 0 to 1.
    pub fraction: f64,
    /// The part being encoded (from 1), and how many there are.
    pub part: usize,
    pub parts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExportError {
    #[error("the export was cancelled")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

#[derive(Debug)]
pub enum ExportEvent {
    Progress(ExportProgress),
    /// The exported file, or why there is none.
    Finished(Result<PathBuf, ExportError>),
}

/// An export running in the background. Dropping it cancels it.
pub struct ExportJob {
    pub events: Receiver<ExportEvent>,
    cancelled: Arc<AtomicBool>,
}

impl ExportJob {
    pub fn start(tools: Tools, plan: ExportPlan, waker: Waker) -> io::Result<Self> {
        let (sender, events) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancelled);
        thread::Builder::new()
            .name("export".into())
            .spawn(move || {
                let report = |event: ExportEvent| {
                    let _ = sender.send(event);
                    waker();
                };
                let result = export(&tools, &plan, &stop, &|progress| {
                    report(ExportEvent::Progress(progress));
                });
                report(ExportEvent::Finished(result));
            })?;
        Ok(Self { events, cancelled })
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for ExportJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Runs the whole export; leaves nothing behind when it fails.
pub fn export(
    tools: &Tools,
    plan: &ExportPlan,
    cancelled: &AtomicBool,
    report: &dyn Fn(ExportProgress),
) -> Result<PathBuf, ExportError> {
    let failed = |what: &str, error: io::Error| ExportError::Failed(format!("{what}: {error}"));
    let folder = plan.output.parent().unwrap_or(Path::new("."));
    let name = plan
        .output
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let work = folder.join(format!(".{name}.parts"));
    fs::create_dir_all(&work).map_err(|error| failed("cannot write in the folder", error))?;
    let result = encode_and_join(tools, plan, &work, cancelled, report);
    let _ = fs::remove_dir_all(&work);
    if result.is_err() {
        let _ = fs::remove_file(&plan.output);
    }
    result.map(|()| plan.output.clone())
}

fn encode_and_join(
    tools: &Tools,
    plan: &ExportPlan,
    work: &Path,
    cancelled: &AtomicBool,
    report: &dyn Fn(ExportProgress),
) -> Result<(), ExportError> {
    let total = plan.total_length().as_secs_f64().max(f64::EPSILON);
    let parts = plan.segments.len();
    let mut done = Duration::ZERO;
    let mut files = Vec::with_capacity(parts);
    for (index, segment) in plan.segments.iter().enumerate() {
        let file = work.join(format!("{index:05}.mkv"));
        let progress = |time: Duration| {
            let encoded = (done + time.min(segment.length)).as_secs_f64();
            report(ExportProgress {
                fraction: encoded / total * ENCODING_SHARE,
                part: index + 1,
                parts,
            });
        };
        progress(Duration::ZERO);
        run_ffmpeg(tools, plan.segment_args(index, &file), cancelled, &progress).map_err(
            |error| match error {
                ExportError::Failed(message) => {
                    ExportError::Failed(format!("{}: {message}", segment.path.display()))
                }
                cancelled => cancelled,
            },
        )?;
        done += segment.length;
        files.push(file);
    }
    let list = work.join("parts.txt");
    fs::write(&list, concat_list(&files))
        .map_err(|error| ExportError::Failed(format!("cannot write the list of parts: {error}")))?;
    let joining = |time: Duration| {
        report(ExportProgress {
            fraction: ENCODING_SHARE + time.as_secs_f64() / total * (1.0 - ENCODING_SHARE),
            part: parts,
            parts,
        });
    };
    run_ffmpeg(tools, plan.join_args(&list), cancelled, &joining)
}

/// Runs ffmpeg, following its progress, until it ends or `cancelled` is set.
fn run_ffmpeg(
    tools: &Tools,
    args: Vec<std::ffi::OsString>,
    cancelled: &AtomicBool,
    progress: &dyn Fn(Duration),
) -> Result<(), ExportError> {
    let mut child = tools
        .ffmpeg()
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ExportError::Failed(format!("cannot run ffmpeg: {error}")))?;
    // Read the errors on the side, so that a full pipe never blocks ffmpeg.
    let errors = child.stderr.take().map(|mut stderr| {
        thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        })
    });
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines() {
            if cancelled.load(Ordering::Relaxed) {
                let _ = child.kill();
                break;
            }
            match line {
                Ok(line) => {
                    if let Some(time) = progress_time(&line) {
                        progress(time);
                    }
                }
                Err(_) => break,
            }
        }
    }
    let status = child
        .wait()
        .map_err(|error| ExportError::Failed(format!("ffmpeg stopped: {error}")))?;
    let errors = errors
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    if cancelled.load(Ordering::Relaxed) {
        Err(ExportError::Cancelled)
    } else if status.success() {
        Ok(())
    } else {
        Err(ExportError::Failed(
            last_lines(&errors, 3).unwrap_or_else(|| format!("ffmpeg failed ({status})")),
        ))
    }
}

/// The last `count` lines that say something.
fn last_lines(text: &str, count: usize) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let start = lines.len().saturating_sub(count);
    (!lines.is_empty()).then(|| lines[start..].join(" / "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_keep_their_last_lines() {
        assert_eq!(last_lines("", 3), None);
        assert_eq!(
            last_lines("a\n\n b \nc\nd\n", 3),
            Some("b / c / d".to_string())
        );
    }
}
