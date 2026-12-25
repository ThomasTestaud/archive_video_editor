//! The application window: which screen is shown, input, playback and painting.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, ColorImage, CursorIcon, FontId, Key, Modifiers, PointerButton, Pos2,
    TextureHandle, TextureOptions, ViewportCommand, vec2,
};

use super::commands::{self, Command, DEFAULT_JUMP, VOLUME_STEP};
use super::export_dialog::{ExportCommand, ExportDialog, Field, Stage};
use super::folder_browser::{BrowserCommand, FolderBrowser, Outcome, Purpose};
use super::folder_chooser::{FolderChooser, FoldersCommand};
use super::grid::{CellRect, Grid, Style};
use super::layout::Layout;
use super::noise::{self, NOISE_FRAME};
use super::paint::{GridGeometry, Palette, WHOLE_PICTURE, fit_rect, paint_grid};
use super::screens::{self, EditorView, Hotspots, Sound};
use crate::config::{self, Config};
use crate::editor::{Action, BarTarget, Editor, Notice, Resume};
use crate::export::{
    ExportError, ExportEvent, ExportJob, ExportOptions, ExportPlan, ExportProgress, clip_shapes,
    export_folders, output_path,
};
use crate::loader::{self, LoadEvent, LoadHandle, LoadRequest, ProbeCache};
use crate::media::Tools;
use crate::paths;
use crate::playback::{PlaybackControl, Player, PlayerSettings, VideoFrame};
use crate::project::{Project, ProjectLocation};
use crate::scan::{FolderTree, Subfolders, VideoFilter};
use crate::util::{FileWatch, Waker};

const APP_TITLE: &str = "Archive Video Editor";

/// How long messages for the user stay on screen.
const NOTICE_TIME: Duration = Duration::from_secs(4);
const ERROR_TIME: Duration = Duration::from_secs(8);

/// In fullscreen, the pointer hides after this long without moving.
const POINTER_HIDE_DELAY: Duration = Duration::from_secs(2);

pub struct App {
    ctx: egui::Context,
    settings: Settings,
    palette: Palette,
    /// Found at start-up; without them, nothing can be opened.
    tools: Option<Tools>,
    player: Option<Player>,
    /// Probe results, kept so that reading a project again is quick.
    cache: ProbeCache,
    screen: Screen,
    /// The last folder or file asked for, to try again.
    target: Option<PathBuf>,
    /// The open project being read again in the background.
    reload: Option<Loading>,
    /// The videos of the open project still being read, while it plays.
    background: Option<Background>,
    picture: Picture,
    /// Only the video is shown.
    fullscreen: bool,
    /// The window's fullscreen state, as last reported by the system.
    window_fullscreen: bool,
    help: bool,
    notice: Option<(Notice, Instant)>,
    /// What the last painted screen can be clicked on, and where its cells are.
    hotspots: Hotspots,
    geometry: Option<GridGeometry>,
    /// Mouse wheel movement not yet turned into whole lines.
    wheel: f32,
    /// The last pointer position given to the editor during a drag on the bar.
    drag_x: Option<f32>,
    pointer: Option<Pos2>,
    pointer_moved_at: Instant,
    /// The export window, while open.
    export: Option<ExportDialog>,
    /// Choosing a folder (to open, or to export into), over the screen.
    browser: Option<FolderBrowser>,
    /// The export running in the background (dropping it cancels it).
    export_job: Option<ExportJob>,
    /// The last folder chosen for exports.
    export_folder: Option<PathBuf>,
    /// How far the arrow keys jump.
    jump: Duration,
    /// When the app started: the noise picture follows the time since.
    started: Instant,
    waker: Waker,
    title: String,
}

enum Screen {
    Welcome,
    Loading(Box<Loading>),
    /// Asks how deep to look in the subfolders of a folder opened for the
    /// first time.
    Folders(Box<Folders>),
    Editing(Box<Editor>),
    Failed {
        title: String,
        message: String,
    },
}

impl App {
    /// Starts on the welcome screen, or opens `target` (a folder, a project
    /// file or a video).
    pub fn new(cc: &eframe::CreationContext<'_>, target: Option<PathBuf>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let repaint = ctx.clone();
        let waker: Waker = Arc::new(move || repaint.request_repaint());
        let (settings, settings_error) = Settings::load();
        let mut app = Self {
            ctx,
            palette: Palette::new(&settings.config.theme),
            settings,
            tools: None,
            player: None,
            cache: ProbeCache::default(),
            screen: Screen::Welcome,
            target: None,
            reload: None,
            background: None,
            picture: Picture::default(),
            fullscreen: false,
            window_fullscreen: false,
            help: false,
            notice: None,
            hotspots: Hotspots::default(),
            geometry: None,
            wheel: 0.0,
            drag_x: None,
            pointer: None,
            pointer_moved_at: Instant::now(),
            export: None,
            browser: None,
            export_job: None,
            export_folder: None,
            jump: DEFAULT_JUMP,
            started: Instant::now(),
            waker,
            title: APP_TITLE.to_string(),
        };
        app.start_playback();
        if let Some(error) = settings_error {
            app.notify(Notice {
                text: error,
                is_error: true,
            });
        }
        if let Some(target) = target {
            app.open(target);
        }
        app
    }

    fn start_playback(&mut self) {
        let tools = match Tools::locate() {
            Ok(tools) => tools,
            Err(error) => {
                self.fail("FFMPEG WAS NOT FOUND", error.to_string());
                return;
            }
        };
        let volume = self.settings.config.playback.volume;
        match Player::new(
            tools.clone(),
            self.settings.player(),
            volume,
            self.waker.clone(),
        ) {
            Ok(player) => {
                self.tools = Some(tools);
                self.player = Some(player);
            }
            Err(error) => self.fail("PLAYBACK COULD NOT START", error.to_string()),
        }
    }

    fn fail(&mut self, title: &str, message: String) {
        log::error!("{title}: {message}");
        self.screen = Screen::Failed {
            title: title.to_string(),
            message,
        };
    }

    // --- Projects ---

