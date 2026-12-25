//! Starts the application window.

// No console window next to the application on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

use archive_video_editor::cli::{self, Launch};
use archive_video_editor::{paths, ui};
use eframe::egui;

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let target = match cli::parse(std::env::args_os().skip(1)) {
        Ok(Launch::Open(target)) => target.or_else(|| cli::project_next_to(&paths::app_dir()?)),
        Ok(Launch::Help) => {
            print!("{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Ok(Launch::Version) => {
            println!("archive_video_editor {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("archive_video_editor: {error}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Archive Video Editor")
            .with_app_id("archive_video_editor")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 420.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    let app = Box::new(
        |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, _> {
            Ok(Box::new(ui::App::new(cc, target)))
        },
    );
    match eframe::run_native("Archive Video Editor", options, app) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("archive_video_editor: {error}");
            ExitCode::FAILURE
        }
    }
}
