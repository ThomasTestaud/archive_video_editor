//! Sound output. A decoder thread fills a queue of samples; the sound card
//! empties it. The number of samples played is the playback clock, so the
//! picture follows the sound and the two stay in sync.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};

use crate::util::lock;

/// Sound decoded ahead of the sound card.
const QUEUE_LENGTH: Duration = Duration::from_millis(500);

/// Sound buffered before playback starts, to start without a stutter.
const PREROLL_LENGTH: Duration = Duration::from_millis(100);

/// How long a waiting decoder thread sleeps before checking whether it is still wanted.
const WAIT_SLICE: Duration = Duration::from_millis(100);

/// The queue shared by the decoder thread and the sound card. Each playback
/// session owns a "track", numbered by `generation`: starting a new track
/// discards the previous one's samples, and its decoder notices and stops.
pub(crate) struct AudioShared {
    channels: usize,
    state: Mutex<AudioState>,
    consumed: Condvar,
}

#[derive(Debug)]
struct AudioState {
    generation: u64,
    samples: VecDeque<f32>,
    /// The track is playing (else the sound card gets silence).
    running: bool,
    /// The decoder is done: once the queue is empty, play silence and keep counting.
    input_finished: bool,
    frames_played: u64,
    gain: f32,
}

impl AudioShared {
    pub fn new(channels: u16) -> Self {
        Self {
            channels: usize::from(channels.max(1)),
            state: Mutex::new(AudioState {
                generation: 0,
                samples: VecDeque::new(),
                running: false,
                input_finished: false,
                frames_played: 0,
                gain: 1.0,
            }),
            consumed: Condvar::new(),
        }
    }

    /// Starts a new, paused track, ending the previous one. Returns its generation.
    pub fn begin_track(&self) -> u64 {
        let mut state = lock(&self.state);
        state.generation += 1;
        state.samples.clear();
        state.running = false;
        state.input_finished = false;
        state.frames_played = 0;
        let generation = state.generation;
        drop(state);
        self.consumed.notify_all();
        generation
    }

    /// Silences the track if it is still the current one.
    pub fn end_track(&self, generation: u64) {
        let mut state = lock(&self.state);
        if state.generation == generation {
            state.generation += 1;
            state.samples.clear();
            state.running = false;
        }
        drop(state);
        self.consumed.notify_all();
    }

    pub fn set_running(&self, generation: u64, running: bool) {
        let mut state = lock(&self.state);
        if state.generation == generation {
            state.running = running;
        }
    }

    /// Sample frames played so far on the track.
    pub fn frames_played(&self, generation: u64) -> u64 {
        let state = lock(&self.state);
        if state.generation == generation {
            state.frames_played
        } else {
            0
        }
    }

    /// True when at least `frames` are queued, or the decoder is done.
    pub fn has_buffered(&self, generation: u64, frames: usize) -> bool {
        let state = lock(&self.state);
        state.generation == generation
            && (state.input_finished || state.samples.len() >= frames * self.channels)
    }