    /// Opens the project of a folder, of a project file, or of a video's folder.
    fn open(&mut self, target: PathBuf) {
        let Some(tools) = self.tools.clone() else {
            return;
        };
        if self.export_job.is_some() {
            self.notify(Notice {
                text: "An export is running: cancel it or wait for its end".into(),
                is_error: true,
            });
            return;
        }
        self.export = None;
        self.browser = None;
        // Kept to go back to it if the opening is cancelled.
        let previous = match std::mem::replace(&mut self.screen, Screen::Welcome) {
            Screen::Editing(editor) => {
                let resume = self
                    .player
                    .as_ref()
                    .and_then(|player| editor.resume_point(player));
                Some(Previous {
                    project: editor.into_project(),
                    resume,
                    background: self.background.take(),
                })
            }
            Screen::Loading(loading) => loading.previous,
            Screen::Folders(folders) => folders.previous,
            Screen::Welcome | Screen::Failed { .. } => None,
        };
        if let Some(player) = &mut self.player {
            player.unload();
        }
        self.picture.clear();
        self.reload = None;
        self.help = false;
        self.set_title(APP_TITLE.to_string());
        let name = target.file_name().map_or_else(
            || target.display().to_string(),
            |name| name.to_string_lossy().into(),
        );
        self.target = Some(target.clone());
        // A folder without a project file is new: when it has subfolders,
        // ask first how deep to look in them.
        let new_folder = ProjectLocation::resolve(&target)
            .ok()
            .filter(|location| !location.file.exists());
        let pending = match new_folder {
            Some(location) => {
                loader::spawn_folder_tree(location.root, self.settings.filter(), self.waker.clone())
                    .map(Pending::Folders)
            }
            None => self
                .start_loading(target.clone(), tools, None)
                .map(Pending::Project),
        };
        match pending {
            Ok(pending) => {
                self.screen =
                    Screen::Loading(Box::new(Loading::new(name, target, pending, previous)));
            }
            Err(error) => self.fail("COULD NOT OPEN THE FOLDER", error.to_string()),
        }
    }

    /// Reads the project of `target`, looking as deep in the subfolders as
    /// `subfolders` says; `save` writes its project file once read.
    fn load(
        &mut self,
        name: String,
        target: PathBuf,
        subfolders: Option<Subfolders>,
        save: bool,
        previous: Option<Previous>,
    ) {
        let Some(tools) = self.tools.clone() else {
            return;
        };
        match self.start_loading(target.clone(), tools, subfolders) {
            Ok(handle) => {
                let mut loading = Loading::new(name, target, Pending::Project(handle), previous);
                loading.save = save;
                self.screen = Screen::Loading(Box::new(loading));
            }
            Err(error) => self.fail("COULD NOT OPEN THE FOLDER", error.to_string()),
        }
    }

    /// Stops opening a project (its loader stops when dropped), back to the
    /// project open before, or to the welcome screen.
    fn cancel_opening(&mut self) {
        let previous = match std::mem::replace(&mut self.screen, Screen::Welcome) {
            Screen::Loading(loading) => loading.previous,
            Screen::Folders(folders) => folders.previous,
            other => {
                self.screen = other;
                return;
            }
        };
        if let Some(previous) = previous {
            self.show_project(previous.project, previous.resume);
            self.background = previous.background;
        }
    }

    fn run_folders(&mut self, command: FoldersCommand) {
        match command {
            FoldersCommand::Open => {
                let Screen::Folders(folders) = std::mem::replace(&mut self.screen, Screen::Welcome)
                else {
                    return;
                };
                let Folders {
                    chooser,
                    target,
                    name,
                    previous,
                } = *folders;
                self.load(name, target, Some(chooser.subfolders), true, previous);
            }
            FoldersCommand::Cancel => self.cancel_opening(),
            other => {
                if let Screen::Folders(folders) = &mut self.screen {
                    folders.chooser.apply(other);
                }
            }
        }
    }

    fn start_loading(
        &self,
        target: PathBuf,
        tools: Tools,
        subfolders: Option<Subfolders>,
    ) -> io::Result<LoadHandle> {
        let request = LoadRequest {
            target,
            tools,
            filter: self.settings.filter(),
            subfolders,
            cache: self.cache.clone(),
        };
        loader::spawn(request, self.waker.clone())
    }

    /// Reads the open project again (new videos, edited project file) in the
    /// background, or tries again to open the last folder.
    fn reload(&mut self) {
        let Screen::Editing(editor) = &self.screen else {
            if matches!(self.screen, Screen::Failed { .. })
                && let Some(target) = self.target.clone()
            {
                self.open(target);
            }
            return;
        };
        let (Some(tools), None) = (self.tools.clone(), &self.reload) else {
            return;
        };
        if self.background.is_some() {
            self.notify(Notice {
                text: "The videos are still being read: try again once they are".into(),
                is_error: false,
            });
            return;
        }
        let location = editor.project().location();
        // The project file when it exists: the folder could hold several.
        let target = if location.file.exists() {
            location.file.clone()
        } else {
            location.root.clone()
        };
        let subfolders = Some(editor.project().subfolders());
        match self.start_loading(target.clone(), tools, subfolders) {
            Ok(handle) => {
                let mut reload =
                    Loading::new(String::new(), target, Pending::Project(handle), None);
                // The project shown stays until the new one is wholly read.
                reload.show_early = false;
                self.reload = Some(reload);
            }
            Err(error) => self.notify(Notice {
                text: format!("Could not read the project again: {error}"),
                is_error: true,
            }),
        }
    }

    /// Gives the editor the videos read since the last call, while the
    /// project plays.
    fn poll_background(&mut self) {
        let Some(background) = &mut self.background else {
            return;
        };
        let (Screen::Editing(editor), Some(player)) = (&mut self.screen, &mut self.player) else {
            return;
        };
        loop {
            match background.handle.events.try_recv() {
                Ok(LoadEvent::Probed { file, done }) => {
                    background.done = done;
                    editor.video_read(&file, player);
                }
                Ok(LoadEvent::Started { .. } | LoadEvent::Failed(_)) => {}
                Err(TryRecvError::Empty) => return,
                Ok(LoadEvent::Finished) => break,
                Err(TryRecvError::Disconnected) => {
                    editor.stop_reading("not read: reading the videos stopped", player);
                    break;
                }
            }
        }
        self.background = None;
    }

