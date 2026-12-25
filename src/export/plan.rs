//! What an export does, as ffmpeg command lines.
//!
//! Each kept part is encoded on its own into a Matroska file of the final
//! picture format (same size, frame rate and codec for all), with
//! uncompressed sound. The parts are then joined into the final file without
//! encoding the picture again; only the sound is encoded once, as a whole,
//! so that no gap is heard between two parts.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::options::{ClipShape, ExportOptions, Format, Quality};
use crate::media::FrameRate;
use crate::playback::seconds;
use crate::project::Project;

/// Fastest frame rate exported.
const MAX_FRAME_RATE: u32 = 60;

/// Sound of the parts, and of the result.
const SAMPLE_RATE: u32 = 48_000;

/// A kept section of a clip.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub path: PathBuf,
    pub stream_index: usize,
    pub start: Duration,
    pub length: Duration,
    pub has_audio: bool,
    /// Frames flagged as interlaced are deinterlaced.
    pub deinterlace: bool,
}

/// Everything needed to export a project.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportPlan {
    pub segments: Vec<Segment>,
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    pub format: Format,
    pub quality: Quality,
    pub output: PathBuf,
}

/// The clips that play, as the defaults of the options see them.
pub fn clip_shapes(project: &Project) -> Vec<ClipShape> {
    project
        .clips()
        .iter()
        .filter(|clip| clip.is_playable())
        .filter_map(|clip| {
            let info = clip.info()?;
            let video = &info.video;
            let pixels_per_second =
                f64::from(video.width) * f64::from(video.height) * video.frame_rate.as_f64();
            Some(ClipShape {
                width: video.width,
                height: video.height,
                quality: video
                    .bit_rate
                    .map(|rate| Quality::matching(&video.codec, pixels_per_second, rate)),
                kept: clip.kept_duration()?,
            })
        })
        .collect()
}

impl ExportPlan {
    /// The plan for the clips of `project` that play (in the folders
    /// chosen), written to `output`. `None` when no clip plays.
    pub fn new(project: &Project, options: &ExportOptions, output: PathBuf) -> Option<Self> {
        let mut rates: Vec<(FrameRate, Duration)> = Vec::new();
        let segments: Vec<Segment> = project
            .clips()
            .iter()
            .filter(|clip| clip.is_playable() && options.includes(clip))
            .filter_map(|clip| Some((clip, clip.info()?)))
            // Each section of a clip is a segment.
            .flat_map(|(clip, info)| {
                let parts = clip.kept_parts();
                parts
                    .into_iter()
                    .map(move |(start, end)| (clip, info, start, end))
            })
            .map(|(clip, info, start, end)| {
                let rate = info.video.frame_rate.capped(MAX_FRAME_RATE);
                match rates.iter_mut().find(|(known, _)| *known == rate) {
                    Some((_, total)) => *total += end - start,
                    None => rates.push((rate, end - start)),
                }
                Segment {
                    path: clip.path.clone(),
                    stream_index: info.video.stream_index,
                    start,
                    length: end - start,
                    has_audio: info.has_audio,
                    deinterlace: !info.video.progressive,
                }
            })
            .collect();
        if segments.is_empty() {
            return None;
        }
        // The frame rate of most of the footage.
        let frame_rate = rates
            .into_iter()
            .max_by_key(|&(_, total)| total)
            .map_or(FrameRate::FALLBACK, |(rate, _)| rate);
        let (width, height) = options.frame_size();
        Some(Self {
            segments,
            width,
            height,
            frame_rate,
            format: options.format,
            quality: options.quality,
            output,
        })
    }

    pub fn total_length(&self) -> Duration {
        self.segments.iter().map(|segment| segment.length).sum()
    }

    /// ffmpeg arguments encoding segment `index` into `part` (a `.mkv` file),
    /// reporting progress on stdout.
    pub fn segment_args(&self, index: usize, part: &Path) -> Vec<OsString> {
        let segment = &self.segments[index];
        let length = seconds(segment.length);
        let mut args = Args::default();
        args.add(["-y", "-nostats", "-progress", "pipe:1"]);
        if !segment.start.is_zero() {
            args.add(["-ss"]).push(seconds(segment.start));
        }
        args.add(["-i"]).push(&segment.path);
        args.add(["-t"]).push(&length);
        let sound = if segment.has_audio {
            "0:a:0".to_string()
        } else {
            // A silent clip still needs sound, for the parts to be joined.
            args.add(["-f", "lavfi", "-t"]).push(&length);
            args.add(["-i"])
                .push(format!("anullsrc=r={SAMPLE_RATE}:cl=stereo"));
            "1:a".to_string()
        };
        let graph = format!(
            "[0:{}]{}[v];[{sound}]aresample={SAMPLE_RATE}:async=1:first_pts=0,apad[a]",
            segment.stream_index,
            self.picture_filters(segment.deinterlace)
        );
        args.add(["-filter_complex"]).push(graph);
        args.add(["-map", "[v]", "-map", "[a]", "-t"]).push(&length);
        args.add(self.video_codec_args());
        args.add(["-c:a", "pcm_s16le", "-ac", "2", "-f", "matroska"]);
        args.push(part);
        args.0
    }

