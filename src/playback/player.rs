//! The player: one clip at a time, from the playhead to the end of its
//! section, then on with the next section (or to the end of the video, when
//! the playhead is after the last section).
//!
//! A playback session is started at each load or seek: two ffmpeg processes
//! decode the picture and the sound from that position. The sound card plays
//! the sound and sets the pace; each repaint shows the picture that is due.

use std::io;
use std::time::{Duration, Instant};

use super::audio::AudioOutput;
use super::clock::{Clock, WallClock};
use super::decoder::{AudioDecoder, VideoDecoder, VideoMessage};
use super::format::{VideoFormat, VideoJob, audio_args, video_args};
use super::frame::VideoFrame;
use super::grabber::{FrameGrabber, GrabRequest};
use super::{ClipRequest, PlaybackControl};
use crate::media::Tools;
use crate::util::Waker;

/// Longest wait for the sound before playback starts anyway.
const PREROLL_TIMEOUT: Duration = Duration::from_millis(1500);

/// A frame due this soon is shown now: the next repaint could come too late.
const EARLY_TOLERANCE: Duration = Duration::from_millis(4);

/// Decoding settings (from the settings file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerSettings {
    pub hardware_decoding: bool,
    pub max_resolution: u32,
}

/// What happened since the previous [`Player::tick`].
#[derive(Debug, Default)]
pub struct Tick {
    /// A new picture to show.
    pub frame: Option<VideoFrame>,
    /// Playback reached the end of the clip, or could not play it.
    pub finished: bool,
    /// Playback reached the end of a section and goes on from the start of
    /// the next one: the picture shown until now is not where it goes on.
    pub next_section: bool,
    /// Something went wrong, to tell the user.
    pub error: Option<String>,
}

pub struct Player {
    tools: Tools,
    settings: PlayerSettings,
    waker: Waker,
    audio: Option<AudioOutput>,
    grabber: FrameGrabber,
    clip: Option<ClipRequest>,
    session: Option<Session>,
    playing: bool,
    position: Duration,
    /// While previewing: the number of the first preview request.
    preview_from: Option<u64>,
    volume: f32,
    muted: bool,
    error: Option<String>,
}

impl Player {
    /// Opens the default sound output (playback stays silent without one).
    pub fn new(
        tools: Tools,
        settings: PlayerSettings,
        volume: f32,
        waker: Waker,
    ) -> io::Result<Self> {
        let audio = AudioOutput::open_default()
            .inspect_err(|error| log::warn!("no sound output: {error}"))
            .ok();
        let grabber = FrameGrabber::new(tools.clone(), waker.clone())?;
        let player = Self {
            tools,
            settings,
            waker,
            audio,
            grabber,
            clip: None,
            session: None,
            playing: false,
            position: Duration::ZERO,
            preview_from: None,
            volume: volume.clamp(0.0, 1.0),
            muted: false,
            error: None,
        };
        player.apply_gain();
        Ok(player)
    }

    /// New settings apply from the next seek or clip.
    pub fn set_settings(&mut self, settings: PlayerSettings) {
        self.settings = settings;
    }

    pub fn has_sound_output(&self) -> bool {
        self.audio.is_some()
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        self.apply_gain();
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.apply_gain();
    }