    fn poll_loading(&mut self) {
        self.poll_background();
        if let Screen::Loading(loading) = &mut self.screen
            && let Some(loaded) = loading.poll()
        {
            let Screen::Loading(loading) = std::mem::replace(&mut self.screen, Screen::Welcome)
            else {
                unreachable!("the screen was just matched");
            };
            self.loaded(*loading, loaded);
        }
        if let Some(reload) = &mut self.reload
            && let Some(loaded) = reload.poll()
        {
            self.reload = None;
            let Loaded::Project(result) = loaded else {
                return;
            };
            match result {
                Ok(project) => {
                    let resume = match (&self.screen, &self.player) {
                        (Screen::Editing(editor), Some(player)) => editor.resume_point(player),
                        _ => None,
                    };
                    self.show_project(project, resume);
                }
                Err(message) => self.notify(Notice {
                    text: format!("Could not read the project again: {message}"),
                    is_error: true,
                }),
            }
        }
    }

    /// What to do once `loading` has read what it was reading.
    fn loaded(&mut self, loading: Loading, loaded: Loaded) {
        let Loading {
            name,
            target,
            save,
            previous,
            pending,
            done,
            total,
            finished,
            ..
        } = loading;
        match loaded {
            Loaded::Folders(Ok(tree)) if tree.depth() > 0 => {
                self.screen = Screen::Folders(Box::new(Folders {
                    chooser: FolderChooser::new(tree),
                    target,
                    name,
                    previous,
                }));
            }
            Loaded::Folders(Ok(_)) => self.load(name, target, None, false, previous),
            Loaded::Folders(Err(message)) => self.fail("COULD NOT OPEN THE FOLDER", message),
            Loaded::Project(Ok(project)) => {
                // Remember the depth chosen, even before the first edit.
                if save && let Err(error) = project.save() {
                    self.notify(Notice {
                        text: format!("Could not write the project file: {error}"),
                        is_error: true,
                    });
                }
                self.show_project(project, None);
                // The other videos go on being read while the first one plays.
                self.background = match pending {
                    Pending::Project(handle) if !finished => Some(Background {
                        handle,
                        done,
                        total,
                    }),
                    _ => None,
                };
            }
            Loaded::Project(Err(message)) => self.fail("COULD NOT OPEN THE PROJECT", message),
        }
    }

    fn show_project(&mut self, project: Project, resume: Option<Resume>) {
        let Some(player) = &mut self.player else {
            return;
        };
        let editor = Editor::open(project, resume.as_ref(), player);
        self.set_title(format!("{} - {APP_TITLE}", editor.project().name()));
        self.screen = Screen::Editing(Box::new(editor));
    }

    /// Reads the project again when another program changed its file.
    fn poll_project_file(&mut self, now: Instant) {
        if self.reload.is_none()
            && self.background.is_none()
            && let Screen::Editing(editor) = &mut self.screen
            && editor.project_file_changed(now)
        {
            self.notify(Notice {
                text: "The project file changed: reading it again".into(),
                is_error: false,
            });
            self.reload();
        }
    }

    fn poll_settings(&mut self, now: Instant) {
        match self.settings.poll(now) {
            Some(Ok(())) => {
                self.palette = Palette::new(&self.settings.config.theme);
                if let Some(player) = &mut self.player {
                    player.set_settings(self.settings.player());
                }
                self.notify(Notice {
                    text: "Settings applied".into(),
                    is_error: false,
                });
            }
            Some(Err(error)) => self.notify(Notice {
                text: error,
                is_error: true,
            }),
            None => {}
        }
    }

    /// Asks the user for a folder to open, in the folder browser: it starts
    /// next to the project open (or the last folder asked for), on it.
    fn ask_for_folder(&mut self) {
        if self.tools.is_none() {
            return;
        }
        if self.export_job.is_some() {
            self.notify(Notice {
                text: "An export is running: cancel it or wait for its end".into(),
                is_error: true,
            });
            return;
        }
        if let Some(player) = &mut self.player {
            player.set_playing(false);
        }
        let current = match &self.screen {
            Screen::Editing(editor) => Some(editor.project().location().root.clone()),
            _ => self.target.as_ref().map(|target| {
                if target.is_dir() {
                    target.clone()
                } else {
                    target.parent().unwrap_or(target).to_path_buf()
                }
            }),
        };
        let (start, select) = match current {
            Some(folder) => match folder.parent() {
                Some(parent) => (parent.to_path_buf(), Some(folder)),
                None => (folder, None),
            },
            None => (
                paths::home_dir().unwrap_or_else(|| PathBuf::from("/")),
                None,
            ),
        };
        self.show_browser(FolderBrowser::new(
            Purpose::Open,
            self.settings.filter(),
            &start,
            select.as_deref(),
        ));
    }

    fn show_browser(&mut self, browser: FolderBrowser) {
        self.help = false;
        self.set_fullscreen(false);
        self.wheel = 0.0;
        self.browser = Some(browser);
    }