    /// ffmpeg arguments joining the parts listed in `list` (see
    /// [`concat_list`]) into the output file.
    pub fn join_args(&self, list: &Path) -> Vec<OsString> {
        let mut args = Args::default();
        args.add(["-y", "-nostats", "-progress", "pipe:1"]);
        args.add(["-f", "concat", "-safe", "0", "-i"]).push(list);
        args.add(["-map", "0:v", "-map", "0:a", "-c:v", "copy"]);
        match self.format {
            Format::Mp4H264 | Format::Mp4Hevc => {
                args.add(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]);
            }
            Format::MovProRes => {
                args.add(["-c:a", "pcm_s16le"]);
            }
        }
        if self.format == Format::Mp4Hevc {
            args.add(["-tag:v", "hvc1"]); // or QuickTime does not play it
        }
        args.push(&self.output);
        args.0
    }

    /// Deinterlacing, square pixels, the whole picture fitted in the frame
    /// with black bars, and a constant frame rate.
    fn picture_filters(&self, deinterlace: bool) -> String {
        let (width, height) = (self.width, self.height);
        let mut filters = Vec::new();
        if deinterlace {
            filters.push("bwdif=mode=send_frame:parity=auto:deint=interlaced".to_string());
        }
        filters.push("scale=trunc(iw*sar/2)*2:ih,setsar=1".to_string());
        filters.push(format!(
            "scale={width}:{height}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos"
        ));
        filters.push(format!(
            "pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1"
        ));
        filters.push(format!("fps={}", self.frame_rate.to_ffmpeg()));
        let pixels = match self.format {
            Format::Mp4H264 | Format::Mp4Hevc => "yuv420p",
            Format::MovProRes => "yuv422p10le",
        };
        filters.push(format!("format={pixels}"));
        filters.join(",")
    }

    fn video_codec_args(&self) -> Vec<String> {
        let level = |high: u32, medium: u32, low: u32| match self.quality {
            Quality::High => high,
            Quality::Medium => medium,
            Quality::Low => low,
        };
        let args: Vec<String> = match self.format {
            Format::Mp4H264 => vec![
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "medium".into(),
                "-crf".into(),
                level(18, 23, 28).to_string(),
            ],
            Format::Mp4Hevc => vec![
                "-c:v".into(),
                "libx265".into(),
                "-preset".into(),
                "medium".into(),
                "-crf".into(),
                level(22, 26, 30).to_string(),
                "-x265-params".into(),
                "log-level=error".into(),
            ],
            // ProRes profiles: 3 = 422 HQ, 2 = 422, 1 = 422 LT.
            Format::MovProRes => vec![
                "-c:v".into(),
                "prores_ks".into(),
                "-profile:v".into(),
                level(3, 2, 1).to_string(),
                "-vendor".into(),
                "apl0".into(),
            ],
        };
        args
    }
}

/// The file to write in `folder`: `<name>.<extension>`, or `<name> (2).<extension>`
/// and so on when it exists.
pub fn output_path(
    folder: &Path,
    name: &str,
    extension: &str,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let name = file_stem(name);
    let mut path = folder.join(format!("{name}.{extension}"));
    let mut number = 2;
    while exists(&path) {
        path = folder.join(format!("{name} ({number}).{extension}"));
        number += 1;
    }
    path
}

/// `name` as a file name: without the characters that separate folders.
pub fn file_stem(name: &str) -> String {
    name.trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':') {
                '-'
            } else {
                c
            }
        })
        .collect()
}

/// The list of files read by ffmpeg's concat demuxer.
pub fn concat_list(parts: &[PathBuf]) -> String {
    parts
        .iter()
        .map(|part| {
            let path = part.to_string_lossy().replace('\'', r"'\''");
            format!("file '{path}'\n")
        })
        .collect()
}

/// Reads the position from a line of ffmpeg's `-progress` output.
pub fn progress_time(line: &str) -> Option<Duration> {
    let (key, value) = line.trim().split_once('=')?;
    // `out_time_ms` is in microseconds too (an old naming mistake of ffmpeg).
    if key != "out_time_us" && key != "out_time_ms" {
        return None;
    }
    value.parse::<u64>().ok().map(Duration::from_micros)
}

