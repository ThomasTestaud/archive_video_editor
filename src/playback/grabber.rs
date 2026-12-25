//! Single frames decoded on demand: the previews shown while the user drags on
//! the trim bar. Only the latest request matters, so a new request replaces
//! the one waiting to start.

use std::ffi::OsString;
use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use super::format::VideoFormat;
use super::frame::VideoFrame;
use crate::media::Tools;
use crate::util::{Waker, lock};

/// A frame to decode (see [`super::format::video_args`] with `single_frame`).
pub(crate) struct GrabRequest {
    pub args: Vec<OsString>,
    pub format: VideoFormat,
    pub position: Duration,
}

pub(crate) type GrabResult = Result<VideoFrame, String>;

/// Decodes requested frames, one at a time, on a background thread.
pub(crate) struct FrameGrabber {
    shared: Arc<Shared>,
    results: Receiver<(u64, GrabResult)>,
}

struct Shared {
    slot: Mutex<Slot>,
    wake: Condvar,
}

#[derive(Default)]
struct Slot {
    next_id: u64,
    request: Option<(u64, GrabRequest)>,
    working: bool,
    closed: bool,
}

impl FrameGrabber {
    pub fn new(tools: Tools, waker: Waker) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            slot: Mutex::new(Slot::default()),
            wake: Condvar::new(),
        });
        let (sender, results) = mpsc::channel();
        let worker = Arc::clone(&shared);
        thread::Builder::new()
            .name("frame-grabber".into())
            .spawn(move || worker.run(&tools, &sender, &waker))?;
        Ok(Self { shared, results })
    }

    /// Asks for a frame, replacing the request waiting to start. Returns the
    /// request's number: numbers grow with each request.
    pub fn request(&self, request: GrabRequest) -> u64 {
        let mut slot = lock(&self.shared.slot);
        let id = slot.next_id;
        slot.next_id += 1;
        slot.request = Some((id, request));
        drop(slot);
        self.shared.wake.notify_one();
        id
    }

    /// Forgets the waiting request and the results not taken yet.
    pub fn cancel(&self) {
        lock(&self.shared.slot).request = None;
        while self.results.try_recv().is_ok() {}
    }

    /// The newest result for a request numbered `min_id` or later, if any arrived.
    pub fn latest(&self, min_id: u64) -> Option<GrabResult> {
        self.results
            .try_iter()
            .filter(|(id, _)| *id >= min_id)
            .last()
            .map(|(_, result)| result)
    }

    pub fn is_busy(&self) -> bool {
        let slot = lock(&self.shared.slot);
        slot.working || slot.request.is_some()
    }
}

impl Drop for FrameGrabber {
    fn drop(&mut self) {
        lock(&self.shared.slot).closed = true;
        self.shared.wake.notify_one();
    }
}

impl Shared {
    fn run(&self, tools: &Tools, results: &Sender<(u64, GrabResult)>, waker: &Waker) {
        loop {
            let (id, request) = {
                let mut slot = lock(&self.slot);
                slot.working = false;
                loop {
                    if slot.closed {
                        return;
                    }
                    if let Some(request) = slot.request.take() {
                        slot.working = true;
                        break request;
                    }
                    slot = self.wake.wait(slot).unwrap_or_else(PoisonError::into_inner);
                }
            };
            if results.send((id, grab(tools, &request))).is_err() {
                return;
            }
            waker();
        }
    }
}

fn grab(tools: &Tools, request: &GrabRequest) -> GrabResult {
    let output = tools
        .ffmpeg()
        .args(&request.args)
        .output()
        .map_err(|error| format!("cannot run ffmpeg: {error}"))?;
    let bytes = request.format.frame_bytes();
    if output.stdout.len() < bytes {
        let errors = String::from_utf8_lossy(&output.stderr);
        let reason = errors
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("no picture at this position");
        return Err(reason.trim().to_string());
    }
    let mut rgba = output.stdout;
    rgba.truncate(bytes);
    Ok(VideoFrame {
        pts: request.position,
        width: request.format.width as usize,
        height: request.format.height as usize,
        rgba,
    })
}