    /// Waiting for ffmpeg (starting playback, or decoding a preview).
    pub fn is_busy(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| !session.prerolled)
            || self.grabber.is_busy()
    }

    /// Advances playback: call it at every repaint.
    pub fn tick(&mut self) -> Tick {
        self.recover_sound();
        let mut tick = Tick {
            error: self.error.take(),
            ..Tick::default()
        };
        if let Some(first) = self.preview_from {
            match self.grabber.latest(first) {
                Some(Ok(frame)) => tick.frame = Some(frame),
                Some(Err(error)) => log::debug!("no preview: {error}"),
                None => {}
            }
        }
        let now = Instant::now();
        if let Some(session) = self.session.as_mut() {
            session.receive();
            session.try_start(self.playing, now);
            let time = session.media_time(now).min(session.end);
            let due = session.take_due_frame(time);
            if self.preview_from.is_none() && due.is_some() {
                tick.frame = due;
            }
            self.position = time;
            if let Some(error) = session.error.take() {
                tick.error = Some(error);
            }
            if self.playing && session.prerolled && session.is_finished(time) {
                tick.finished = true;
            }
        }
        // At the end of a section: on with the next one.
        if tick.finished
            && tick.error.is_none()
            && let (Some(clip), Some(session)) = (&self.clip, &self.session)
            && let Some(resume) = clip.resume_after(session.end)
        {
            tick.finished = false;
            tick.next_section = true;
            self.start_session(resume);
        }
        if self.playing && tick.error.is_some() {
            tick.finished = true; // skip what cannot be played
        }
        if tick.finished {
            self.set_playing(false);
        }
        tick
    }

    fn start_session(&mut self, at: Duration) {
        self.session = None; // stop the previous decoders first
        let Some(clip) = &self.clip else { return };
        let at = clip.clamp(at);
        self.position = at;
        match Session::start(
            &self.tools,
            &self.settings,
            clip,
            at,
            self.audio.as_ref(),
            &self.waker,
        ) {
            Ok(session) => self.session = Some(session),
            Err(error) => self.error = Some(format!("cannot run ffmpeg: {error}")),
        }
    }

    fn end_preview(&mut self) {
        if self.preview_from.take().is_some() {
            self.grabber.cancel();
        }
    }

    fn apply_gain(&self) {
        if let Some(audio) = &self.audio {
            audio.set_gain(if self.muted { 0.0 } else { self.volume });
        }
    }

    /// Reopens the sound output if it stopped working (device unplugged...).
    fn recover_sound(&mut self) {
        if !self.audio.as_ref().is_some_and(AudioOutput::has_failed) {
            return;
        }
        log::warn!("the sound output stopped working: reopening it");
        self.audio = None;
        self.audio = AudioOutput::open_default()
            .inspect_err(|error| log::warn!("no sound output: {error}"))
            .ok();
        self.apply_gain();
        if self.session.is_some() {
            self.start_session(self.position);
        }
    }
}

impl PlaybackControl for Player {
    fn load(&mut self, clip: ClipRequest, at: Duration, play: bool) {
        self.end_preview();
        self.clip = Some(clip);
        self.playing = play;
        self.start_session(at);
    }

    fn unload(&mut self) {
        self.end_preview();
        self.session = None;
        self.clip = None;
        self.playing = false;
        self.position = Duration::ZERO;
    }

    fn seek(&mut self, at: Duration) {
        self.start_session(at);
    }

    fn set_playing(&mut self, playing: bool) {
        let Some((start, frame)) = self
            .clip
            .as_ref()
            .map(|clip| (clip.start(), clip.frame_duration()))
        else {
            return;
        };
        if playing == self.playing {
            return;
        }
        self.playing = playing;
        let at_end = self
            .session
            .as_ref()
            .is_some_and(|session| self.position + frame >= session.end);
        if playing && (self.session.is_none() || at_end) {
            // Playing again from the end replays the clip.
            self.start_session(if at_end { start } else { self.position });
        } else if let Some(session) = &mut self.session
            && session.prerolled
        {
            session.clock.set_running(playing, Instant::now());
        }
    }

    fn is_playing(&self) -> bool {
        self.playing
    }

    fn position(&self) -> Duration {
        self.position
    }

    fn set_sections(&mut self, sections: Vec<(Duration, Duration)>) {
        let Some(clip) = &mut self.clip else { return };
        if clip.sections == sections {
            return;
        }
        clip.sections = sections;
        let position = clip.clamp(self.position);
        let stop = clip.stop_for(position);
        // The decoders were told where to stop: restart them if that changed.
        if self
            .session
            .as_ref()
            .is_none_or(|session| session.end != stop)
            || position != self.position
        {
            self.start_session(position);
        }
    }

    fn preview(&mut self, at: Duration) {
        let Some(clip) = &self.clip else { return };
        let format = VideoFormat::for_video(&clip.video, self.settings.max_resolution);
        let job = VideoJob {
            path: &clip.path,
            stream_index: clip.video.stream_index,
            start: at,
            length: None,
            format,
            single_frame: true,
            hardware_decoding: self.settings.hardware_decoding,
        };
        let id = self.grabber.request(GrabRequest {
            args: video_args(&job),
            format,
            position: at,
        });
        self.preview_from.get_or_insert(id);
    }
}

