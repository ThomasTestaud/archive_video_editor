//! What a video file contains, as reported by `ffprobe`.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Local, TimeZone, Utc};
use serde::Deserialize;

use super::date::parse_metadata_date;
use super::tools::Tools;
use crate::timecode;

/// Metadata keys holding the recording date, most precise first.
const DATE_KEYS: &[&str] = &["com.apple.quicktime.creationdate", "creation_time", "date"];

/// What the editor needs to know about a video file.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaInfo {
    pub duration: Duration,
    pub video: VideoInfo,
    pub has_audio: bool,
    /// Recording date found in the file's metadata.
    pub recorded: Option<DateTime<Utc>>,
}

/// The video stream to show.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoInfo {
    /// ffmpeg's index of the stream in the file.
    pub stream_index: usize,
    pub codec: String,
    /// Size as displayed: pixel aspect ratio and rotation applied.
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    /// True when the file says it is progressive; otherwise frames flagged as
    /// interlaced (DV, broadcast captures) get deinterlaced.
    pub progressive: bool,
    /// Bits per second of the picture, when known.
    pub bit_rate: Option<u64>,
}

/// A frame rate as an exact fraction (`30000/1001` for NTSC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRate {
    num: u32,
    den: u32,
}

impl FrameRate {
    /// Used when a file does not give a usable rate.
    pub const FALLBACK: FrameRate = FrameRate { num: 30, den: 1 };

    pub fn new(num: u32, den: u32) -> Option<Self> {
        (num > 0 && den > 0).then_some(Self { num, den })
    }

    /// Reads `30000/1001` or `25`.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().split_once('/') {
            Some((num, den)) => Self::new(num.parse().ok()?, den.parse().ok()?),
            None => Self::new(text.trim().parse().ok()?, 1),
        }
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }

    /// Time between two frames.
    pub fn frame_duration(self) -> Duration {
        self.frame_time(1)
    }

    /// Time of frame number `index`, counted from 0.
    pub fn frame_time(self, index: u64) -> Duration {
        let nanos = u128::from(index) * u128::from(self.den) * 1_000_000_000 / u128::from(self.num);
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }

    /// This rate, or `max_fps` if it is faster.
    pub fn capped(self, max_fps: u32) -> Self {
        if self.as_f64() > f64::from(max_fps) {
            Self {
                num: max_fps,
                den: 1,
            }
        } else {
            self
        }
    }

    /// The rate as written on an ffmpeg command line.
    pub fn to_ffmpeg(self) -> String {
        format!("{}/{}", self.num, self.den)
    }
}

/// Why a file could not be probed.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("cannot run ffprobe: {0}")]
    Run(#[from] std::io::Error),
    #[error("{0}")]
    Failed(String),
    #[error("unexpected ffprobe output: {0}")]
    BadOutput(String),
    #[error("no video stream")]
    NoVideo,
    #[error("unknown duration")]
    NoDuration,
}

