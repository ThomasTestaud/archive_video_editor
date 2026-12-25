//! How ffmpeg is asked to decode a clip: picture size, frame rate, and the
//! command lines themselves.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use crate::media::{FrameRate, VideoInfo};

/// Fastest frame rate sent to the screen: faster videos drop frames.
pub const MAX_FRAME_RATE: u32 = 60;

/// Smallest accepted `max_resolution`.
const MIN_RESOLUTION: u32 = 144;

/// Raw pictures produced by ffmpeg for display: RGBA, at a constant rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    /// Deinterlace the frames flagged as interlaced (tape captures, DV).
    pub deinterlace: bool,
}

impl VideoFormat {
    /// The format to show `video`, no bigger than `max_resolution` (see [`fit_resolution`]).
    pub fn for_video(video: &VideoInfo, max_resolution: u32) -> Self {
        let (width, height) = fit_resolution(video.width, video.height, max_resolution);
        Self {
            width,
            height,
            frame_rate: video.frame_rate.capped(MAX_FRAME_RATE),
            deinterlace: !video.progressive,
        }
    }

    /// Size of one frame in bytes.
    pub fn frame_bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    /// ffmpeg filters: deinterlace, constant frame rate (so that frame `n`
    /// shows time `n / rate`), display size with square pixels.
    pub fn filter_graph(&self) -> String {
        let mut filters = Vec::new();
        if self.deinterlace {
            filters.push("bwdif=mode=send_frame:parity=auto:deint=interlaced".to_string());
        }
        filters.push(format!("fps={}:start_time=0", self.frame_rate.to_ffmpeg()));
        filters.push(format!(
            "scale={}:{}:flags=bicubic",
            self.width, self.height
        ));
        filters.push("setsar=1".to_string());
        filters.join(",")
    }
}

/// Shrinks a picture size to fit a 16:9 frame `max_resolution` lines high
/// (in either orientation), keeping its proportions. Sizes are made even.
pub fn fit_resolution(width: u32, height: u32, max_resolution: u32) -> (u32, u32) {
    let max_short = f64::from(max_resolution.max(MIN_RESOLUTION));
    let max_long = (max_short * 16.0 / 9.0).round();
    let (long, short) = (f64::from(width.max(height)), f64::from(width.min(height)));
    let scale = (max_long / long).min(max_short / short).min(1.0);
    let even = |size: u32| ((f64::from(size) * scale / 2.0).round() as u32 * 2).max(2);
    (even(width), even(height))
}

/// A video decoding job for ffmpeg.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VideoJob<'a> {
    pub path: &'a Path,
    pub stream_index: usize,
    pub start: Duration,
    /// How much to decode; `None`: until the end of the file.
    pub length: Option<Duration>,
    pub format: VideoFormat,
    pub single_frame: bool,
    pub hardware_decoding: bool,
}

/// ffmpeg arguments writing raw RGBA frames to stdout.
pub(crate) fn video_args(job: &VideoJob<'_>) -> Vec<OsString> {
    let mut line = CommandLine::default();
    if job.hardware_decoding {
        line.args(["-hwaccel", "auto"]);
    }
    line.input(job.path, job.start, job.length);
    line.arg("-map").arg(format!("0:{}", job.stream_index));
    line.args(["-an", "-sn", "-dn", "-vf"])
        .arg(job.format.filter_graph());
    if job.single_frame {
        line.args(["-frames:v", "1"]);
    }
    line.args(["-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"]);
    line.0
}

/// ffmpeg arguments writing interleaved 32-bit float samples to stdout.
/// `aresample` fills gaps in the sound with silence, so that the sample count
/// keeps matching the time (the sound sets the pace of playback).
pub(crate) fn audio_args(
    path: &Path,
    start: Duration,
    length: Option<Duration>,
    sample_rate: u32,
    channels: u16,
) -> Vec<OsString> {
    let mut line = CommandLine::default();
    line.input(path, start, length);
    line.args(["-map", "0:a:0", "-vn", "-sn", "-dn", "-af"]);
    line.arg(format!("aresample={sample_rate}:async=1:first_pts=0"));
    line.arg("-ac")
        .arg(channels.to_string())
        .arg("-ar")
        .arg(sample_rate.to_string());
    line.args(["-f", "f32le", "pipe:1"]);
    line.0
}

#[derive(Default)]
struct CommandLine(Vec<OsString>);

impl CommandLine {
    fn arg(&mut self, arg: impl Into<OsString>) -> &mut Self {
        self.0.push(arg.into());
        self
    }

