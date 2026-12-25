//! End-to-end tests with the real ffmpeg: generated videos are opened as a
//! project, edited, and played. Skipped (with a message) when ffmpeg is not
//! installed.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use archive_video_editor::editor::{Action, Editor};
use archive_video_editor::loader::{ProbeCache, load_project};
use archive_video_editor::media::{MediaInfo, Tools, probe_file};
use archive_video_editor::playback::{PlaybackControl, Player, PlayerSettings, VideoFrame};
use archive_video_editor::project::{Project, Section};
use archive_video_editor::project_file;
use archive_video_editor::scan::VideoFilter;

fn tools() -> Option<Tools> {
    match Tools::locate() {
        Ok(tools) => Some(tools),
        Err(error) => {
            eprintln!("skipped: {error}");
            None
        }
    }
}

/// A test pattern with a tone, recorded at `date`.
fn make_video(tools: &Tools, path: &Path, seconds: u32, date: &str) {
    let status = Command::new(&tools.ffmpeg)
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size=320x240:rate=25:duration={seconds}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:duration={seconds}"))
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .args(["-metadata", &format!("creation_time={date}")])
        .arg(path)
        .status()
        .expect("cannot run ffmpeg");
    assert!(
        status.success(),
        "ffmpeg could not create {}",
        path.display()
    );
}

fn open(tools: &Tools, folder: &Path) -> Project {
    let probe = |path: &Path| -> Result<MediaInfo, String> {
        probe_file(tools, path).map_err(|e| e.to_string())
    };
    let ignore = |_: usize, _: usize| {};
    load_project(
        folder,
        &VideoFilter::default(),
        None,
        &ProbeCache::default(),
        &probe,
        &ignore,
    )
    .expect("cannot open")
}

#[test]
fn opens_edits_and_plays_a_folder() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("day2")).unwrap();
    // Names in the opposite order of the dates: the dates decide.
    make_video(
        &tools,
        &dir.path().join("a_new.mp4"),
        2,
        "2004-06-01T10:00:00Z",
    );
    make_video(
        &tools,
        &dir.path().join("day2/b_old.mp4"),
        3,
        "2003-06-01T10:00:00Z",
    );

    let project = open(&tools, dir.path());
    let keys: Vec<&str> = project
        .clips()
        .iter()
        .map(|clip| clip.key.as_str())
        .collect();
    assert_eq!(keys, ["day2/b_old.mp4", "a_new.mp4"], "oldest first");

    let settings = PlayerSettings {
        hardware_decoding: false,
        max_resolution: 1080,
    };
    let mut player = Player::new(tools.clone(), settings, 0.0, Arc::new(|| {})).unwrap();
    let mut editor = Editor::open(project, None, &mut player);

    // Exclude the first clip, keep the end of the second from 1 s.
    editor.apply(Action::ToggleExclude, &mut player);
    editor.apply(Action::NextClip, &mut player);
    editor.apply(Action::SeekTo(Duration::from_secs(1)), &mut player);
    editor.apply(Action::MarkStart, &mut player);

    let saved = fs::read_to_string(dir.path().join(format!(
        "{}.ave",
        dir.path().file_name().unwrap().to_string_lossy()
    )))
    .unwrap();
    let entries = project_file::parse(&saved).unwrap();
    assert_eq!(entries.len(), 1, "only the folder's own video");
    assert_eq!(entries[0].sections[0].start, Duration::from_secs(1));
    // The excluded video's line is in its own folder's project file.
    let day2 = fs::read_to_string(dir.path().join("day2/day2.ave")).unwrap();
    let entries = project_file::parse(&day2).unwrap();
    assert_eq!(entries[0].path, "b_old.mp4");
    assert!(entries[0].excluded);

    // Reopening reads the edits back.
    let project = open(&tools, dir.path());
    assert!(project.clips()[0].edit.excluded);
    assert_eq!(
        project.clips()[1].edit.sections[0].start,
        Duration::from_secs(1)
    );

    // Play the second clip to its end: pictures arrive, the end is reported.
    editor.apply(Action::TogglePlay, &mut player);
    let deadline = Instant::now() + Duration::from_secs(20);
    let (mut frames, mut finished) = (0, false);
    while Instant::now() < deadline && !finished {
        let tick = player.tick();
        assert_eq!(tick.error, None);
        if let Some(frame) = tick.frame {
            assert_eq!((frame.width, frame.height), (320, 240));
            assert!(
                frame.pts >= Duration::from_secs(1),
                "starts at the start point"
            );
            frames += 1;
        }
        finished = tick.finished;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(finished, "the clip did not finish");
    assert!(
        frames >= 20,
        "only {frames} pictures for 1 s of video at 25 fps"
    );

    // The part cut before the start point can still be played, to review it.
    editor.apply(Action::SeekTo(Duration::from_millis(200)), &mut player);
    player.set_playing(true);
    let first = first_frame(&mut player).expect("no picture from the cut part");
    assert!(first.pts < Duration::from_secs(1), "{:?}", first.pts);

    // A second read of the video keeps another part; reopening finds both.
    editor.apply(Action::Duplicate, &mut player);
    editor.apply(Action::ResetTrim, &mut player);
    editor.apply(Action::SeekTo(Duration::from_millis(500)), &mut player);
    editor.apply(Action::MarkEnd, &mut player);
    let project = open(&tools, dir.path());
    let reads: Vec<_> = project
        .clips()
        .iter()
        .map(|clip| (clip.key.as_str(), clip.kept_parts()))
        .collect();
    let (ms, secs) = (Duration::from_millis, Duration::from_secs);
    assert_eq!(
        reads[1..],
        [
            ("a_new.mp4", vec![(secs(1), secs(2))]),
            ("a_new.mp4", vec![(secs(0), ms(500))])
        ]
    );
}