    /// Runs a command of the folder browser, and what was chosen.
    fn run_browser(&mut self, command: BrowserCommand) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        let Some(outcome) = browser.apply(command) else {
            return;
        };
        let purpose = browser.purpose;
        let folder = match outcome {
            Outcome::Chosen(folder) => folder,
            Outcome::Cancelled => {
                self.browser = None; // back to the screen below
                return;
            }
            Outcome::SystemWindow { from } => {
                let title = match purpose {
                    Purpose::Open => "Open a folder of videos",
                    Purpose::Export => "Export the video into this folder",
                };
                let start = from.or_else(paths::home_dir);
                let mut dialog = rfd::FileDialog::new().set_title(title);
                if let Some(start) = start {
                    dialog = dialog.set_directory(start);
                }
                match dialog.pick_folder() {
                    Some(folder) => folder,
                    None => return, // nothing chosen: back to the browser
                }
            }
        };
        self.browser = None;
        match purpose {
            Purpose::Open => self.open(folder),
            Purpose::Export => {
                if let Some(dialog) = &mut self.export {
                    dialog.options.folder = folder.clone();
                    // Next comes the name; enter there exports.
                    dialog.selected = Field::Name;
                    self.export_folder = Some(folder);
                }
            }
        }
    }

    // --- Playback ---

    fn tick_player(&mut self) {
        let Some(player) = &mut self.player else {
            return;
        };
        let tick = player.tick();
        let editor = match &mut self.screen {
            Screen::Editing(editor) => Some(editor),
            _ => None,
        };
        if let Some(frame) = tick.frame {
            let clip = editor
                .as_ref()
                .and_then(|editor| editor.current_clip())
                .map(|clip| clip.key.clone());
            self.picture.show(&self.ctx, frame, clip);
        }
        if tick.next_section {
            // Noise until the next section's first picture, as between clips.
            self.picture.clear();
        }
        if tick.finished
            && let Some(editor) = editor
        {
            editor.clip_finished(player);
        }
        if let Some(error) = tick.error {
            self.notify(Notice {
                text: error,
                is_error: true,
            });
        }
    }

    fn sound(&self) -> Sound {
        match &self.player {
            Some(player) if player.has_sound_output() && player.is_muted() => Sound::Muted,
            Some(player) if player.has_sound_output() => Sound::On,
            _ => Sound::Unavailable,
        }
    }

    /// The current clip's picture, once there is one.
    fn current_picture(&self) -> Option<&TextureHandle> {
        let Screen::Editing(editor) = &self.screen else {
            return None;
        };
        self.picture
            .of(editor.current_clip().map(|clip| clip.key.as_str()))
    }

    /// Between two videos: the current one can play, but its first picture
    /// is not there yet.
    fn waiting_for_picture(&self) -> bool {
        let Screen::Editing(editor) = &self.screen else {
            return false;
        };
        editor
            .current_clip()
            .is_some_and(|clip| clip.info().is_some() || clip.is_pending())
            && self.current_picture().is_none()
    }

    fn noise_seed(&self) -> u64 {
        (self.started.elapsed().as_millis() / NOISE_FRAME.as_millis()) as u64
    }

    // --- Commands ---

    fn run(&mut self, command: Command) {
        match command {
            Command::Edit(action) => {
                if let (Screen::Editing(editor), Some(player)) =
                    (&mut self.screen, &mut self.player)
                {
                    editor.apply(action, player);
                }
            }
            Command::Jump { forward } => {
                let action = if forward {
                    Action::SeekForward(self.jump)
                } else {
                    Action::SeekBackward(self.jump)
                };
                self.run(Command::Edit(action));
            }
            Command::SetJump(jump) => {
                self.jump = jump;
                self.notify(Notice {
                    text: format!("Jump size: {}", crate::timecode::format_compact(jump)),
                    is_error: false,
                });
            }
            Command::ToggleFullscreen => self.set_fullscreen(!self.fullscreen),
            Command::Back if matches!(self.screen, Screen::Loading(_) | Screen::Folders(_)) => {
                self.cancel_opening();
            }
            Command::Folders(command) => self.run_folders(command),
            Command::Browse(command) => self.run_browser(command),
            Command::CancelOpening => self.cancel_opening(),
            Command::Export(command) => self.run_export(command),
            Command::Back => {
                if self.help {
                    self.help = false;
                } else {
                    self.set_fullscreen(false);
                }
            }
            Command::ToggleMute => {
                if let Some(player) = &mut self.player {
                    player.set_muted(!player.is_muted());
                    let text = if player.is_muted() {
                        "Sound off"
                    } else {
                        "Sound on"
                    };
                    self.notify(Notice {
                        text: text.into(),
                        is_error: false,
                    });
                }
            }
            Command::VolumeUp | Command::VolumeDown => {
                if let Some(player) = &mut self.player {
                    let step = if command == Command::VolumeUp {
                        VOLUME_STEP
                    } else {
                        -VOLUME_STEP
                    };
                    player.set_muted(false);
                    player.set_volume(player.volume() + step);
                    let text = format!("Volume {:.0}%", player.volume() * 100.0);
                    self.notify(Notice {
                        text,
                        is_error: false,
                    });
                }
            }
            Command::Open => self.ask_for_folder(),
            Command::Reload => self.reload(),
            Command::ToggleHelp => {
                self.help = !self.help;
                self.set_fullscreen(false);
            }
        }
    }

    /// Shows only the video, on the whole screen (only while editing).
    fn set_fullscreen(&mut self, on: bool) {
        let on = on && matches!(self.screen, Screen::Editing(_));
        if on {
            self.help = false;
        }
        if on != self.fullscreen {
            self.fullscreen = on;
            self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
        }
    }

    /// Leaves fullscreen when the system takes the window out of it.
    fn follow_window_fullscreen(&mut self) {
        let window = self
            .ctx
            .input(|input| input.viewport().fullscreen)
            .unwrap_or(self.window_fullscreen);
        if self.window_fullscreen && !window {
            self.fullscreen = false;
        }
        self.window_fullscreen = window;
    }

    fn set_title(&mut self, title: String) {
        if title != self.title {
            self.ctx
                .send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn notify(&mut self, notice: Notice) {
        if notice.is_error {
            log::warn!("{}", notice.text);
        } else {
            log::info!("{}", notice.text);
        }
        let time = if notice.is_error {
            ERROR_TIME
        } else {
            NOTICE_TIME
        };
        self.notice = Some((notice, Instant::now() + time));
    }

    fn collect_notices(&mut self, now: Instant) {
        let notices = match &mut self.screen {
            Screen::Editing(editor) => editor.take_notices(),
            _ => Vec::new(),
        };
        for notice in notices {
            self.notify(notice);
        }
        if self.notice.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.notice = None;
        }
    }

    // --- Export ---

    fn run_export(&mut self, command: ExportCommand) {
        match command {
            ExportCommand::Open => self.open_export(),
            ExportCommand::Close => {
                if !self.export.as_ref().is_some_and(ExportDialog::is_running) {
                    self.export = None;
                }
            }
            ExportCommand::ChooseFolder => self.choose_export_folder(),
            ExportCommand::Select(_)
            | ExportCommand::Change { .. }
            | ExportCommand::Erase
            | ExportCommand::ClearName
            | ExportCommand::PickFolders
            | ExportCommand::MoveFolderCursor { .. }
            | ExportCommand::ToggleFolder(_)
            | ExportCommand::AllFolders
            | ExportCommand::DonePicking => {
                if let (Some(dialog), Screen::Editing(editor)) = (&mut self.export, &self.screen)
                    && dialog.stage == Stage::Choosing
                {
                    dialog.choose(command);
                    dialog.summary = export_summary(editor.project(), &dialog.options);
                }
            }
            ExportCommand::Start => self.start_export(),
            ExportCommand::SwitchButton => {
                if let Some(dialog) = &mut self.export {
                    dialog.choose(command);
                }
            }
            ExportCommand::Cancel => {
                self.export_job = None; // stops ffmpeg and removes the parts
                self.export = None;
                self.notify(Notice {
                    text: "Export cancelled".into(),
                    is_error: false,
                });
            }
            ExportCommand::Reveal => {
                if let Some(Stage::Done(path)) = self.export.as_ref().map(|dialog| &dialog.stage)
                    && let Err(error) = crate::paths::reveal(path)
                {
                    self.notify(Notice {
                        text: format!("Cannot show the file: {error}"),
                        is_error: true,
                    });
                }
            }
        }
    }

    /// Opens the export window, with the defaults for this project.
    fn open_export(&mut self) {
        let Screen::Editing(editor) = &self.screen else {
            return;
        };
        if self.export.is_some() {
            return;
        }
        if editor.project().is_reading() {
            self.notify(Notice {
                text: "The videos are still being read: export once they are".into(),
                is_error: true,
            });
            return;
        }
        let project = editor.project();
        let root = project.location().root.clone();
        let folder = self
            .export_folder
            .clone()
            .or_else(crate::paths::videos_dir)
            .unwrap_or_else(|| root.parent().unwrap_or(&root).to_path_buf());
        let options = ExportOptions::defaults(folder, &clip_shapes(project));
        let summary = export_summary(project, &options);
        let (name, folders) = (project.name(), export_folders(project));
        if let Some(player) = &mut self.player {
            player.set_playing(false);
        }
        self.help = false;
        self.set_fullscreen(false);
        self.export = Some(ExportDialog::new(options, summary, root, name, folders));
    }

    /// The folder browser, to choose where the export goes.
    fn choose_export_folder(&mut self) {
        let Some(dialog) = &self.export else {
            return;
        };
        let browser = FolderBrowser::new(
            Purpose::Export,
            self.settings.filter(),
            &dialog.options.folder,
            None,
        );
        self.show_browser(browser);
    }

    /// The file the export would write (never an existing one).
    fn export_output(&self) -> Option<PathBuf> {
        let (Screen::Editing(editor), Some(dialog)) = (&self.screen, &self.export) else {
            return None;
        };
        let options = &dialog.options;
        let name = dialog.file_name();
        let name = if name.is_empty() {
            editor.project().name()
        } else {
            name
        };
        Some(output_path(
            &options.folder,
            &name,
            options.format.extension(),
            Path::exists,
        ))
    }

    fn start_export(&mut self) {
        let output = self.export_output();
        let (Screen::Editing(editor), Some(dialog), Some(tools), Some(output)) =
            (&self.screen, &mut self.export, &self.tools, output)
        else {
            return;
        };
        if !matches!(dialog.stage, Stage::Choosing) {
            return;
        }
        let Some(plan) = ExportPlan::new(editor.project(), &dialog.options, output.clone()) else {
            return; // nothing plays: the window says so
        };
        let parts = plan.segments.len();
        match ExportJob::start(tools.clone(), plan, self.waker.clone()) {
            Ok(job) => {
                self.export_folder = Some(dialog.options.folder.clone());
                dialog.stage = Stage::Running {
                    output,
                    progress: ExportProgress {
                        fraction: 0.0,
                        part: 1,
                        parts,
                    },
                    started: Instant::now(),
                };
                self.export_job = Some(job);
            }
            Err(error) => dialog.stage = Stage::Failed(format!("Cannot start: {error}")),
        }
    }

    /// Follows the running export.
    fn poll_export(&mut self) {
        let Some(job) = &self.export_job else { return };
        let mut finished = None;
        while let Ok(event) = job.events.try_recv() {
            match event {
                ExportEvent::Progress(progress) => {
                    if let Some(ExportDialog {
                        stage:
                            Stage::Running {
                                progress: shown, ..
                            },
                        ..
                    }) = &mut self.export
                    {
                        *shown = progress;
                    }
                }
                ExportEvent::Finished(result) => finished = Some(result),
            }
        }
        let Some(result) = finished else { return };
        self.export_job = None;
        let stage = match result {
            Ok(path) => Stage::Done(path),
            Err(ExportError::Cancelled) => return,
            Err(ExportError::Failed(message)) => Stage::Failed(message),
        };
        if let Some(dialog) = &mut self.export {
            dialog.stage = stage;
        }
    }

    // --- Input ---

    fn handle_keys(&mut self) {
        // Typed (or pasted) text, for the export's file name.
        if let Some(dialog) = &mut self.export
            && self.browser.is_none()
            && dialog.takes_text()
        {
            let typed: Vec<String> = self.ctx.input(|input| {
                input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::Text(text) | egui::Event::Paste(text) => Some(text.clone()),
                        _ => None,
                    })
                    .collect()
            });
            for text in typed {
                dialog.type_text(&text);
            }
        }
        let presses: Vec<(Key, Modifiers, bool)> = self.ctx.input(|input| {
            input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers, *repeat)),
                    _ => None,
                })
                .collect()
        });
        for (key, modifiers, repeat) in presses {
            // The folder browser takes every key while it is shown.
            if let Some(browser) = &self.browser {
                if let Some(command) = browser.command_for_key(key)
                    && (!repeat || command.repeats())
                {
                    self.run_browser(command);
                }
                continue;
            }
            if let Screen::Folders(folders) = &self.screen
                && let Some(command) = folders.chooser.command_for_key(key)
            {
                let scrolls = matches!(
                    command,
                    FoldersCommand::ScrollUp | FoldersCommand::ScrollDown
                );
                if !repeat || scrolls {
                    self.run(Command::Folders(command));
                }
                continue;
            }
            // The export window takes the keys while it is open.
            if let Some(dialog) = &self.export {
                if let Some(command) = dialog.command_for_key(key)
                    && (!repeat || command.repeats())
                {
                    self.run_export(command);
                }
                continue;
            }
            // The welcome and error screens have one button: enter presses it.
            if matches!(self.screen, Screen::Welcome | Screen::Failed { .. })
                && matches!(key, Key::Enter | Key::Space)
                && !(modifiers.command || modifiers.ctrl || modifiers.alt)
            {
                if !repeat {
                    self.run(Command::Open);
                }
                continue;
            }
            if let Some(command) = commands::for_key(key, modifiers)
                && (!repeat || command.repeats())
            {
                self.run(command);
            }
        }
    }

    fn handle_pointer(&mut self) {
        let pointer = self.ctx.input(|input| PointerInput {
            position: input.pointer.latest_pos(),
            pressed: input.pointer.primary_pressed(),
            press_origin: input.pointer.press_origin(),
            down: input.pointer.primary_down(),
            clicked: input.pointer.primary_clicked(),
            double_clicked: input.pointer.button_double_clicked(PointerButton::Primary),
            focused: input.focused,
        });
        if pointer.position != self.pointer {
            self.pointer = pointer.position;
            self.pointer_moved_at = Instant::now();
        }
        self.handle_wheel();
        if self.fullscreen {
            if pointer.double_clicked {
                self.set_fullscreen(false);
            }
            return;
        }
        let cell = self.pointer_cell();
        self.handle_bar(&pointer, cell);
        let Some((col, row)) = cell else { return };
        if pointer.clicked
            && let Some(command) = self
                .hotspots
                .button_at(col, row)
                .map(|button| button.command)
        {
            self.run(command);
        } else if pointer.double_clicked
            && self
                .hotspots
                .video
                .is_some_and(|video| contains(video, col, row))
        {
            self.set_fullscreen(true);
        }
    }

    /// The mouse wheel scrolls the lists of folders, one line per cell height.
    fn handle_wheel(&mut self) {
        if let (Some(browser), Some(geometry)) = (&mut self.browser, self.geometry) {
            self.wheel += self.ctx.input(|input| input.smooth_scroll_delta.y);
            let row = geometry.cell.y.max(1.0);
            while self.wheel.abs() >= row {
                let down = self.wheel < 0.0;
                self.wheel += if down { row } else { -row };
                browser.apply(BrowserCommand::Move(if down { 1 } else { -1 }));
            }
            return;
        }
        if let (Some(dialog), Some(geometry)) = (&mut self.export, self.geometry)
            && dialog.picking.is_some()
        {
            self.wheel += self.ctx.input(|input| input.smooth_scroll_delta.y);
            let row = geometry.cell.y.max(1.0);
            while self.wheel.abs() >= row {
                let down = self.wheel < 0.0;
                self.wheel += if down { row } else { -row };
                dialog.move_folder_cursor(down);
            }
            return;
        }
        let Screen::Folders(folders) = &mut self.screen else {
            self.wheel = 0.0;
            return;
        };
        let Some(geometry) = self.geometry else {
            return;
        };
        self.wheel += self.ctx.input(|input| input.smooth_scroll_delta.y);
        let row = geometry.cell.y.max(1.0);
        while self.wheel.abs() >= row {
            let command = if self.wheel > 0.0 {
                self.wheel -= row;
                FoldersCommand::ScrollUp
            } else {
                self.wheel += row;
                FoldersCommand::ScrollDown
            };
            folders.chooser.apply(command);
        }
    }

    /// Presses, drags and releases on the trim bar.
    fn handle_bar(&mut self, pointer: &PointerInput, cell: Option<(f32, f32)>) {
        let (Screen::Editing(editor), Some(player)) = (&mut self.screen, &mut self.player) else {
            return;
        };
        let dragging = editor.drag_target().is_some();
        let Some((rect, bar)) = &self.hotspots.bar else {
            if dragging {
                editor.apply(Action::BarRelease, player); // the bar is gone
            }
            return;
        };
        let x = cell.map(|(col, _)| col - rect.col as f32);
        if dragging {
            if !pointer.down || !pointer.focused {
                editor.apply(Action::BarRelease, player);
                self.drag_x = None;
            } else if let Some(x) = x
                && self.drag_x != Some(x)
            {
                self.drag_x = Some(x);
                editor.apply(Action::BarDrag { at: bar.time_at(x) }, player);
            }
        } else if pointer.pressed
            // No press origin when the button was also released in this frame
            // (a quick click on a slow frame): the pointer has not moved then.
            && let Some((col, row)) = pointer
                .press_origin
                .or(pointer.position)
                .zip(self.geometry)
                .map(|(origin, grid)| grid.locate(origin))
            && on_bar(*rect, col, row)
        {
            // Grab what was under the pointer when the button went down, then
            // follow it if it already moved.
            let pressed_x = col - rect.col as f32;
            editor.apply(
                Action::BarPress {
                    target: bar.target_at(pressed_x),
                    at: bar.time_at(pressed_x),
                },
                player,
            );
            self.drag_x = Some(pressed_x);
            if let Some(x) = x
                && x != pressed_x
            {
                self.drag_x = Some(x);
                editor.apply(Action::BarDrag { at: bar.time_at(x) }, player);
            }
        }
    }

    /// The pointer's position in cells of the last painted grid.
    fn pointer_cell(&self) -> Option<(f32, f32)> {
        Some(self.geometry?.locate(self.pointer?))
    }

    /// The trim handle under the pointer.
    fn hovered_handle(&self) -> Option<BarTarget> {
        let (col, row) = self.pointer_cell()?;
        let (rect, bar) = self.hotspots.bar.as_ref()?;
        let target = bar.target_at(col - rect.col as f32);
        (on_bar(*rect, col, row) && target != BarTarget::Playhead).then_some(target)
    }

    fn update_cursor(&self) {
        let dragging = match &self.screen {
            Screen::Editing(editor) => editor.drag_target(),
            _ => None,
        };
        let cell = self.pointer_cell();
        let over = |hit: &dyn Fn(f32, f32) -> bool| cell.is_some_and(|(col, row)| hit(col, row));
        let icon = if self.fullscreen {
            if self.pointer_moved_at.elapsed() >= POINTER_HIDE_DELAY {
                CursorIcon::None
            } else {
                CursorIcon::Default
            }
        } else if dragging == Some(BarTarget::Playhead) {
            CursorIcon::Grabbing
        } else if dragging.is_some() || self.hovered_handle().is_some() {
            CursorIcon::ResizeHorizontal
        } else if over(&|col, row| {
            self.hotspots.button_at(col, row).is_some()
                || self
                    .hotspots
                    .bar
                    .as_ref()
                    .is_some_and(|(rect, _)| on_bar(*rect, col, row))
        }) {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Default
        };
        self.ctx.set_cursor_icon(icon);
    }

    // --- Painting ---

    fn paint(&mut self, ui: &egui::Ui) {
        let area = ui.max_rect();
        let painter = ui.painter();
        let font = FontId::monospace(self.settings.config.ui.font_size());
        let cell = ui
            .ctx()
            .fonts_mut(|fonts| vec2(fonts.glyph_width(&font, 'M'), fonts.row_height(&font)));
        let geometry = GridGeometry::fit(area, cell);
        if self.fullscreen {
            painter.rect_filled(area, 0.0, self.palette.letterbox);
            if let Some(texture) = self.current_picture() {
                painter.image(
                    texture.id(),
                    fit_rect(texture.resolution_vec2(), area),
                    WHOLE_PICTURE,
                    Color32::WHITE,
                );
            } else if self.waiting_for_picture() {
                let mut grid = Grid::new(geometry.cols, geometry.rows);
                let whole = CellRect::new(0, 0, geometry.cols, geometry.rows);
                noise::fill(&mut grid, whole, self.noise_seed());
                paint_grid(painter, &grid, &geometry, &self.palette, &font);
            }
            self.hotspots = Hotspots::default();
            self.geometry = None;
            return;
        }
        let mut grid = Grid::new(geometry.cols, geometry.rows);
        let hotspots = self.draw(&mut grid);
        let pointer = self.pointer.map(|position| geometry.locate(position));
        if let Some((col, row)) = pointer
            && let Some(button) = hotspots.button_at(col, row)
            && !button.disabled
        {
            grid.restyle(button.rect, Style::HIGHLIGHT);
        }
        painter.rect_filled(area, 0.0, self.palette.background);
        if let Some(video) = hotspots.video {
            let rect = geometry.rect(video);
            painter.rect_filled(rect, 0.0, self.palette.letterbox);
            if !self.help
                && let Some(texture) = self.current_picture()
            {
                painter.image(
                    texture.id(),
                    fit_rect(texture.resolution_vec2(), rect),
                    WHOLE_PICTURE,
                    Color32::WHITE,
                );
            }
        }
        paint_grid(painter, &grid, &geometry, &self.palette, &font);
        self.hotspots = hotspots;
        self.geometry = Some(geometry);
    }

    fn draw(&self, grid: &mut Grid) -> Hotspots {
        let notice = self.notice.as_ref().map(|(notice, _)| notice);
        let settings_path = self.settings.path.as_deref();
        let Some(layout) = Layout::new(grid.cols(), grid.rows()) else {
            screens::too_small(grid);
            return Hotspots::default();
        };
        if let Some(browser) = &self.browser {
            return Hotspots {
                buttons: browser.draw(grid),
                ..Hotspots::default()
            };
        }
        match &self.screen {
            Screen::Welcome => screens::welcome(grid, settings_path, notice),
            Screen::Loading(loading) => {
                screens::loading(grid, &loading.name, loading.done, loading.total)
            }
            Screen::Failed { title, message } => {
                screens::failed(grid, title, message, self.tools.is_some(), notice)
            }
            Screen::Folders(folders) => Hotspots {
                buttons: folders.chooser.draw(grid),
                ..Hotspots::default()
            },
            Screen::Editing(editor) => {
                let Some(player) = &self.player else {
                    return Hotspots::default();
                };
                let view = EditorView {
                    project: editor.project(),
                    index: editor.current_index(),
                    edit: editor.shown_edit(),
                    playhead: editor.playhead(player),
                    playing: player.is_playing(),
                    highlight: editor.drag_target().or_else(|| self.hovered_handle()),
                    sound: self.sound(),
                    notice,
                    help: self.help,
                    has_picture: self.current_picture().is_some(),
                    noise_seed: self.noise_seed(),
                    settings_path,
                    reading: self
                        .background
                        .as_ref()
                        .map(|background| (background.done, background.total)),
                    jump: self.jump,
                };
                let hotspots = screens::editor(grid, &layout, &view);
                match (&self.export, self.export_output()) {
                    (Some(dialog), Some(output)) => {
                        grid.fill(layout.video, ' ', Style::TEXT);
                        Hotspots {
                            buttons: dialog.draw(grid, &output, Instant::now()),
                            ..Hotspots::default()
                        }
                    }
                    _ => hotspots,
                }
            }
        }
    }

    fn schedule_repaint(&self) {
        let busy = self
            .player
            .as_ref()
            .is_some_and(|player| player.is_playing() || player.is_busy());
        if busy {
            self.ctx.request_repaint();
            return;
        }
        // Wake up to watch the files, clear the notice, or hide the pointer.
        let now = Instant::now();
        let mut wait = FileWatch::INTERVAL;
        if let Some((_, until)) = &self.notice {
            wait = wait.min(until.saturating_duration_since(now));
        }
        if self.waiting_for_picture() {
            wait = wait.min(NOISE_FRAME); // the noise moves
        }
        if self.export_job.is_some() {
            wait = wait.min(Duration::from_millis(500)); // the time left
        }
        if self.fullscreen
            && let Some(left) =
                (self.pointer_moved_at + POINTER_HIDE_DELAY).checked_duration_since(now)
        {
            wait = wait.min(left);
        }
        self.ctx.request_repaint_after(wait);
    }
}