/// Runs `ffprobe` on a file.
pub fn probe_file(tools: &Tools, path: &Path) -> Result<MediaInfo, ProbeError> {
    let output = tools
        .ffprobe()
        .args(["-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        let message = message
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("ffprobe failed");
        return Err(ProbeError::Failed(message.trim().to_string()));
    }
    parse_probe_output(&String::from_utf8_lossy(&output.stdout), &Local)
}

/// Interprets ffprobe's JSON output (`-show_format -show_streams`). Dates
/// without a time zone are taken in `local` time.
pub fn parse_probe_output<Tz: TimeZone>(json: &str, local: &Tz) -> Result<MediaInfo, ProbeError> {
    let output: ProbeOutput =
        serde_json::from_str(json).map_err(|error| ProbeError::BadOutput(error.to_string()))?;
    let stream = output
        .streams
        .iter()
        .find(|stream| {
            stream.codec_type.as_deref() == Some("video") && !stream.is_attached_picture()
        })
        .ok_or(ProbeError::NoVideo)?;
    let duration = output
        .format
        .as_ref()
        .and_then(|format| parse_seconds(format.duration.as_deref()))
        .or_else(|| parse_seconds(stream.duration.as_deref()))
        .filter(|duration| !duration.is_zero())
        .ok_or(ProbeError::NoDuration)?;
    let mut video = video_info(stream)?;
    video.bit_rate = video_bit_rate(&output, stream);
    Ok(MediaInfo {
        duration,
        video,
        has_audio: output
            .streams
            .iter()
            .any(|stream| stream.codec_type.as_deref() == Some("audio")),
        recorded: recording_date(&output, stream, local),
    })
}

fn video_info(stream: &ProbeStream) -> Result<VideoInfo, ProbeError> {
    let (width, height) = match (stream.width, stream.height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => (width, height),
        _ => {
            return Err(ProbeError::BadOutput(
                "video stream without a size".to_string(),
            ));
        }
    };
    // Anamorphic video (DV, DVD) has non-square pixels: widen to the displayed size.
    let width = match stream.sample_aspect_ratio.as_deref().and_then(parse_ratio) {
        Some((num, den)) if num != den => {
            let scaled = (u64::from(width) * u64::from(num) + u64::from(den) / 2) / u64::from(den);
            u32::try_from(scaled).unwrap_or(width)
        }
        _ => width,
    };
    // Phones record portrait videos as landscape frames plus a rotation.
    let (width, height) = if matches!(stream.rotation(), 90 | 270) {
        (height, width)
    } else {
        (width, height)
    };
    let frame_rate = [&stream.avg_frame_rate, &stream.r_frame_rate]
        .into_iter()
        .filter_map(|rate| rate.as_deref().and_then(FrameRate::parse))
        .find(|rate| (1.0..=240.0).contains(&rate.as_f64()))
        .unwrap_or(FrameRate::FALLBACK);
    Ok(VideoInfo {
        stream_index: stream.index,
        codec: stream.codec_name.clone().unwrap_or_default(),
        width,
        height,
        frame_rate,
        progressive: stream.field_order.as_deref() == Some("progressive"),
        bit_rate: None,
    })
}

/// The picture's bit rate: the stream's, or else the file's without the sound.
fn video_bit_rate(output: &ProbeOutput, video: &ProbeStream) -> Option<u64> {
    let parse = |text: &Option<String>| text.as_deref()?.trim().parse::<u64>().ok();
    if let Some(rate) = parse(&video.bit_rate).filter(|rate| *rate > 0) {
        return Some(rate);
    }
    let total = parse(&output.format.as_ref()?.bit_rate)?;
    let sound: u64 = output
        .streams
        .iter()
        .filter(|stream| stream.codec_type.as_deref() == Some("audio"))
        .filter_map(|stream| parse(&stream.bit_rate))
        .sum();
    Some(total.saturating_sub(sound)).filter(|rate| *rate > 0)
}

fn recording_date<Tz: TimeZone>(
    output: &ProbeOutput,
    stream: &ProbeStream,
    local: &Tz,
) -> Option<DateTime<Utc>> {
    let tag_sets: Vec<&HashMap<String, String>> = output
        .format
        .as_ref()
        .map(|format| &format.tags)
        .into_iter()
        .chain([&stream.tags])
        .collect();
    DATE_KEYS.iter().find_map(|key| {
        tag_sets.iter().find_map(|tags| {
            let value = tags
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(key))?
                .1;
            parse_metadata_date(value, local)
        })
    })
}

/// `"64.932684"`; ffprobe writes `"N/A"` for unknown values.
fn parse_seconds(text: Option<&str>) -> Option<Duration> {
    timecode::parse(text?).ok()
}

/// `"32:27"`, ignoring the `0:1` that means "unknown".
fn parse_ratio(text: &str) -> Option<(u32, u32)> {
    let (num, den) = text.split_once(':')?;
    let (num, den) = (num.parse().ok()?, den.parse().ok()?);
    (num > 0 && den > 0).then_some((num, den))
}

#[derive(Debug, Deserialize)]
struct ProbeOutput {
    #[serde(default)]
    streams: Vec<ProbeStream>,
    format: Option<ProbeFormat>,
}

#[derive(Debug, Deserialize)]
struct ProbeFormat {
    duration: Option<String>,
    bit_rate: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct ProbeStream {
    #[serde(default)]
    index: usize,
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    sample_aspect_ratio: Option<String>,
    field_order: Option<String>,
    duration: Option<String>,
    bit_rate: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    side_data_list: Vec<SideData>,
    #[serde(default)]
    disposition: HashMap<String, i64>,
}

#[derive(Debug, Deserialize)]
struct SideData {
    rotation: Option<f64>,
}

impl ProbeStream {
    /// Cover art embedded in a file shows up as a one-frame video stream.
    fn is_attached_picture(&self) -> bool {
        self.disposition
            .get("attached_pic")
            .is_some_and(|flag| *flag != 0)
    }

