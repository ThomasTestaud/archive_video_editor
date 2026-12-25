//! Exporting the project as one video file: the kept part of every clip that
//! plays, one after the other, in a format, frame ratio, size and quality the
//! user chooses. Clips of other proportions are shown whole, with black bars.
//!
//! - [`options`]: what the user chooses, and the defaults (from the clips).
//! - [`plan`]: the ffmpeg command lines of an export.
//! - [`job`]: running them in the background.

pub mod job;
pub mod options;
pub mod plan;

pub use job::{ExportError, ExportEvent, ExportJob, ExportProgress};
pub use options::{ExportFolder, ExportOptions, Format, Quality, Ratio, Size, export_folders};
pub use plan::{ExportPlan, clip_shapes, output_path};