#[derive(Default)]
struct Args(Vec<OsString>);

impl Args {
    fn add<I: IntoIterator<Item = S>, S: Into<OsString>>(&mut self, args: I) -> &mut Self {
        self.0.extend(args.into_iter().map(Into::into));
        self
    }

    fn push(&mut self, arg: impl AsRef<std::ffi::OsStr>) -> &mut Self {
        self.0.push(arg.as_ref().to_os_string());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::options::{Ratio, Size};
    use crate::project::tests::{clip, edit, media_info, project, secs};
    use crate::project::{ClipEdit, Media};

    fn options() -> ExportOptions {
        ExportOptions {
            folder: PathBuf::from("/out"),
            folders: None,
            format: Format::Mp4H264,
            ratio: Ratio::Wide,
            size: Size::Hd,
            quality: Quality::High,
        }
    }

    #[test]
    fn exports_only_the_sub_folders_chosen() {
        use crate::export::options::export_folders;
        use std::collections::BTreeSet;
        let mut excluded = clip("day 2/c.mp4", 10.0, 4);
        excluded.edit.excluded = true;
        let project = project(vec![
            clip("own.mp4", 10.0, 1),
            clip("day 1/a.mp4", 10.0, 2),
            clip("day 1/raw/b.mp4", 10.0, 3),
            excluded,
        ]);
        let folders: Vec<(String, usize)> = export_folders(&project)
            .into_iter()
            .map(|folder| (folder.name, folder.clips))
            .collect();
        assert_eq!(
            folders,
            [
                (String::new(), 1),
                ("day 1".to_string(), 2),
                ("day 2".to_string(), 0)
            ]
        );
        let day_1 = ExportOptions {
            folders: Some(BTreeSet::from(["day 1".to_string()])),
            ..options()
        };
        let plan = ExportPlan::new(&project, &day_1, PathBuf::from("/out/x.mp4")).unwrap();
        let paths: Vec<&Path> = plan.segments.iter().map(|s| s.path.as_path()).collect();
        assert_eq!(
            paths,
            [
                Path::new("/project/day 1/a.mp4"),
                Path::new("/project/day 1/raw/b.mp4")
            ]
        );
        let day_2 = ExportOptions {
            folders: Some(BTreeSet::from(["day 2".to_string()])),
            ..options()
        };
        assert!(
            ExportPlan::new(&project, &day_2, PathBuf::new()).is_none(),
            "nothing plays there"
        );
        // All in one folder: nothing to choose.
        let single = project_of(&["day 1/a.mp4", "day 1/b.mp4"]);
        assert!(export_folders(&single).is_empty());
    }

    #[test]
    fn each_section_is_a_segment() {
        let mut sections = clip("a.mp4", 10.0, 1);
        sections.edit = edit(&[(1.0, Some(3.0)), (4.0, Some(6.0)), (7.5, None)]);
        let project = project(vec![sections]);
        let plan = ExportPlan::new(&project, &options(), PathBuf::from("/out/x.mp4")).unwrap();
        let parts: Vec<(Duration, Duration)> = plan
            .segments
            .iter()
            .map(|segment| (segment.start, segment.length))
            .collect();
        assert_eq!(
            parts,
            [
                (secs(1.0), secs(2.0)),
                (secs(4.0), secs(2.0)),
                (secs(7.5), secs(2.5))
            ]
        );
        assert_eq!(plan.total_length(), secs(6.5));
        assert_eq!(project.playable_duration(), secs(6.5));
    }

    fn project_of(keys: &[&str]) -> Project {
        project(keys.iter().map(|key| clip(key, 1.0, 1)).collect())
    }

    fn strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn sample() -> Project {
        let mut trimmed = clip("a.mp4", 10.0, 1);
        trimmed.edit = edit(&[(2.0, Some(5.0))]);
        let mut excluded = clip("b.mp4", 10.0, 2);
        excluded.edit.excluded = true;
        let mut silent = clip("c.mp4", 4.0, 3);
        let mut info = media_info(secs(4.0));
        info.has_audio = false;
        info.video.progressive = false;
        silent.media = Media::Ready(info);
        project(vec![trimmed, excluded, silent])
    }

    fn plan() -> ExportPlan {
        ExportPlan::new(&sample(), &options(), PathBuf::from("/out/holidays.mp4")).unwrap()
    }

    #[test]
    fn exports_the_kept_part_of_the_clips_that_play() {
        let plan = plan();
        let parts: Vec<(&str, Duration, Duration)> = plan
            .segments
            .iter()
            .map(|s| {
                (
                    s.path.file_name().unwrap().to_str().unwrap(),
                    s.start,
                    s.length,
                )
            })
            .collect();
        assert_eq!(
            parts,
            [
                ("a.mp4", secs(2.0), secs(3.0)),
                ("c.mp4", Duration::ZERO, secs(4.0))
            ]
        );
        assert_eq!(plan.total_length(), secs(7.0));
        assert_eq!((plan.width, plan.height), (1280, 720));
        assert_eq!(plan.frame_rate, FrameRate::new(25, 1).unwrap());

        let mut nothing = sample();
        for index in 0..nothing.len() {
            let edit = ClipEdit {
                excluded: true,
                ..nothing.clips()[index].edit.clone()
            };
            nothing.set_edit(index, edit);
        }
        assert!(ExportPlan::new(&nothing, &options(), PathBuf::new()).is_none());
    }

    #[test]
    fn parts_are_encoded_to_the_same_picture_and_sound() {
        let plan = plan();
        let first = strings(plan.segment_args(0, Path::new("/tmp/0.mkv"))).join(" ");
        assert!(
            first.contains("-ss 2.000000 -i /project/a.mp4 -t 3.000000"),
            "{first}"
        );
        assert!(first.contains(
            "[0:0]scale=trunc(iw*sar/2)*2:ih,setsar=1,\
             scale=1280:720:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos,\
             pad=1280:720:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,fps=25/1,format=yuv420p[v];\
             [0:a:0]aresample=48000:async=1:first_pts=0,apad[a]"
        ));
        assert!(
            first.contains("-map [v] -map [a] -t 3.000000 -c:v libx264 -preset medium -crf 18")
        );
        assert!(first.ends_with("-c:a pcm_s16le -ac 2 -f matroska /tmp/0.mkv"));
        assert!(!first.contains("anullsrc"));

        let silent = strings(plan.segment_args(1, Path::new("/tmp/1.mkv"))).join(" ");
        assert!(!silent.contains("-ss"), "from the beginning");
        assert!(silent.contains("-f lavfi -t 4.000000 -i anullsrc=r=48000:cl=stereo"));
        assert!(silent.contains("[0:0]bwdif="), "deinterlaced");
        assert!(silent.contains("[1:a]aresample"));
    }

    #[test]
    fn codecs_follow_the_format_and_the_quality() {
        let mut plan = plan();
        plan.format = Format::Mp4Hevc;
        plan.quality = Quality::Low;
        let args = strings(plan.segment_args(0, Path::new("p.mkv"))).join(" ");
        assert!(args.contains("-c:v libx265 -preset medium -crf 30"));
        let join = strings(plan.join_args(Path::new("list.txt"))).join(" ");
        assert_eq!(
            join,
            "-y -nostats -progress pipe:1 -f concat -safe 0 -i list.txt -map 0:v -map 0:a \
             -c:v copy -c:a aac -b:a 192k -movflags +faststart -tag:v hvc1 /out/holidays.mp4"
        );

        plan.format = Format::MovProRes;
        plan.quality = Quality::High;
        let args = strings(plan.segment_args(0, Path::new("p.mkv"))).join(" ");
        assert!(args.contains("format=yuv422p10le"));
        assert!(args.contains("-c:v prores_ks -profile:v 3"));
        let join = strings(plan.join_args(Path::new("list.txt"))).join(" ");
        assert!(join.ends_with("-c:v copy -c:a pcm_s16le /out/holidays.mp4"));
    }

    #[test]
    fn never_overwrites_a_file() {
        let taken = [
            PathBuf::from("/out/summer.mp4"),
            PathBuf::from("/out/summer (2).mp4"),
        ];
        let exists = |path: &Path| taken.iter().any(|known| known == path);
        assert_eq!(
            output_path(Path::new("/out"), "summer", "mp4", exists),
            PathBuf::from("/out/summer (3).mp4")
        );
        assert_eq!(
            output_path(Path::new("/out"), "a/b:c", "mov", |_| false),
            PathBuf::from("/out/a-b-c.mov"),
            "no folder separators in the name"
        );
    }

    #[test]
    fn lists_parts_for_the_concat_demuxer() {
        let parts = [PathBuf::from("/tmp/0.mkv"), PathBuf::from("/tmp/it's.mkv")];
        assert_eq!(
            concat_list(&parts),
            "file '/tmp/0.mkv'\nfile '/tmp/it'\\''s.mkv'\n"
        );
    }

    #[test]
    fn reads_ffmpeg_progress() {
        assert_eq!(progress_time("out_time_us=1500000"), Some(secs(1.5)));
        assert_eq!(progress_time("out_time_ms=2000000"), Some(secs(2.0)));
        assert_eq!(progress_time("out_time=00:00:01.5"), None);
        assert_eq!(progress_time("out_time_us=N/A"), None);
        assert_eq!(progress_time("progress=end"), None);
    }
}