impl eframe::App for App {
    /// Runs even while the window is hidden, so that playback goes on.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        self.poll_settings(now);
        self.poll_loading();
        self.poll_project_file(now);
        self.poll_export();
        self.tick_player();
        self.collect_notices(now);
        self.schedule_repaint();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.follow_window_fullscreen();
        let dropped = self.ctx.input(|input| {
            input
                .raw
                .dropped_files
                .first()
                .map(|file| file.path().to_path_buf())
        });
        if let Some(path) = dropped {
            self.open(path);
        }
        self.handle_keys();
        self.handle_pointer();
        self.collect_notices(Instant::now());
        self.paint(ui);
        self.update_cursor();
        self.schedule_repaint();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let color = if self.fullscreen {
            self.palette.letterbox
        } else {
            self.palette.background
        };
        color.to_normalized_gamma_f32()
    }
}

/// "38 clips :: 1:02:03 :: 25 fps": what the export would hold, or `None`
/// when no clip plays (in the folders chosen).
fn export_summary(project: &Project, options: &ExportOptions) -> Option<String> {
    ExportPlan::new(project, options, PathBuf::new()).map(|plan| {
        format!(
            "{} clips :: {} :: {} fps",
            plan.segments.len(),
            screens::format_hms(plan.total_length()),
            screens::fps_label(plan.frame_rate.as_f64())
        )
    })
}

