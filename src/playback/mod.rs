//! Playing one clip at a time. ffmpeg decodes the picture and the sound into
//! pipes, a few frames ahead: nothing else is kept in memory.

mod audio;
mod clock;
mod decoder;
mod format;
mod frame;
mod grabber;
mod player;

use std::path::PathBuf;
use std::time::Duration;

use crate::media::VideoInfo;

pub(crate) use format::seconds;
pub use format::{MAX_FRAME_RATE, VideoFormat, fit_resolution};
pub use frame::VideoFrame;
pub use player::{Player, PlayerSettings, Tick};

/// A clip to play: a video file and the sections of it that play. The
/// playhead may go anywhere in the video, to review what was cut.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipRequest {
    pub path: PathBuf,
    pub video: VideoInfo,
    pub has_audio: bool,
    /// The whole video's length.
    pub duration: Duration,
    /// The sections that play, `[start, end)`: in order, apart from each
    /// other, never none.
    pub sections: Vec<(Duration, Duration)>,
}

impl ClipRequest {
    pub fn frame_duration(&self) -> Duration {
        self.video.frame_rate.frame_duration()
    }

    /// Keeps a position inside the video (see [`clamp_position`]).
    pub fn clamp(&self, at: Duration) -> Duration {
        clamp_position(at, Duration::ZERO, self.duration, self.frame_duration())
    }

    /// Where the clip starts playing: the start of its first section.
    pub fn start(&self) -> Duration {
        self.sections
            .first()
            .map_or(Duration::ZERO, |&(start, _)| start)
    }

    /// Where playback from `at` stops: at the end of the section it is in,
    /// to jump to the next section. From a part that was cut, that part plays
    /// on into the next section (it can be watched); after the last section,
    /// it plays on to the end of the video.
    pub fn stop_for(&self, at: Duration) -> Duration {
        self.sections
            .iter()
            .map(|&(_, end)| end)
            .find(|&end| end > at)
            .unwrap_or(self.duration)
    }

    /// Where playback stopped at `stop` goes on: at the start of the next
    /// section, if `stop` is the end of a section followed by another.
    pub fn resume_after(&self, stop: Duration) -> Option<Duration> {
        self.sections
            .windows(2)
            .find(|pair| pair[0].1 == stop)
            .map(|pair| pair[1].0)
    }
}

/// Keeps a position inside `[start, end)`, at the latest one frame before
/// `end`, so that a seek never ends the clip at once.
pub fn clamp_position(at: Duration, start: Duration, end: Duration, frame: Duration) -> Duration {
    at.clamp(start, end.saturating_sub(frame).max(start))
}

/// The playback operations the editor relies on. [`Player`] implements them;
/// tests use a fake.
pub trait PlaybackControl {
    /// Shows `clip` from `at`, playing or paused (ending any preview).
    fn load(&mut self, clip: ClipRequest, at: Duration, play: bool);
    /// Shows nothing (ending any preview).
    fn unload(&mut self);
    /// Moves within the loaded clip (still playing if it was).
    fn seek(&mut self, at: Duration);
    /// Plays or pauses. Playing at the end of the clip replays it.
    fn set_playing(&mut self, playing: bool);
    fn is_playing(&self) -> bool;
    /// Current position in the video file.
    fn position(&self) -> Duration;
    /// Changes the sections of the loaded clip that play.
    fn set_sections(&mut self, sections: Vec<(Duration, Duration)>);
    /// Shows the picture at `at` without moving the playhead (while the user
    /// drags), until the next load.
    fn preview(&mut self, at: Duration);
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;

    /// Remembers what it was asked, and plays nothing.
    #[derive(Debug, Default)]
    pub struct FakePlayer {
        pub clip: Option<ClipRequest>,
        pub playing: bool,
        pub position: Duration,
        pub preview: Option<Duration>,
        pub loads: usize,
    }