    fn args<const N: usize>(&mut self, args: [&str; N]) -> &mut Self {
        self.0.extend(args.map(OsString::from));
        self
    }

    /// `-ss` before `-i`: fast seeking, still exact to the frame since ffmpeg 2.1.
    fn input(&mut self, path: &Path, start: Duration, length: Option<Duration>) -> &mut Self {
        if !start.is_zero() {
            self.arg("-ss").arg(seconds(start));
        }
        self.arg("-i").arg(path);
        if let Some(length) = length {
            self.arg("-t").arg(seconds(length));
        }
        self
    }
}

/// `3.400000`: seconds with microsecond precision, without floating point.
pub(crate) fn seconds(time: Duration) -> String {
    format!("{}.{:06}", time.as_secs(), time.subsec_micros())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(width: u32, height: u32, progressive: bool) -> VideoInfo {
        VideoInfo {
            stream_index: 0,
            codec: "h264".into(),
            width,
            height,
            frame_rate: FrameRate::new(120, 1).unwrap(),
            progressive,
            bit_rate: None,
        }
    }

    fn strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn keeps_small_videos_and_shrinks_big_ones() {
        assert_eq!(fit_resolution(640, 480, 1080), (640, 480));
        assert_eq!(fit_resolution(853, 480, 1080), (854, 480), "made even");
        assert_eq!(fit_resolution(3840, 2160, 1080), (1920, 1080));
        assert_eq!(fit_resolution(2160, 3840, 1080), (1080, 1920), "portrait");
        assert_eq!(fit_resolution(4096, 1024, 1080), (1920, 480), "panorama");
        assert_eq!(fit_resolution(3840, 2160, 2160), (3840, 2160));
        assert_eq!(fit_resolution(1920, 1080, 1), (256, 144), "absurd setting");
    }

    #[test]
    fn format_caps_the_rate_and_deinterlaces_when_unsure() {
        let format = VideoFormat::for_video(&video(3840, 2160, false), 1080);
        assert_eq!((format.width, format.height), (1920, 1080));
        assert_eq!(format.frame_rate, FrameRate::new(60, 1).unwrap());
        assert_eq!(format.frame_bytes(), 1920 * 1080 * 4);
        assert_eq!(
            format.filter_graph(),
            "bwdif=mode=send_frame:parity=auto:deint=interlaced,fps=60/1:start_time=0,\
             scale=1920:1080:flags=bicubic,setsar=1"
        );
        let progressive = VideoFormat::for_video(&video(640, 480, true), 1080);
        assert!(!progressive.filter_graph().contains("bwdif"));
    }

    #[test]
    fn builds_the_video_command_line() {
        let format = VideoFormat::for_video(&video(640, 480, true), 1080);
        let job = VideoJob {
            path: Path::new("/videos/a clip.avi"),
            stream_index: 2,
            start: Duration::from_millis(3400),
            length: Some(Duration::from_secs(5)),
            format,
            single_frame: false,
            hardware_decoding: false,
        };
        assert_eq!(
            strings(video_args(&job)),
            [
                "-ss",
                "3.400000",
                "-i",
                "/videos/a clip.avi",
                "-t",
                "5.000000",
                "-map",
                "0:2",
                "-an",
                "-sn",
                "-dn",
                "-vf",
                "fps=60/1:start_time=0,scale=640:480:flags=bicubic,setsar=1",
                "-pix_fmt",
                "rgba",
                "-f",
                "rawvideo",
                "pipe:1",
            ]
        );
        let preview = VideoJob {
            start: Duration::ZERO,
            length: None,
            single_frame: true,
            hardware_decoding: true,
            ..job
        };
        let args = strings(video_args(&preview));
        assert_eq!(args[..4], ["-hwaccel", "auto", "-i", "/videos/a clip.avi"]);
        assert!(args.windows(2).any(|pair| pair == ["-frames:v", "1"]));
        assert!(!args.contains(&"-t".to_string()));
    }

    #[test]
    fn builds_the_audio_command_line() {
        let args = strings(audio_args(
            Path::new("/v.mp4"),
            Duration::from_micros(1_500_001),
            None,
            48_000,
            2,
        ));
        assert_eq!(
            args,
            [
                "-ss",
                "1.500001",
                "-i",
                "/v.mp4",
                "-map",
                "0:a:0",
                "-vn",
                "-sn",
                "-dn",
                "-af",
                "aresample=48000:async=1:first_pts=0",
                "-ac",
                "2",
                "-ar",
                "48000",
                "-f",
                "f32le",
                "pipe:1",
            ]
        );
    }
}
