//! What the user chooses for an export: where, in which format, at which
//! frame ratio, size and quality.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::project::{Clip, Project};
use crate::util::natural_cmp;

/// The file format, with its video and sound codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Plays everywhere.
    Mp4H264,
    /// Half the size of H.264 for the same quality; plays on recent devices.
    Mp4Hevc,
    /// Large files, for editing software.
    MovProRes,
}

impl Format {
    pub const ALL: [Self; 3] = [Self::Mp4H264, Self::Mp4Hevc, Self::MovProRes];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4H264 => "MP4 - H.264 (plays everywhere)",
            Self::Mp4Hevc => "MP4 - H.265 (smaller files)",
            Self::MovProRes => "MOV - ProRes (for editing)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4H264 | Self::Mp4Hevc => "mp4",
            Self::MovProRes => "mov",
        }
    }
}

/// The proportions of the exported picture. Clips of other proportions are
/// shown whole, with black bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ratio {
    Wide,
    Classic,
    Photo,
    Square,
    Portrait,
    Vertical,
}

impl Ratio {
    pub const ALL: [Self; 6] = [
        Self::Wide,
        Self::Classic,
        Self::Photo,
        Self::Square,
        Self::Portrait,
        Self::Vertical,
    ];

    /// Width and height, in the smallest whole numbers.
    pub fn proportions(self) -> (u32, u32) {
        match self {
            Self::Wide => (16, 9),
            Self::Classic => (4, 3),
            Self::Photo => (3, 2),
            Self::Square => (1, 1),
            Self::Portrait => (4, 5),
            Self::Vertical => (9, 16),
        }
    }

    pub fn label(self) -> String {
        let (width, height) = self.proportions();
        format!("{width}:{height}")
    }

    /// The ratio closest to a picture of `width` x `height` (by how much one
    /// would have to stretch it).
    pub fn closest(width: u32, height: u32) -> Self {
        let shape = |w: f64, h: f64| (w / h).ln();
        let picture = shape(f64::from(width.max(1)), f64::from(height.max(1)));
        let distance = |ratio: &Self| {
            let (w, h) = ratio.proportions();
            (shape(f64::from(w), f64::from(h)) - picture).abs()
        };
        Self::ALL
            .into_iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .unwrap_or(Self::Wide)
    }
}

/// The size of the exported picture, by the length of its short side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Sd,
    Hd,
    FullHd,
    Uhd,
}

impl Size {
    pub const ALL: [Self; 4] = [Self::Sd, Self::Hd, Self::FullHd, Self::Uhd];

    pub fn short_side(self) -> u32 {
        match self {
            Self::Sd => 480,
            Self::Hd => 720,
            Self::FullHd => 1080,
            Self::Uhd => 2160,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Uhd => "4K".to_string(),
            size => format!("{}p", size.short_side()),
        }
    }

    /// The smallest size that keeps every line of a picture whose short side
    /// is `short_side` (the largest when none does).
    pub fn keeping(short_side: u32) -> Self {
        Self::ALL
            .into_iter()
            .find(|size| size.short_side() >= short_side)
            .unwrap_or(Self::Uhd)
    }
}

/// How much the picture is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    High,
    Medium,
    Low,
}

impl Quality {
    pub const ALL: [Self; 3] = [Self::High, Self::Medium, Self::Low];

    pub fn label(self) -> &'static str {
        match self {
            Self::High => "high (bigger file)",
            Self::Medium => "medium",
            Self::Low => "low (smaller file)",
        }
    }

    /// The quality that keeps what a clip holds, from its picture's bit
    /// rate: bits per pixel of each frame, counted as H.264 would need them
    /// (an MJPEG camera needs about ten times more bits than H.264 for the
    /// same picture). Exporting a blurry, highly compressed clip at high
    /// quality only makes a bigger file.
    pub fn matching(codec: &str, pixels_per_second: f64, bit_rate: u64) -> Self {
        let bits_per_pixel = bit_rate as f64 / pixels_per_second.max(1.0);
        let as_h264 = bits_per_pixel * h264_equivalence(codec);
        if as_h264 >= 0.10 {
            Self::High
        } else if as_h264 >= 0.05 {
            Self::Medium
        } else {
            Self::Low
        }
    }
}

