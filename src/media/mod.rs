//! Everything that talks to `ffmpeg` and `ffprobe`, and what they tell us.

pub mod date;
pub mod probe;
pub mod tools;

pub use date::{DateSource, RecordingDate};
pub use probe::{FrameRate, MediaInfo, ProbeError, VideoInfo, probe_file};
pub use tools::{Tools, ToolsNotFound};
