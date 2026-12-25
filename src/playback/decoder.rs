//! ffmpeg processes decoding a clip into pipes. Dropping a decoder stops its
//! process; its reading thread then ends by itself.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, ChildStderr, ChildStdout, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::audio::{AudioFeeder, SampleDecoder};
use super::format::VideoFormat;
use super::frame::VideoFrame;
use crate::media::Tools;
use crate::util::Waker;

/// Frames decoded ahead of display: memory stays small (one clip, a few frames).
const FRAME_QUEUE: usize = 3;

/// Lines of ffmpeg's error output kept to explain a failure.
const ERROR_LINES: usize = 3;

/// What a video decoder produces.
#[derive(Debug)]
pub(crate) enum VideoMessage {
    Frame(VideoFrame),
    /// No more frames; `error` explains a decoding that produced nothing.
    End {
        error: Option<String>,
    },
}

/// An ffmpeg process turning a clip into frames.
pub(crate) struct VideoDecoder {
    child: Child,
    messages: Receiver<VideoMessage>,
}

impl VideoDecoder {
    /// Starts ffmpeg with `args` (see [`super::format::video_args`]). Frame `n`
    /// is stamped `origin + n / rate`.
    pub fn spawn(
        tools: &Tools,
        args: Vec<OsString>,
        format: VideoFormat,
        origin: Duration,
        waker: Waker,
    ) -> io::Result<Self> {
        let mut child = tools
            .ffmpeg()
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        match Self::start_reading(&mut child, format, origin, waker) {
            Ok(messages) => Ok(Self { child, messages }),
            Err(error) => {
                stop(&mut child);
                Err(error)
            }
        }
    }

    fn start_reading(
        child: &mut Child,
        format: VideoFormat,
        origin: Duration,
        waker: Waker,
    ) -> io::Result<Receiver<VideoMessage>> {
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(io::Error::other("ffmpeg pipes unavailable"));
        };
        let error_log = collect_errors(stderr)?;
        let (sender, messages) = mpsc::sync_channel(FRAME_QUEUE);
        thread::Builder::new()
            .name("video-decoder".into())
            .spawn(move || read_frames(stdout, error_log, format, origin, &sender, &waker))?;
        Ok(messages)
    }

    /// The next decoded message, if any (never blocks).
    pub fn next_message(&self) -> Option<VideoMessage> {
        match self.messages.try_recv() {
            Ok(message) => Some(message),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(VideoMessage::End {
                error: Some("the decoder stopped".into()),
            }),
        }
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

fn read_frames(
    mut stdout: ChildStdout,
    error_log: JoinHandle<String>,
    format: VideoFormat,
    origin: Duration,
    sender: &SyncSender<VideoMessage>,
    waker: &Waker,
) {
    let mut count = 0;
    loop {
        let mut rgba = vec![0; format.frame_bytes()];
        if stdout.read_exact(&mut rgba).is_err() {
            break; // end of the clip, or the process was stopped
        }
        let frame = VideoFrame {
            pts: origin + format.frame_rate.frame_time(count),
            width: format.width as usize,
            height: format.height as usize,
            rgba,
        };
        if sender.send(VideoMessage::Frame(frame)).is_err() {
            return; // nobody is watching any more
        }
        waker();
        count += 1;
    }
    let errors = error_log.join().unwrap_or_default();
    let error = (count == 0).then(|| {
        if errors.is_empty() {
            "no picture could be decoded".to_string()
        } else {
            errors
        }
    });
    if sender.send(VideoMessage::End { error }).is_ok() {
        waker();
    }
}

/// An ffmpeg process feeding a clip's sound to an audio track.
pub(crate) struct AudioDecoder {
    child: Child,
}

impl AudioDecoder {
    /// Starts ffmpeg with `args` (see [`super::format::audio_args`]).
    pub fn spawn(tools: &Tools, args: Vec<OsString>, feeder: AudioFeeder) -> io::Result<Self> {
        let mut child = tools
            .ffmpeg()
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let started = match child.stdout.take() {
            Some(stdout) => thread::Builder::new()
                .name("audio-decoder".into())
                .spawn(move || feed_samples(stdout, &feeder)),
            None => Err(io::Error::other("ffmpeg pipe unavailable")),
        };
        match started {
            Ok(_) => Ok(Self { child }),
            Err(error) => {
                stop(&mut child);
                Err(error)
            }
        }
    }
}

impl Drop for AudioDecoder {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

fn feed_samples(mut stdout: ChildStdout, feeder: &AudioFeeder) {
    let mut bytes = vec![0; 16 * 1024];
    let mut samples = Vec::with_capacity(bytes.len() / 4 + 1);
    let mut decoder = SampleDecoder::default();
    loop {
        let read = match stdout.read(&mut bytes) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        samples.clear();
        decoder.decode(&bytes[..read], &mut samples);
        if !feeder.push(&samples) {
            return; // the track was replaced
        }
    }
    feeder.finish();
}

/// Keeps the last lines of ffmpeg's error output. Reading it continuously also
/// prevents a chatty ffmpeg from blocking on a full pipe.
fn collect_errors(stderr: ChildStderr) -> io::Result<JoinHandle<String>> {
    thread::Builder::new()
        .name("ffmpeg-errors".into())
        .spawn(move || {
            let mut lines = VecDeque::with_capacity(ERROR_LINES + 1);
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).trim().to_string();
                if !line.is_empty() {
                    lines.push_back(line);
                    if lines.len() > ERROR_LINES {
                        lines.pop_front();
                    }
                }
            }
            Vec::from(lines).join(" / ")
        })
}

fn stop(child: &mut Child) {
    // The process may have finished already: nothing to report then.
    let _ = child.kill();
    let _ = child.wait();
}
