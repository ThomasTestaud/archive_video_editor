use std::fmt;
use std::time::Duration;

/// A decoded picture, ready to display.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    /// Position of the picture in the video file.
    pub pts: Duration,
    pub width: usize,
    pub height: usize,
    /// `width * height` opaque pixels, 4 bytes each (RGBA).
    pub rgba: Vec<u8>,
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("pts", &self.pts)
            .field("size", &(self.width, self.height))
            .finish_non_exhaustive()
    }
}