/// Decoders and clock of a playback started at one position.
struct Session {
    origin: Duration,
    end: Duration,
    frame_duration: Duration,
    video: VideoDecoder,
    _audio: Option<AudioDecoder>,
    clock: Clock,
    started: Instant,
    /// The clock was started (pictures and sound were ready).
    prerolled: bool,
    pending: Option<VideoFrame>,
    /// Position of the last picture handed out.
    shown: Option<Duration>,
    video_ended: bool,
    error: Option<String>,
}

impl Session {
    fn start(
        tools: &Tools,
        settings: &PlayerSettings,
        clip: &ClipRequest,
        at: Duration,
        audio: Option<&AudioOutput>,
        waker: &Waker,
    ) -> io::Result<Self> {
        let format = VideoFormat::for_video(&clip.video, settings.max_resolution);
        let end = clip.stop_for(at);
        let length = end.saturating_sub(at);
        let job = VideoJob {
            path: &clip.path,
            stream_index: clip.video.stream_index,
            start: at,
            length: Some(length),
            format,
            single_frame: false,
            hardware_decoding: settings.hardware_decoding,
        };
        let video = VideoDecoder::spawn(tools, video_args(&job), format, at, waker.clone())?;
        let (clock, audio_decoder) = match audio {
            Some(output) => {
                let track = output.start_track();
                let decoder = clip
                    .has_audio
                    .then(|| {
                        let args = audio_args(
                            &clip.path,
                            at,
                            Some(length),
                            output.sample_rate(),
                            output.channels(),
                        );
                        AudioDecoder::spawn(tools, args, track.feeder())
                            .inspect_err(|error| {
                                log::warn!("no sound for {}: {error}", clip.path.display())
                            })
                            .ok()
                    })
                    .flatten();
                if decoder.is_none() {
                    track.finish_input(); // silent clip: the clock runs on silence
                }
                (Clock::Audio(track), decoder)
            }
            None => (Clock::Wall(WallClock::default()), None),
        };
        Ok(Self {
            origin: at,
            end,
            frame_duration: format.frame_rate.frame_duration(),
            video,
            _audio: audio_decoder,
            clock,
            started: Instant::now(),
            prerolled: false,
            pending: None,
            shown: None,
            video_ended: false,
            error: None,
        })
    }

    /// Takes the next decoded frame, if none is waiting yet.
    fn receive(&mut self) {
        while self.pending.is_none() && !self.video_ended {
            match self.video.next_message() {
                Some(VideoMessage::Frame(frame)) => self.pending = Some(frame),
                Some(VideoMessage::End { error }) => {
                    self.video_ended = true;
                    self.error = error;
                }
                None => break,
            }
        }
    }

    /// Starts the clock once the first picture and enough sound are there.
    fn try_start(&mut self, playing: bool, now: Instant) {
        if self.prerolled {
            return;
        }
        let has_picture = self.pending.is_some() || self.shown.is_some() || self.video_ended;
        let waited_enough = now.duration_since(self.started) >= PREROLL_TIMEOUT;
        if has_picture && (self.clock.is_ready() || waited_enough) {
            self.prerolled = true;
            self.clock.set_running(playing, now);
        }
    }

    fn media_time(&self, now: Instant) -> Duration {
        self.origin + self.clock.elapsed(now)
    }

    /// The newest picture due at `time`; late pictures are dropped.
    fn take_due_frame(&mut self, time: Duration) -> Option<VideoFrame> {
        let mut due = None;
        loop {
            self.receive();
            match self.pending.take() {
                Some(frame) if frame.pts <= time + EARLY_TOLERANCE => {
                    self.shown = Some(frame.pts);
                    due = Some(frame);
                }
                waiting => {
                    self.pending = waiting;
                    return due;
                }
            }
        }
    }

    fn is_finished(&self, time: Duration) -> bool {
        let out_of_pictures = self.video_ended
            && self.pending.is_none()
            && self
                .shown
                .is_none_or(|pts| time >= pts + self.frame_duration);
        time >= self.end || out_of_pictures
    }
}