    /// Display rotation in degrees, normalized to 0..360.
    fn rotation(&self) -> i64 {
        let from_side_data = self.side_data_list.iter().find_map(|data| data.rotation);
        let from_tag = self
            .tags
            .get("rotate")
            .and_then(|value| value.parse::<f64>().ok());
        let degrees = from_side_data.or(from_tag).unwrap_or(0.0);
        (degrees.round() as i64).rem_euclid(360)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    /// Trimmed output of ffprobe for a Canon camera AVI file.
    const CANON_AVI: &str = r#"{
      "streams": [
        { "index": 0, "codec_name": "mjpeg", "codec_type": "video", "width": 640, "height": 480,
          "r_frame_rate": "1000000/33333", "avg_frame_rate": "1000000/33333", "duration": "7.533258",
          "bit_rate": "14835674", "disposition": { "default": 0, "attached_pic": 0 } },
        { "index": 1, "codec_name": "pcm_s16le", "codec_type": "audio", "sample_rate": "44100", "channels": 1,
          "r_frame_rate": "0/0", "avg_frame_rate": "0/0", "disposition": { "default": 0, "attached_pic": 0 } }
      ],
      "format": { "format_name": "avi", "duration": "7.533258",
                  "tags": { "creation_time": "2025-09-05 18:53:09", "software": "CanonMVI06" } }
    }"#;

    /// A phone video: landscape frames displayed rotated, without audio.
    const ROTATED_MP4: &str = r#"{
      "streams": [
        { "index": 0, "codec_name": "h264", "codec_type": "video", "width": 1280, "height": 720,
          "sample_aspect_ratio": "1:1", "field_order": "progressive", "avg_frame_rate": "30/1", "r_frame_rate": "30/1",
          "tags": { "creation_time": "2019-07-14T18:32:10.000000Z" },
          "side_data_list": [ { "side_data_type": "Display Matrix", "displaymatrix": "...", "rotation": -90 } ] }
      ],
      "format": { "duration": "3.000000", "tags": { "creation_time": "2019-07-14T18:32:10.000000Z",
                  "com.apple.quicktime.creationdate": "2019-07-14T20:32:09+0200" } }
    }"#;