/// What the pointer did during a frame.
struct PointerInput {
    position: Option<Pos2>,
    pressed: bool,
    /// Where the button went down (the pointer may have moved since, in the
    /// same frame).
    press_origin: Option<Pos2>,
    down: bool,
    clicked: bool,
    double_clicked: bool,
    focused: bool,
}

/// Whether a position (in cells) is on the trim bar, with a little slack
/// around it.
fn on_bar(rect: CellRect, col: f32, row: f32) -> bool {
    let cols = rect.col as f32 - 1.0..rect.right() as f32 + 1.0;
    let rows = rect.row as f32 - 0.25..rect.bottom() as f32 + 0.25;
    cols.contains(&col) && rows.contains(&row)
}

fn contains(rect: CellRect, col: f32, row: f32) -> bool {
    col >= 0.0 && row >= 0.0 && rect.contains(col as usize, row as usize)
}

/// A project, or the tree of a folder's subfolders, being read in the
/// background.
struct Loading {
    /// The folder's name, to show.
    name: String,
    /// What is being opened.
    target: PathBuf,
    pending: Pending,
    /// Whether to write the project file once read.
    save: bool,
    /// The project, once its videos are known: they are being read.
    project: Option<Project>,
    /// Whether the project is shown as soon as its first clip is read (the
    /// others go on being read in the background), or once all are.
    show_early: bool,
    /// Every video is read.
    finished: bool,
    done: usize,
    total: usize,
    /// The project open before, to go back to if the opening is cancelled.
    previous: Option<Previous>,
}

