//! The interface. Every screen is drawn as characters in a grid, painted with
//! a monospace font in the theme's colors (the ASCII look), around the video
//! picture.
//!
//! - [`grid`], [`layout`], [`trim_bar`], [`noise`], [`screens`]: what is shown, as text
//!   (no egui there, so it is all tested as text).
//! - [`commands`]: what keys and buttons ask for.
//! - [`export_dialog`]: the export window, drawn over the editor.
//! - [`folder_browser`]: choosing a folder (to open, to export into) with
//!   the arrows and enter.
//! - [`folder_chooser`]: how many levels of sub-folders a new project opens.
//! - [`paint`]: painting the grid and the picture with egui.
//! - [`app`]: the window, its screens, input and playback.

mod app;
mod commands;
mod export_dialog;
mod folder_browser;
mod folder_chooser;
mod grid;
mod layout;
mod noise;
mod paint;
mod screens;
mod trim_bar;

pub use app::App;