/// How many H.264 bits one bit of `codec` is worth, roughly.
fn h264_equivalence(codec: &str) -> f64 {
    match codec {
        "h264" => 1.0,
        "hevc" | "vp9" => 1.6,
        "av1" => 2.0,
        "mpeg4" | "msmpeg4v3" | "msmpeg4v2" | "h263" | "vp8" | "wmv3" | "vc1" | "theora" => 0.7,
        "mpeg2video" | "mpeg1video" | "wmv1" | "wmv2" => 0.5,
        // Each frame compressed on its own: cameras, tapes, editing formats.
        "mjpeg" | "dvvideo" | "prores" | "dnxhd" | "jpeg2000" | "rawvideo" | "huffyuv" | "ffv1"
        | "utvideo" | "cinepak" => 0.1,
        _ => 0.5,
    }
}

/// Everything the user chooses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOptions {
    pub folder: PathBuf,
    pub format: Format,
    pub ratio: Ratio,
    pub size: Size,
    pub quality: Quality,
    /// The project's sub-folders whose clips are exported (see
    /// [`top_folder`]); `None`: every clip.
    pub folders: Option<BTreeSet<String>>,
}

/// The project's sub-folder holding a clip's video, as the export chooses
/// it: the first folder of its path (`day 1` for `day 1/raw/a.mp4`), `""`
/// for a video directly in the project folder, `None` for a video outside it.
pub fn top_folder(key: &str) -> Option<&str> {
    if Path::new(key).is_absolute() {
        return None;
    }
    Some(key.split_once('/').map_or("", |(first, _)| first))
}

/// A sub-folder the export can be limited to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportFolder {
    /// As [`top_folder`] gives it.
    pub name: String,
    /// Its clips that play.
    pub clips: usize,
}

/// The project's top sub-folders (and its own videos, named `""`, first),
/// with how many clips play in each. Empty when there is nothing to choose:
/// all the videos are in one place.
pub fn export_folders(project: &Project) -> Vec<ExportFolder> {
    let mut folders: Vec<ExportFolder> = Vec::new();
    for clip in project.clips() {
        let Some(name) = top_folder(&clip.key) else {
            continue;
        };
        let plays = usize::from(clip.is_playable());
        match folders.iter_mut().find(|folder| folder.name == name) {
            Some(folder) => folder.clips += plays,
            None => folders.push(ExportFolder {
                name: name.to_string(),
                clips: plays,
            }),
        }
    }
    if folders.len() < 2 {
        return Vec::new();
    }
    folders.sort_by(|a, b| natural_cmp(&a.name, &b.name)); // "" first
    folders
}

/// A clip as the defaults see it: its picture size, the quality that keeps
/// its detail (unknown without a bit rate), and how long it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipShape {
    pub width: u32,
    pub height: u32,
    pub quality: Option<Quality>,
    pub kept: Duration,
}

impl ExportOptions {
    /// The ratio closest to most of the footage (by kept duration), a size
    /// keeping all the lines of the most common clips, and the quality of
    /// most of the footage.
    pub fn defaults(folder: PathBuf, clips: &[ClipShape]) -> Self {
        let ratio =
            most_kept(clips, |clip| Ratio::closest(clip.width, clip.height)).unwrap_or(Ratio::Wide);
        let size = most_kept(clips, |clip| Size::keeping(clip.width.min(clip.height)))
            .unwrap_or(Size::FullHd);
        Self {
            folder,
            folders: None,
            format: Format::Mp4H264,
            ratio,
            size,
            quality: most_kept(
                &clips
                    .iter()
                    .filter(|clip| clip.quality.is_some())
                    .copied()
                    .collect::<Vec<_>>(),
                |clip| clip.quality.unwrap_or(Quality::High),
            )
            .unwrap_or(Quality::High),
        }
    }

