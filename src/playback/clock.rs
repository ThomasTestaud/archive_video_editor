//! How far a playback session got.

use std::time::{Duration, Instant};

use super::audio::AudioTrack;

/// The clock of a playback session.
pub(crate) enum Clock {
    /// Counts the samples played by the sound card: the picture follows the sound.
    Audio(AudioTrack),
    /// For machines without sound output.
    Wall(WallClock),
}

impl Clock {
    /// Media time played since the session started.
    pub fn elapsed(&self, now: Instant) -> Duration {
        match self {
            Clock::Audio(track) => track.elapsed(),
            Clock::Wall(clock) => clock.elapsed(now),
        }
    }

    pub fn set_running(&mut self, running: bool, now: Instant) {
        match self {
            Clock::Audio(track) => track.set_running(running),
            Clock::Wall(clock) => clock.set_running(running, now),
        }
    }

    /// Ready to start without stuttering.
    pub fn is_ready(&self) -> bool {
        match self {
            Clock::Audio(track) => track.is_ready(),
            Clock::Wall(_) => true,
        }
    }
}

/// A pausable stopwatch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WallClock {
    accumulated: Duration,
    running_since: Option<Instant>,
}

impl WallClock {
    pub fn elapsed(&self, now: Instant) -> Duration {
        self.accumulated
            + self
                .running_since
                .map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }

    pub fn set_running(&mut self, running: bool, now: Instant) {
        match (running, self.running_since) {
            (true, None) => self.running_since = Some(now),
            (false, Some(since)) => {
                self.accumulated += now.saturating_duration_since(since);
                self.running_since = None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_clock_only_counts_while_running() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut clock = WallClock::default();
        assert_eq!(clock.elapsed(at(100)), Duration::ZERO);

        clock.set_running(true, at(100));
        clock.set_running(true, at(150)); // already running: no effect
        assert_eq!(clock.elapsed(at(300)), Duration::from_millis(200));

        clock.set_running(false, at(300));
        assert_eq!(clock.elapsed(at(1000)), Duration::from_millis(200));

        clock.set_running(true, at(1000));
        assert_eq!(clock.elapsed(at(1050)), Duration::from_millis(250));
    }
}