fn first_frame(player: &mut Player) -> Option<VideoFrame> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(frame) = player.tick().frame {
            return Some(frame);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

/// A silent test pattern of another size and frame rate.
fn make_silent_video(tools: &Tools, path: &Path, size: &str, rate: u32, seconds: u32) {
    let status = Command::new(&tools.ffmpeg)
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!(
            "testsrc2=size={size}:rate={rate}:duration={seconds}"
        ))
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(path)
        .status()
        .expect("cannot run ffmpeg");
    assert!(status.success());
}

#[test]
fn exports_the_kept_parts_as_one_video() {
    use archive_video_editor::export::{self, ExportOptions, ExportPlan, Format, Size};
    use std::sync::atomic::AtomicBool;

    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    make_video(&tools, &dir.path().join("a.mp4"), 3, "2004-06-01T10:00:00Z");
    // Another ratio, another frame rate, no sound: letterboxed, with silence.
    make_silent_video(&tools, &dir.path().join("b.mp4"), "320x320", 30, 2);

    let project = open(&tools, dir.path());
    let options = ExportOptions {
        size: Size::Sd,
        ..ExportOptions::defaults(out.path().to_path_buf(), &export::clip_shapes(&project))
    };
    assert_eq!(options.format, Format::Mp4H264);
    let output = export::output_path(out.path(), &project.name(), "mp4", Path::exists);
    let plan = ExportPlan::new(&project, &options, output.clone()).unwrap();
    let fractions = std::sync::Mutex::new(Vec::new());
    let result = export::job::export(&tools, &plan, &AtomicBool::new(false), &|progress| {
        fractions.lock().unwrap().push(progress.fraction);
    });
    assert_eq!(result, Ok(output.clone()));

    let info = probe_file(&tools, &output).unwrap();
    assert!(info.has_audio);
    assert_eq!(
        (info.video.width, info.video.height),
        (640, 480),
        "4:3 like most of the footage"
    );
    let length = info.duration.as_secs_f64();
    assert!((length - 5.0).abs() < 0.2, "3 s + 2 s, got {length}");
    let fractions = fractions.into_inner().unwrap();
    assert!(fractions.windows(2).all(|pair| pair[0] <= pair[1] + 1e-9));
    assert!(*fractions.last().unwrap() > 0.9);
    let leftovers: Vec<_> = fs::read_dir(out.path()).unwrap().collect();
    assert_eq!(leftovers.len(), 1, "only the result, no parts left");

    // The other formats.
    for (format, codec) in [(Format::Mp4Hevc, "hevc"), (Format::MovProRes, "prores")] {
        let options = ExportOptions {
            format,
            ..options.clone()
        };
        let path = export::output_path(out.path(), "other", format.extension(), Path::exists);
        let plan = ExportPlan::new(&project, &options, path.clone()).unwrap();
        let result = export::job::export(&tools, &plan, &AtomicBool::new(false), &|_| {});
        assert_eq!(result, Ok(path.clone()), "{format:?}");
        let info = probe_file(&tools, &path).unwrap();
        assert_eq!(info.video.codec, codec);
        assert!((info.duration.as_secs_f64() - 5.0).abs() < 0.2);
        fs::remove_file(path).unwrap();
    }

    // A cancelled export leaves nothing.
    let other = export::output_path(out.path(), &project.name(), "mp4", Path::exists);
    let plan = ExportPlan::new(&project, &options, other.clone()).unwrap();
    let result = export::job::export(&tools, &plan, &AtomicBool::new(true), &|_| {});
    assert_eq!(result, Err(export::ExportError::Cancelled));
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1);
}

