//! Pure accounting over playback observations without device, database or network I/O.

use std::time::Duration;

use netodia_engine::player::engine::state::{MAX_SPEED, MIN_SPEED};
use netodia_net::netease::ListenEvent;

pub(super) const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ListenKey {
    pub song_id: i64,
    pub playback_generation: u64,
    pub account_generation: u64,
}

#[derive(Clone, Copy)]
pub(super) struct ListenSample {
    pub key: Option<ListenKey>,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub speed: f64,
    pub decoder_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ListenReport {
    pub key: ListenKey,
    pub duration_secs: u64,
    pub event: ListenEvent,
}

impl ListenSample {
    fn report(self, event: ListenEvent) -> Option<ListenReport> {
        Some(ListenReport { key: self.key?, duration_secs: self.duration_ms / 1000, event })
    }

    fn near_end(self) -> bool {
        // The monitor and sampler each run once per interval. Either can miss the final tick.
        self.duration_ms > 0
            && self.position_ms > 0
            && (MIN_SPEED..=MAX_SPEED).contains(&self.speed)
            && Duration::from_millis(self.duration_ms.saturating_sub(self.position_ms))
                <= (SAMPLE_INTERVAL * 2).mul_f64(self.speed)
    }
}

#[derive(Default)]
pub(super) struct ListenTracker {
    previous: Option<ListenSample>,
    listened: Duration,
}

impl ListenTracker {
    pub fn observe(&mut self, mut sample: ListenSample, elapsed: Duration) -> Option<ListenReport> {
        let mut report = if self.previous.is_some_and(|previous| previous.key != sample.key) {
            self.finish()
        } else {
            None
        };
        if sample.duration_ms == 0
            && let Some(previous) = self.previous
        {
            sample.duration_ms = previous.duration_ms;
        }
        if let Some(previous) = self.previous
            && previous.key.is_some()
            && previous.playing
            && previous.decoder_generation == sample.decoder_generation
            && elapsed <= Duration::from_secs(2)
            && (MIN_SPEED..=MAX_SPEED).contains(&previous.speed)
        {
            let progress =
                Duration::from_millis(sample.position_ms.saturating_sub(previous.position_ms));
            // Two monitor ticks may land between samples. At 2x those ticks span 2s of media.
            let window = elapsed + SAMPLE_INTERVAL;
            let plausible = window.mul_f64(previous.speed) + Duration::from_millis(250);
            if progress <= plausible {
                let before = self.listened.as_secs();
                self.listened += progress.div_f64(previous.speed).min(window);
                if before == 0 && self.listened.as_secs() > 0 {
                    report = sample.report(ListenEvent::Started);
                }
            }
        }
        self.previous = Some(sample);
        report
    }

    pub fn finish(&mut self) -> Option<ListenReport> {
        let previous = self.previous.take()?;
        let seconds = std::mem::take(&mut self.listened).as_secs();
        if seconds == 0 {
            return None;
        }
        previous.report(ListenEvent::Finished { seconds, completed: previous.near_end() })
    }
}

#[cfg(test)]
#[path = "../tests/netease_listening_tests.rs"]
mod tests;