    impl PlaybackControl for FakePlayer {
        fn load(&mut self, clip: ClipRequest, at: Duration, play: bool) {
            self.position = clip.clamp(at);
            self.clip = Some(clip);
            self.playing = play;
            self.preview = None;
            self.loads += 1;
        }

        fn unload(&mut self) {
            *self = Self {
                loads: self.loads,
                ..Self::default()
            };
        }

        fn seek(&mut self, at: Duration) {
            if let Some(clip) = &self.clip {
                self.position = clip.clamp(at);
            }
        }

        fn set_playing(&mut self, playing: bool) {
            self.playing = playing && self.clip.is_some();
        }

        fn is_playing(&self) -> bool {
            self.playing
        }

        fn position(&self) -> Duration {
            self.position
        }

        fn set_sections(&mut self, sections: Vec<(Duration, Duration)>) {
            if let Some(clip) = &mut self.clip {
                clip.sections = sections;
                self.position = clip.clamp(self.position);
            }
        }

        fn preview(&mut self, at: Duration) {
            self.preview = Some(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_stops_at_the_end_point_or_at_the_end_of_the_video() {
        let secs = Duration::from_secs;
        let clip = ClipRequest {
            path: PathBuf::from("a.mp4"),
            video: crate::project::tests::media_info(secs(100)).video,
            has_audio: false,
            duration: secs(100),
            sections: vec![(secs(10), secs(50))],
        };
        assert_eq!(clip.start(), secs(10));
        assert_eq!(clip.stop_for(secs(0)), secs(50), "before the start point");
        assert_eq!(clip.stop_for(secs(20)), secs(50));
        assert_eq!(clip.stop_for(secs(50)), secs(100), "after the end point");
        assert_eq!(clip.resume_after(secs(50)), None, "the clip ends");
        assert_eq!(clip.clamp(secs(5)), secs(5), "the cut parts can be reached");
        assert!(clip.clamp(secs(200)) < secs(100));
    }

    #[test]
    fn playback_jumps_from_section_to_section() {
        let secs = Duration::from_secs;
        let clip = ClipRequest {
            path: PathBuf::from("a.mp4"),
            video: crate::project::tests::media_info(secs(100)).video,
            has_audio: false,
            duration: secs(100),
            sections: vec![
                (secs(10), secs(20)),
                (secs(30), secs(45)),
                (secs(60), secs(70)),
            ],
        };
        assert_eq!(clip.start(), secs(10));
        assert_eq!(clip.stop_for(secs(10)), secs(20));
        assert_eq!(clip.resume_after(secs(20)), Some(secs(30)));
        assert_eq!(clip.stop_for(secs(30)), secs(45));
        assert_eq!(clip.resume_after(secs(45)), Some(secs(60)));
        assert_eq!(clip.stop_for(secs(60)), secs(70));
        assert_eq!(
            clip.resume_after(secs(70)),
            None,
            "the last section ends the clip"
        );
        assert_eq!(
            clip.stop_for(secs(25)),
            secs(45),
            "a cut part plays on into the next section"
        );
        assert_eq!(
            clip.stop_for(secs(20)),
            secs(45),
            "from the end of a section"
        );
        assert_eq!(clip.stop_for(secs(80)), secs(100), "after the last section");
        assert_eq!(clip.resume_after(secs(100)), None);
        assert_eq!(
            clip.resume_after(secs(25)),
            None,
            "not the end of a section"
        );
    }

    #[test]
    fn positions_stay_inside_the_clip_before_its_last_frame() {
        let ms = Duration::from_millis;
        let frame = ms(40);
        assert_eq!(clamp_position(ms(500), ms(1000), ms(5000), frame), ms(1000));
        assert_eq!(
            clamp_position(ms(3000), ms(1000), ms(5000), frame),
            ms(3000)
        );
        assert_eq!(
            clamp_position(ms(9000), ms(1000), ms(5000), frame),
            ms(4960)
        );
        assert_eq!(
            clamp_position(ms(9000), ms(1000), ms(1020), frame),
            ms(1000),
            "shorter than a frame"
        );
    }
}