    /// Queues decoded samples, waiting while the queue holds more than
    /// `max_samples`. Returns false once the track has ended.
    pub fn push(&self, generation: u64, samples: &[f32], max_samples: usize) -> bool {
        let mut state = lock(&self.state);
        loop {
            if state.generation != generation {
                return false;
            }
            if state.samples.is_empty() || state.samples.len() + samples.len() <= max_samples {
                break;
            }
            state = self
                .consumed
                .wait_timeout(state, WAIT_SLICE)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        state.samples.extend(samples);
        true
    }

    pub fn finish_input(&self, generation: u64) {
        let mut state = lock(&self.state);
        if state.generation == generation {
            state.input_finished = true;
        }
    }

    pub fn set_gain(&self, gain: f32) {
        lock(&self.state).gain = gain.clamp(0.0, 1.0);
    }

    /// Fills the sound card's buffer (interleaved samples).
    pub fn render<T: Sample + FromSample<f32>>(&self, out: &mut [T]) {
        let mut state = lock(&self.state);
        if !state.running {
            out.fill(T::EQUILIBRIUM);
            return;
        }
        let gain = state.gain;
        for frame in out.chunks_mut(self.channels) {
            if state.samples.len() >= frame.len() {
                for sample in frame.iter_mut() {
                    let value = state.samples.pop_front().unwrap_or_default();
                    *sample = T::from_sample(value * gain);
                }
                state.frames_played += 1;
            } else {
                frame.fill(T::EQUILIBRIUM);
                // Out of sound: the clock goes on only if there is no more to come.
                if state.input_finished {
                    state.frames_played += 1;
                }
            }
        }
        drop(state);
        self.consumed.notify_all();
    }
}

/// The default sound output device.
pub(crate) struct AudioOutput {
    _stream: cpal::Stream,
    shared: Arc<AudioShared>,
    sample_rate: u32,
    channels: u16,
    failed: Arc<AtomicBool>,
}

impl AudioOutput {
    pub fn open_default() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("no sound output device")?;
        let supported = device
            .default_output_config()
            .map_err(|error| error.to_string())?;
        let config = supported.config();
        let shared = Arc::new(AudioShared::new(config.channels));
        let failed = Arc::new(AtomicBool::new(false));
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build_stream::<f32>(&device, config, &shared, &failed),
            SampleFormat::I16 => build_stream::<i16>(&device, config, &shared, &failed),
            SampleFormat::U16 => build_stream::<u16>(&device, config, &shared, &failed),
            SampleFormat::I32 => build_stream::<i32>(&device, config, &shared, &failed),
            other => Err(format!("unsupported sample format {other}")),
        }?;
        stream.play().map_err(|error| error.to_string())?;
        Ok(Self {
            _stream: stream,
            shared,
            sample_rate: config.sample_rate,
            channels: config.channels,
            failed,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// True when the device stopped working (unplugged, for instance).
    pub fn has_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn set_gain(&self, gain: f32) {
        self.shared.set_gain(gain);
    }

    /// Starts a new track for a playback session (paused until started).
    pub fn start_track(&self) -> AudioTrack {
        let frames_in = |length: Duration| {
            usize::try_from(u128::from(self.sample_rate) * length.as_millis() / 1000)
                .unwrap_or(usize::MAX)
        };
        AudioTrack {
            generation: self.shared.begin_track(),
            shared: Arc::clone(&self.shared),
            sample_rate: self.sample_rate,
            preroll_frames: frames_in(PREROLL_LENGTH),
            max_queued_samples: frames_in(QUEUE_LENGTH) * usize::from(self.channels),
        }
    }
}

fn build_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: &Arc<AudioShared>,
    failed: &Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    let shared = Arc::clone(shared);
    let failed = Arc::clone(failed);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| shared.render(data),
            move |error: cpal::Error| {
                log::warn!("sound output: {error}");
                if matches!(
                    error.kind(),
                    cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
                ) {
                    failed.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .map_err(|error| error.to_string())
}

/// One playback session's sound: a clock, and the queue its decoder fills.
/// Dropping it silences the sound.
pub(crate) struct AudioTrack {
    shared: Arc<AudioShared>,
    generation: u64,
    sample_rate: u32,
    preroll_frames: usize,
    max_queued_samples: usize,
}

impl AudioTrack {
    /// Time played so far on this track.
    pub fn elapsed(&self) -> Duration {
        let frames = u128::from(self.shared.frames_played(self.generation));
        let nanos = frames * 1_000_000_000 / u128::from(self.sample_rate.max(1));
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }

    pub fn set_running(&self, running: bool) {
        self.shared.set_running(self.generation, running);
    }

    /// Enough sound is buffered to start playing smoothly.
    pub fn is_ready(&self) -> bool {
        self.shared
            .has_buffered(self.generation, self.preroll_frames)
    }

    /// There is no sound to come (silent clip): the clock runs on silence.
    pub fn finish_input(&self) {
        self.shared.finish_input(self.generation);
    }

    /// The handle a decoder thread uses to fill this track.
    pub fn feeder(&self) -> AudioFeeder {
        AudioFeeder {
            shared: Arc::clone(&self.shared),
            generation: self.generation,
            max_queued_samples: self.max_queued_samples,
        }
    }
}

impl Drop for AudioTrack {
    fn drop(&mut self) {
        self.shared.end_track(self.generation);
    }
}

/// Lets a decoder thread fill a track.
pub(crate) struct AudioFeeder {
    shared: Arc<AudioShared>,
    generation: u64,
    max_queued_samples: usize,
}

impl AudioFeeder {
    /// Waits for room in the queue. Returns false once the track has ended.
    pub fn push(&self, samples: &[f32]) -> bool {
        self.shared
            .push(self.generation, samples, self.max_queued_samples)
    }

    pub fn finish(&self) {
        self.shared.finish_input(self.generation);
    }
}

/// Turns ffmpeg's `f32le` byte stream into samples, whatever the size of the reads.
#[derive(Debug, Default)]
pub(crate) struct SampleDecoder {
    partial: [u8; 4],
    partial_len: usize,
}

impl SampleDecoder {
    pub fn decode(&mut self, mut bytes: &[u8], out: &mut Vec<f32>) {
        if self.partial_len > 0 {
            let taken = (4 - self.partial_len).min(bytes.len());
            self.partial[self.partial_len..self.partial_len + taken]
                .copy_from_slice(&bytes[..taken]);
            self.partial_len += taken;
            bytes = &bytes[taken..];
            if self.partial_len < 4 {
                return;
            }
            out.push(f32::from_le_bytes(self.partial));
            self.partial_len = 0;
        }
        let (samples, rest) = bytes.as_chunks::<4>();
        out.extend(samples.iter().map(|sample| f32::from_le_bytes(*sample)));
        self.partial[..rest.len()].copy_from_slice(rest);
        self.partial_len = rest.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn render(shared: &AudioShared, frames: usize) -> Vec<f32> {
        let mut out = vec![9.0_f32; frames * shared.channels];
        shared.render(&mut out);
        out
    }

    #[test]
    fn paused_tracks_play_silence_and_do_not_advance() {
        let shared = AudioShared::new(2);
        let track = shared.begin_track();
        assert!(shared.push(track, &[0.5; 8], 100));
        assert_eq!(render(&shared, 2), [0.0; 4]);
        assert_eq!(shared.frames_played(track), 0);
    }

    #[test]
    fn running_tracks_play_their_samples_and_count_frames() {
        let shared = AudioShared::new(2);
        let track = shared.begin_track();
        shared.push(track, &[0.1, 0.2, 0.3, 0.4], 100);
        shared.set_running(track, true);
        shared.set_gain(0.5);
        assert_eq!(render(&shared, 3), [0.05, 0.1, 0.15, 0.2, 0.0, 0.0]);
        assert_eq!(
            shared.frames_played(track),
            2,
            "the starved frame does not count"
        );
    }

    #[test]
    fn finished_tracks_keep_the_clock_running_on_silence() {
        let shared = AudioShared::new(1);
        let track = shared.begin_track();
        shared.push(track, &[0.25], 100);
        shared.finish_input(track);
        shared.set_running(track, true);
        assert_eq!(render(&shared, 3), [0.25, 0.0, 0.0]);
        assert_eq!(shared.frames_played(track), 3);
    }

    #[test]
    fn a_new_track_discards_the_old_one() {
        let shared = AudioShared::new(1);
        let old = shared.begin_track();
        shared.push(old, &[1.0; 4], 100);
        let new = shared.begin_track();
        assert!(
            !shared.push(old, &[1.0], 100),
            "the old decoder is told to stop"
        );
        assert!(!shared.has_buffered(new, 1));
        assert_eq!(shared.frames_played(old), 0);
        shared.end_track(old); // too late: does not touch the new track
        assert!(shared.push(new, &[0.5], 100));
        assert!(shared.has_buffered(new, 1));
    }

    #[test]
    fn full_queue_makes_the_decoder_wait_for_the_sound_card() {
        let shared = Arc::new(AudioShared::new(1));
        let track = shared.begin_track();
        shared.set_running(track, true);
        assert!(shared.push(track, &[0.1; 4], 4));
        let decoder = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || shared.push(track, &[0.2; 2], 4))
        };
        thread::sleep(Duration::from_millis(20));
        assert!(!decoder.is_finished(), "waiting for room");
        render(&shared, 2);
        assert!(decoder.join().unwrap());
        assert_eq!(render(&shared, 4), [0.1, 0.1, 0.2, 0.2]);
    }

    #[test]
    fn ending_the_track_releases_a_waiting_decoder() {
        let shared = Arc::new(AudioShared::new(1));
        let track = shared.begin_track();
        shared.push(track, &[0.1; 4], 4);
        let decoder = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || shared.push(track, &[0.2; 2], 4))
        };
        shared.end_track(track);
        assert!(!decoder.join().unwrap());
    }

    #[test]
    fn converts_samples_to_the_device_format() {
        let shared = AudioShared::new(1);
        let track = shared.begin_track();
        shared.push(track, &[1.0, -1.0], 100);
        shared.set_running(track, true);
        let mut out = [0_i16; 2];
        shared.render(&mut out);
        assert_eq!(out, [i16::from_sample(1.0_f32), i16::from_sample(-1.0_f32)]);
        assert!(out[0] > 32_000 && out[1] < -32_000);
    }

    #[test]
    fn decodes_samples_split_across_reads() {
        let bytes: Vec<u8> = [0.5_f32, -2.0, 3.25]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let mut decoder = SampleDecoder::default();
        let mut out = Vec::new();
        for piece in [&bytes[..1], &bytes[1..3], &bytes[3..9], &bytes[9..]] {
            decoder.decode(piece, &mut out);
        }
        assert_eq!(out, [0.5, -2.0, 3.25]);
    }
}
