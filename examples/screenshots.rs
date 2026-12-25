//! Opens a project, plays a scripted session (keys and trim bar drags) and
//! saves screenshots along the way: a way to look at the interface without
//! clicking through it.
//!
//! ```text
//! cargo run --example screenshots -- <project folder> <screenshots folder> [folders]
//! ```
//!
//! The session edits the project (and so saves its project file): use a copy.
//! With `folders`, it opens a folder without a project file instead, to look
//! at the choice of subfolders.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use archive_video_editor::ui;
use eframe::egui::{
    self, Event, Key, Modifiers, PointerButton, Pos2, RawInput, ViewportCommand, pos2,
};

/// The interface's default font size, to find the trim bar on the screen.
const FONT_SIZE: f32 = 16.0;

#[derive(Clone, Copy)]
enum Step {
    Press(Key),
    /// A key pressed with modifiers.
    Chord(Key, Modifiers),
    /// Moves the pointer over a cell of the trim bar (fractions allowed).
    PointAtBar(f32),
    MouseDown,
    MouseUp,
    Shot(&'static str),
    Quit,
}

use Step::*;

/// Cmd on macOS, as egui reports it.
const CMD: Modifiers = Modifiers {
    mac_cmd: true,
    command: true,
    ..Modifiers::NONE
};
const SHIFT: Modifiers = Modifiers::SHIFT;

const SCRIPT: &[(u64, Step)] = &[
    (0, Shot("00-opening-with-cancel")),
    (5_000, Shot("01-opened")),
    // Shift+arrows change clip; noise shows until the next picture.
    (5_200, Chord(Key::ArrowRight, SHIFT)),
    (5_240, Shot("02-noise-between-clips")),
    (7_500, Chord(Key::ArrowLeft, SHIFT)),
    // A second read of the first video (b: bis).
    (9_000, Press(Key::B)),
    (10_000, Shot("03-duplicated")),
    // Two sections: o ends the first one after one jump (4 s at first);
    // then with jumps of 2 s (d), i starts the second one 8 s later.
    (10_200, Press(Key::ArrowRight)),
    (10_300, Press(Key::O)),
    (10_400, Press(Key::D)),
    (10_450, Press(Key::ArrowRight)),
    (10_500, Press(Key::ArrowRight)),
    (10_550, Press(Key::ArrowRight)),
    (10_600, Press(Key::ArrowRight)),
    (10_700, Press(Key::I)),
    (10_900, Shot("04-two-sections")),
    // c removes the section at the playhead (the second one); undo keeps it.
    (11_000, Press(Key::C)),
    (11_400, Shot("04b-section-removed")),
    (11_700, Chord(Key::Z, CMD)),
    // Scrubbing with the pointer.
    (12_000, PointAtBar(60.5)),
    (12_050, MouseDown),
    (12_100, PointAtBar(70.5)),
    (12_150, MouseUp),
    (13_000, Shot("05-scrubbed")),
    // The folder browser, then back.
    (13_200, Chord(Key::O, CMD)),
    (13_400, Press(Key::ArrowDown)),
    (14_000, Shot("06-folder-browser")),
    // Its third line lists the drives and places.
    (14_200, Press(Key::Home)),
    (14_300, Press(Key::ArrowDown)),
    (14_400, Press(Key::ArrowDown)),
    (14_500, Press(Key::Enter)),
    (15_000, Shot("06b-drives-and-places")),
    (15_200, Press(Key::Escape)),
    // The export window: enter on the folder line opens the folder browser,
    // escape comes back; then change the ratio, and export.
    (15_600, Press(Key::E)),
    (16_900, Shot("07-export-window")),
    (17_100, Press(Key::ArrowUp)),
    (17_200, Press(Key::ArrowUp)),
    (17_300, Press(Key::Enter)),
    (18_000, Shot("08-export-folder")),
    (18_200, Press(Key::Escape)),
    (18_400, Press(Key::ArrowDown)),
    (18_500, Press(Key::ArrowDown)),
    (18_600, Press(Key::ArrowDown)),
    (18_800, Press(Key::ArrowRight)),
    (19_700, Shot("09-ratio-changed")),
    (19_900, Press(Key::ArrowLeft)),
    (20_100, Press(Key::Enter)),
    (22_900, Shot("10-exporting")),
    (94_900, Shot("11-exported")),
    (95_400, Press(Key::Escape)),
    (95_900, Press(Key::Enter)),
    (98_400, Shot("12-fullscreen")),
    (98_600, Press(Key::Escape)),
    (99_900, Quit),
];

/// A folder with subfolders opened for the first time.
const FOLDERS_SCRIPT: &[(u64, Step)] = &[
    (1_500, Shot("13-subfolders-all")),
    (1_700, Press(Key::ArrowLeft)),
    (1_900, Press(Key::ArrowLeft)),
    (2_500, Shot("14-subfolders-fewer")),
    (2_700, Press(Key::Enter)),
    (8_000, Shot("15-subfolders-opened")),
    (8_500, Quit),
];

struct Session {
    script: &'static [(u64, Step)],
    app: ui::App,
    out: PathBuf,
    started: Instant,
    next: usize,
    pointer: Pos2,
}

impl Session {
    /// Where a cell of the trim bar is on the screen (the layout of `ui`: the
    /// bar is on the second row from the bottom, from the second column).
    fn bar_cell(ctx: &egui::Context, raw: &RawInput, cell: f32) -> Pos2 {
        let font = egui::FontId::monospace(FONT_SIZE);
        let (width, height) =
            ctx.fonts_mut(|fonts| (fonts.glyph_width(&font, 'M'), fonts.row_height(&font)));
        let area = raw.screen_rect.unwrap_or_else(|| ctx.content_rect());
        let (cols, rows) = (
            (area.width() / width).floor(),
            (area.height() / height).floor(),
        );
        let origin = area.min + (area.size() - egui::vec2(cols * width, rows * height)) / 2.0;
        pos2(
            origin.x + (1.0 + cell) * width,
            origin.y + (rows - 2.0 + 0.5) * height,
        )
    }
}

impl eframe::App for Session {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(visuals)
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut RawInput) {
        raw.focused = true;
        // Paint every frame even when the window is behind others, so that each
        // step gets its own frame.
        ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
        let elapsed = self.started.elapsed();
        while let Some(&(at, step)) = self.script.get(self.next)
            && elapsed >= Duration::from_millis(at)
        {
            self.next += 1;
            let button = |pressed| Event::PointerButton {
                pos: self.pointer,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            match step {
                Press(key) | Chord(key, _) => {
                    let modifiers = match step {
                        Chord(_, modifiers) => modifiers,
                        _ => Modifiers::NONE,
                    };
                    for pressed in [true, false] {
                        raw.events.push(Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers,
                        });
                    }
                }
                PointAtBar(cell) => {
                    self.pointer = Self::bar_cell(ctx, raw, cell);
                    raw.events.push(Event::PointerMoved(self.pointer));
                }
                MouseDown => raw.events.push(button(true)),
                MouseUp => raw.events.push(button(false)),
                Shot(name) => {
                    let path = self.out.join(format!("{name}.png"));
                    ctx.request_screenshot(move |image| match save_png(&path, &image) {
                        Ok(()) => println!("saved {}", path.display()),
                        Err(error) => eprintln!("cannot save {}: {error}", path.display()),
                    });
                }
                Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
            }
        }
        ctx.request_repaint();
    }
}

fn save_png(path: &Path, image: &egui::ColorImage) -> Result<(), Box<dyn std::error::Error>> {
    let file = BufWriter::new(File::create(path)?);
    let mut encoder = png::Encoder::new(file, image.width() as u32, image.height() as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(image.as_raw())?;
    Ok(())
}

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(project), Some(out)) = (args.next(), args.next()) else {
        eprintln!("usage: screenshots <project folder> <screenshots folder> [folders]");
        std::process::exit(2);
    };
    let script = match args.next() {
        Some(name) if name.as_os_str() == "folders" => FOLDERS_SCRIPT,
        _ => SCRIPT,
    };
    std::fs::create_dir_all(&out).expect("cannot create the screenshots folder");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "screenshots",
        options,
        Box::new(move |cc| {
            let app = ui::App::new(cc, Some(project));
            Ok(Box::new(Session {
                script,
                app,
                out,
                started: Instant::now(),
                next: 0,
                pointer: Pos2::ZERO,
            }))
        }),
    )
}