    /// Whether the clip is in the folders chosen.
    pub fn includes(&self, clip: &Clip) -> bool {
        match &self.folders {
            None => true,
            Some(folders) => top_folder(&clip.key).is_some_and(|name| folders.contains(name)),
        }
    }

    /// Width and height of the exported picture (even numbers, as video
    /// encoders want).
    pub fn frame_size(&self) -> (u32, u32) {
        let (width, height) = self.ratio.proportions();
        let short = self.size.short_side();
        let (long_part, short_part) = (width.max(height), width.min(height));
        let long = (f64::from(short) * f64::from(long_part) / f64::from(short_part) / 2.0).round()
            as u32
            * 2;
        if width >= height {
            (long, short)
        } else {
            (short, long)
        }
    }
}

/// The value of `key` that covers the most kept time.
fn most_kept<T: PartialEq + Copy>(clips: &[ClipShape], key: impl Fn(&ClipShape) -> T) -> Option<T> {
    let mut totals: Vec<(T, Duration)> = Vec::new();
    for clip in clips {
        let value = key(clip);
        match totals.iter_mut().find(|(known, _)| *known == value) {
            Some((_, total)) => *total += clip.kept,
            None => totals.push((value, clip.kept)),
        }
    }
    totals
        .into_iter()
        .max_by_key(|&(_, total)| total)
        .map(|(value, _)| value)
}

