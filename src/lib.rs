//! Archive Video Editor: plays the videos of a folder in chronological order,
//! one at a time, and lets you trim or exclude each of them. The videos are
//! never modified: the edits live in a small text file next to them, until
//! the project is exported as one video file.
//!
//! Layers, from the bottom up:
//! - [`timecode`], [`project_file`]: the text formats.
//! - [`media`]: what `ffprobe` says about a file, and where ffmpeg lives.
//! - [`scan`], [`project`], [`loader`]: the editable project and how it is opened.
//! - [`playback`]: streaming one clip at a time through ffmpeg, with sound.
//! - [`editor`]: what the user's actions do, independently of the interface.
//! - [`export`]: writing the project as one video file.
//! - [`config`]: the user's settings (colors, font size, playback).
//! - [`ui`]: the window, drawn in ASCII; [`cli`]: the command line.

pub mod cli;
pub mod config;
pub mod editor;
pub mod export;
pub mod loader;
pub mod media;
pub mod paths;
pub mod playback;
pub mod project;
pub mod project_file;
pub mod scan;
pub mod timecode;
pub mod ui;
pub mod util;