enum Pending {
    Folders(Receiver<io::Result<FolderTree>>),
    Project(LoadHandle),
}

enum Loaded {
    Folders(Result<FolderTree, String>),
    Project(Result<Project, String>),
}

/// A folder opened for the first time, waiting for how deep to look in its
/// subfolders.
struct Folders {
    chooser: FolderChooser,
    target: PathBuf,
    name: String,
    previous: Option<Previous>,
}

struct Previous {
    project: Project,
    resume: Option<Resume>,
    background: Option<Background>,
}

/// The videos of the open project still being read.
struct Background {
    handle: LoadHandle,
    done: usize,
    total: usize,
}

impl Loading {
    fn new(name: String, target: PathBuf, pending: Pending, previous: Option<Previous>) -> Self {
        Self {
            name,
            target,
            pending,
            save: false,
            project: None,
            show_early: true,
            finished: false,
            done: 0,
            total: 0,
            previous,
        }
    }

    /// What was read, once read: a project as soon as it can be shown.
    fn poll(&mut self) -> Option<Loaded> {
        let handle = match &self.pending {
            Pending::Folders(tree) => {
                return match tree.try_recv() {
                    Ok(result) => Some(Loaded::Folders(result.map_err(|error| error.to_string()))),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Loaded::Folders(Err(
                        "reading the folders stopped unexpectedly".into(),
                    ))),
                };
            }
            Pending::Project(handle) => handle,
        };
        loop {
            match handle.events.try_recv() {
                Ok(LoadEvent::Started { project, total }) => {
                    self.project = Some(project);
                    self.total = total;
                }
                Ok(LoadEvent::Probed { file, done }) => {
                    self.done = done;
                    if let Some(project) = &mut self.project {
                        file.apply(project);
                    }
                }
                Ok(LoadEvent::Finished) => {
                    self.finished = true;
                    break;
                }
                Ok(LoadEvent::Failed(error)) => {
                    return Some(Loaded::Project(Err(error.to_string())));
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => match &mut self.project {
                    Some(project) => {
                        project.stop_reading("not read: reading the videos stopped");
                        self.finished = true;
                        break;
                    }
                    None => {
                        return Some(Loaded::Project(Err(
                            "reading the project stopped unexpectedly".into(),
                        )));
                    }
                },
            }
        }
        let project = self.project.as_ref()?;
        if self.finished || (self.show_early && project.first_clip_is_read()) {
            self.project
                .take()
                .map(|project| Loaded::Project(Ok(project)))
        } else {
            None
        }
    }
}