/// The next (or previous) value of a list, wrapping around.
pub fn cycle<T: PartialEq + Copy, const N: usize>(all: [T; N], current: T, forward: bool) -> T {
    let index = all.iter().position(|value| *value == current).unwrap_or(0);
    let next = if forward {
        (index + 1) % N
    } else {
        (index + N - 1) % N
    };
    all[next]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(width: u32, height: u32, seconds: u64) -> ClipShape {
        ClipShape {
            width,
            height,
            quality: None,
            kept: Duration::from_secs(seconds),
        }
    }

    #[test]
    fn finds_the_closest_ratio() {
        assert_eq!(Ratio::closest(1920, 1080), Ratio::Wide);
        assert_eq!(Ratio::closest(640, 480), Ratio::Classic);
        assert_eq!(
            Ratio::closest(768, 576),
            Ratio::Classic,
            "DV, square pixels"
        );
        assert_eq!(Ratio::closest(6000, 4000), Ratio::Photo);
        assert_eq!(Ratio::closest(1080, 1080), Ratio::Square);
        assert_eq!(Ratio::closest(1080, 1920), Ratio::Vertical);
        assert_eq!(Ratio::closest(1080, 1350), Ratio::Portrait);
        assert_eq!(Ratio::closest(0, 0), Ratio::Square, "no size: no crash");
    }

    #[test]
    fn frame_sizes_follow_the_ratio_and_the_short_side() {
        let options = |ratio, size| ExportOptions {
            ratio,
            size,
            ..ExportOptions::defaults(PathBuf::new(), &[])
        };
        assert_eq!(
            options(Ratio::Wide, Size::FullHd).frame_size(),
            (1920, 1080)
        );
        assert_eq!(
            options(Ratio::Classic, Size::FullHd).frame_size(),
            (1440, 1080)
        );
        assert_eq!(options(Ratio::Classic, Size::Sd).frame_size(), (640, 480));
        assert_eq!(
            options(Ratio::Wide, Size::Sd).frame_size(),
            (854, 480),
            "even"
        );
        assert_eq!(
            options(Ratio::Vertical, Size::FullHd).frame_size(),
            (1080, 1920)
        );
        assert_eq!(
            options(Ratio::Portrait, Size::FullHd).frame_size(),
            (1080, 1350)
        );
        assert_eq!(options(Ratio::Square, Size::Uhd).frame_size(), (2160, 2160));
        assert_eq!(options(Ratio::Wide, Size::Uhd).frame_size(), (3840, 2160));
    }

    #[test]
    fn defaults_follow_most_of_the_footage() {
        let clips = [
            shape(640, 480, 60),
            shape(1920, 1080, 30),
            shape(640, 480, 20),
        ];
        let options = ExportOptions::defaults(PathBuf::from("/out"), &clips);
        assert_eq!(
            options.ratio,
            Ratio::Classic,
            "80 s of 4:3 against 30 s of 16:9"
        );
        assert_eq!(options.size, Size::Sd, "keeps the 480 lines");
        assert_eq!(options.format, Format::Mp4H264);
        assert_eq!(options.quality, Quality::High);

        let options = ExportOptions::defaults(PathBuf::new(), &[shape(720, 576, 5)]);
        assert_eq!(options.size, Size::Hd, "576 lines need 720p");
        let options = ExportOptions::defaults(PathBuf::new(), &[]);
        assert_eq!((options.ratio, options.size), (Ratio::Wide, Size::FullHd));
        assert_eq!(Size::keeping(5000), Size::Uhd);
    }

    #[test]
    fn quality_follows_what_the_clips_hold() {
        let pixels = |w: f64, h: f64, fps: f64| w * h * fps;
        // A Canon camera: MJPEG, 14.8 Mbit/s for 640x480 at 30 fps.
        assert_eq!(
            Quality::matching("mjpeg", pixels(640.0, 480.0, 30.0), 14_835_674),
            Quality::High
        );
        // DV tape: 25 Mbit/s.
        assert_eq!(
            Quality::matching("dvvideo", pixels(720.0, 576.0, 25.0), 25_000_000),
            Quality::High
        );
        // A phone: H.264 at 17 Mbit/s in 1080p30.
        assert_eq!(
            Quality::matching("h264", pixels(1920.0, 1080.0, 30.0), 17_000_000),
            Quality::High
        );
        // A video from the web: 720p H.264 at 2.5 Mbit/s.
        assert_eq!(
            Quality::matching("h264", pixels(1280.0, 720.0, 30.0), 2_500_000),
            Quality::Medium
        );
        // DivX rips: a decent one, a starved one; and a heavily compressed 1080p.
        assert_eq!(
            Quality::matching("mpeg4", pixels(640.0, 352.0, 25.0), 900_000),
            Quality::High
        );
        assert_eq!(
            Quality::matching("mpeg4", pixels(640.0, 352.0, 25.0), 300_000),
            Quality::Low
        );
        assert_eq!(
            Quality::matching("h264", pixels(1920.0, 1080.0, 30.0), 1_500_000),
            Quality::Low
        );
        assert_eq!(Quality::matching("h264", 0.0, 0), Quality::Low, "no crash");
    }

    #[test]
    fn the_default_quality_is_the_one_of_most_of_the_footage() {
        let with = |quality, seconds| ClipShape {
            quality,
            ..shape(1920, 1080, seconds)
        };
        let clips = [
            with(Some(Quality::Medium), 50),
            with(Some(Quality::High), 30),
            with(None, 100), // unknown: does not count
        ];
        let options = ExportOptions::defaults(PathBuf::new(), &clips);
        assert_eq!(options.quality, Quality::Medium);
        let options = ExportOptions::defaults(PathBuf::new(), &[with(None, 10)]);
        assert_eq!(options.quality, Quality::High, "nothing known: high");
    }

    #[test]
    fn values_cycle_both_ways() {
        assert_eq!(cycle(Quality::ALL, Quality::High, true), Quality::Medium);
        assert_eq!(cycle(Quality::ALL, Quality::Low, true), Quality::High);
        assert_eq!(cycle(Quality::ALL, Quality::High, false), Quality::Low);
    }

    #[test]
    fn labels_are_short() {
        assert_eq!(Ratio::Classic.label(), "4:3");
        assert_eq!(Size::Hd.label(), "720p");
        assert_eq!(Size::Uhd.label(), "4K");
        assert_eq!(Format::MovProRes.extension(), "mov");
    }
}