    /// Anamorphic 16:9 DV: 720x480 pixels with a 32:27 pixel aspect ratio.
    const DV_WIDE: &str = r#"{
      "streams": [
        { "index": 0, "codec_name": "dvvideo", "codec_type": "video", "width": 720, "height": 480,
          "sample_aspect_ratio": "32:27", "avg_frame_rate": "30000/1001", "r_frame_rate": "30000/1001" },
        { "index": 1, "codec_type": "audio" }
      ],
      "format": { "duration": "3.003000" }
    }"#;

    fn parse(json: &str) -> Result<MediaInfo, ProbeError> {
        parse_probe_output(json, &FixedOffset::east_opt(2 * 3600).unwrap())
    }

    #[test]
    fn reads_a_camera_avi() {
        let info = parse(CANON_AVI).unwrap();
        assert_eq!(info.duration, Duration::from_nanos(7_533_258_000));
        assert!(info.has_audio);
        assert_eq!(info.video.codec, "mjpeg");
        assert_eq!((info.video.width, info.video.height), (640, 480));
        assert_eq!(
            info.video.frame_rate,
            FrameRate::new(1_000_000, 33_333).unwrap()
        );
        assert!(
            !info.video.progressive,
            "unknown field order: deinterlace frames flagged as interlaced"
        );
        assert_eq!(info.video.bit_rate, Some(14_835_674));
        // The camera's local time, read in the computer's time zone (UTC+2 here).
        assert_eq!(
            info.recorded.unwrap().to_rfc3339(),
            "2025-09-05T16:53:09+00:00"
        );
    }

    #[test]
    fn the_picture_bit_rate_is_the_file_s_without_the_sound() {
        let json = r#"{
          "streams": [
            { "index": 0, "codec_name": "h264", "codec_type": "video", "width": 1920, "height": 1080,
              "avg_frame_rate": "25/1", "bit_rate": "N/A" },
            { "index": 1, "codec_type": "audio", "bit_rate": "192000" }
          ],
          "format": { "duration": "10.0", "bit_rate": "8192000" }
        }"#;
        assert_eq!(parse(json).unwrap().video.bit_rate, Some(8_000_000));
        let unknown = json.replace(r#", "bit_rate": "8192000""#, "");
        assert_eq!(parse(&unknown).unwrap().video.bit_rate, None);
    }

    #[test]
    fn applies_rotation_and_prefers_the_apple_date() {
        let info = parse(ROTATED_MP4).unwrap();
        assert_eq!((info.video.width, info.video.height), (720, 1280));
        assert!(info.video.progressive);
        assert!(!info.has_audio);
        assert_eq!(
            info.recorded.unwrap().to_rfc3339(),
            "2019-07-14T18:32:09+00:00"
        );
    }

    #[test]
    fn widens_anamorphic_video() {
        let info = parse(DV_WIDE).unwrap();
        assert_eq!((info.video.width, info.video.height), (853, 480));
        assert_eq!(info.video.frame_rate.to_ffmpeg(), "30000/1001");
        assert_eq!(info.recorded, None);
    }

    #[test]
    fn skips_cover_art_streams() {
        let json = r#"{ "streams": [
            { "index": 0, "codec_type": "video", "codec_name": "mjpeg", "width": 600, "height": 600,
              "disposition": { "attached_pic": 1 } },
            { "index": 1, "codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080 } ],
          "format": { "duration": "10.0" } }"#;
        let info = parse(json).unwrap();
        assert_eq!(info.video.stream_index, 1);
        assert_eq!(info.video.frame_rate, FrameRate::FALLBACK);
    }

    #[test]
    fn falls_back_to_the_stream_duration_and_tags() {
        let json = r#"{ "streams": [ { "index": 0, "codec_type": "video", "width": 2, "height": 2, "duration": "4.5",
            "tags": { "CREATION_TIME": "2010-01-01T00:00:00Z" } } ], "format": { "duration": "N/A" } }"#;
        let info = parse(json).unwrap();
        assert_eq!(info.duration, Duration::from_millis(4500));
        assert_eq!(
            info.recorded.unwrap().to_rfc3339(),
            "2010-01-01T00:00:00+00:00"
        );
    }

    #[test]
    fn rejects_files_without_video_or_duration() {
        let audio_only = r#"{ "streams": [ { "index": 0, "codec_type": "audio" } ], "format": { "duration": "2.0" } }"#;
        assert!(matches!(parse(audio_only), Err(ProbeError::NoVideo)));
        let no_duration =
            r#"{ "streams": [ { "index": 0, "codec_type": "video", "width": 2, "height": 2 } ] }"#;
        assert!(matches!(parse(no_duration), Err(ProbeError::NoDuration)));
        let no_size = r#"{ "streams": [ { "index": 0, "codec_type": "video" } ], "format": { "duration": "1" } }"#;
        assert!(matches!(parse(no_size), Err(ProbeError::BadOutput(_))));
        assert!(matches!(parse("not json"), Err(ProbeError::BadOutput(_))));
    }

    #[test]
    fn frame_rate_arithmetic_is_exact() {
        let ntsc = FrameRate::parse("30000/1001").unwrap();
        assert_eq!(ntsc.frame_time(30_000), Duration::from_secs(1001));
        assert_eq!(ntsc.frame_duration(), Duration::from_nanos(33_366_666));
        assert_eq!(FrameRate::parse("25"), FrameRate::new(25, 1));
        assert_eq!(FrameRate::parse("0/0"), None);
        assert_eq!(FrameRate::parse("x"), None);
        assert_eq!(
            FrameRate::new(120, 1).unwrap().capped(60),
            FrameRate::new(60, 1).unwrap()
        );
        assert_eq!(ntsc.capped(60), ntsc);
    }

    #[test]
    fn rotation_accepts_tags_and_negative_angles() {
        let stream = |json: &str| serde_json::from_str::<ProbeStream>(json).unwrap();
        assert_eq!(stream(r#"{ "tags": { "rotate": "90" } }"#).rotation(), 90);
        assert_eq!(
            stream(r#"{ "side_data_list": [ { "rotation": -90 } ] }"#).rotation(),
            270
        );
        assert_eq!(
            stream(r#"{ "side_data_list": [ { "rotation": 180.0 } ] }"#).rotation(),
            180
        );
        assert_eq!(stream("{}").rotation(), 0);
    }
}