/// The video picture: a texture, updated with each new frame.
#[derive(Default)]
struct Picture {
    texture: Option<TextureHandle>,
    /// The clip the picture belongs to.
    clip: Option<String>,
}

impl Picture {
    fn show(&mut self, ctx: &egui::Context, frame: VideoFrame, clip: Option<String>) {
        let image = ColorImage::from_rgba_premultiplied([frame.width, frame.height], &frame.rgba);
        match &mut self.texture {
            Some(texture) => texture.set(image, TextureOptions::LINEAR),
            None => self.texture = Some(ctx.load_texture("video", image, TextureOptions::LINEAR)),
        }
        self.clip = clip;
    }

    /// The picture, if it belongs to `clip`.
    fn of(&self, clip: Option<&str>) -> Option<&TextureHandle> {
        self.texture
            .as_ref()
            .filter(|_| clip.is_some() && self.clip.as_deref() == clip)
    }

    fn clear(&mut self) {
        self.clip = None;
    }
}

/// The settings file next to the application, watched for changes.
struct Settings {
    config: Config,
    path: Option<PathBuf>,
    watch: Option<FileWatch>,
}

impl Settings {
    /// Reads the settings (writing the default file if there is none).
    /// Returns the defaults, and why, when they cannot be read.
    fn load() -> (Self, Option<String>) {
        let Some(path) = paths::app_dir().map(|dir| dir.join(config::FILE_NAME)) else {
            return (
                Self {
                    config: Config::default(),
                    path: None,
                    watch: None,
                },
                None,
            );
        };
        let (config, error) = match Config::load_or_create(&path) {
            Ok(config) => (config, None),
            Err(error) => (Config::default(), Some(error.to_string())),
        };
        let watch = FileWatch::new(path.clone());
        (
            Self {
                config,
                path: Some(path),
                watch: Some(watch),
            },
            error,
        )
    }

    /// Reads the settings again when their file changed.
    fn poll(&mut self, now: Instant) -> Option<Result<(), String>> {
        let (path, watch) = (self.path.as_ref()?, self.watch.as_mut()?);
        if !watch.poll(now) {
            return None;
        }
        let result = Config::load_or_create(path);
        watch.mark_seen(); // the default file may just have been written
        Some(
            result
                .map(|config| self.config = config)
                .map_err(|error| error.to_string()),
        )
    }

    fn player(&self) -> PlayerSettings {
        let playback = &self.config.playback;
        PlayerSettings {
            hardware_decoding: playback.hardware_decoding,
            max_resolution: playback.max_resolution,
        }
    }

    fn filter(&self) -> VideoFilter {
        VideoFilter::new(&self.config.scan.video_extensions)
    }
}