#[test]
fn exports_only_the_sections_kept() {
    use archive_video_editor::export::{self, ExportOptions, ExportPlan, Size};
    use archive_video_editor::project::ClipEdit;
    use std::sync::atomic::AtomicBool;

    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    make_video(&tools, &dir.path().join("a.mp4"), 4, "2004-06-01T10:00:00Z");
    let mut project = open(&tools, dir.path());
    let duration = project.clips()[0].duration().unwrap();
    // 0 to 1 s, then 2.5 s to the end: 2.5 s of the 4.
    let parts = [
        (Duration::ZERO, Duration::from_secs(1)),
        (Duration::from_millis(2500), duration),
    ];
    assert!(project.set_edit(0, ClipEdit::from_parts(&parts, false, duration)));

    let options = ExportOptions {
        size: Size::Sd,
        ..ExportOptions::defaults(out.path().to_path_buf(), &export::clip_shapes(&project))
    };
    let output = export::output_path(out.path(), "sections", "mp4", Path::exists);
    let plan = ExportPlan::new(&project, &options, output.clone()).unwrap();
    let result = export::job::export(&tools, &plan, &AtomicBool::new(false), &|_| {});
    assert_eq!(result, Ok(output.clone()));
    let length = probe_file(&tools, &output).unwrap().duration.as_secs_f64();
    assert!((length - 2.5).abs() < 0.2, "1 s + 1.5 s, got {length}");
}

#[test]
fn the_cut_between_two_sections_is_skipped_while_playing() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    make_video(&tools, &dir.path().join("a.mp4"), 3, "2004-06-01T10:00:00Z");
    let project = open(&tools, dir.path());
    let settings = PlayerSettings {
        hardware_decoding: false,
        max_resolution: 1080,
    };
    let mut player = Player::new(tools.clone(), settings, 0.0, Arc::new(|| {})).unwrap();
    let mut editor = Editor::open(project, None, &mut player);
    let (ms, secs) = (Duration::from_millis, Duration::from_secs);

    // o at 1 s, then i at 2 s: a section to 1 s, another from 2 s.
    editor.apply(Action::SeekTo(secs(1)), &mut player);
    editor.apply(Action::MarkEnd, &mut player);
    editor.apply(Action::SeekTo(secs(2)), &mut player);
    editor.apply(Action::MarkStart, &mut player);
    let project = open(&tools, dir.path());
    assert_eq!(
        project.clips()[0].edit.sections,
        [
            Section {
                start: Duration::ZERO,
                end: Some(secs(1))
            },
            Section {
                start: secs(2),
                end: None
            }
        ],
        "saved and read back"
    );

    editor.apply(Action::SeekTo(Duration::ZERO), &mut player);
    editor.apply(Action::TogglePlay, &mut player);
    let deadline = Instant::now() + Duration::from_secs(20);
    let (mut shown, mut finished, mut jumps) = (Vec::new(), false, Vec::new());
    while Instant::now() < deadline && !finished {
        let tick = player.tick();
        assert_eq!(tick.error, None);
        if let Some(frame) = tick.frame {
            shown.push(frame.pts);
        }
        if tick.next_section {
            jumps.push(shown.len());
        }
        finished = tick.finished;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(finished, "the clip did not finish");
    // The jump is said (the app shows noise then), between the pictures of
    // the two sections.
    assert_eq!(
        jumps.len(),
        1,
        "one jump, from the first section to the second"
    );
    let (before, after) = shown.split_at(jumps[0]);
    assert!(before.iter().all(|&pts| pts < secs(1)), "{before:?}");
    assert!(after.iter().all(|&pts| pts >= secs(2)), "{after:?}");
    let inside: Vec<_> = shown
        .iter()
        .filter(|&&pts| pts >= ms(1050) && pts < secs(2))
        .collect();
    assert!(inside.is_empty(), "pictures of the cut part: {inside:?}");
    assert!(shown.iter().any(|&pts| pts < secs(1)), "before it");
    assert!(shown.iter().any(|&pts| pts >= ms(2500)), "after it");
}
