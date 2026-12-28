//! Takes the voice of the computer out of what the microphone hears, so that the user can talk
//! over it. The echo canceller of macOS leaves out most of the user too, and lowers the sound of
//! every other app: this one, from WebRTC, only knows what the call plays.
use sonora::config::{EchoCanceller, HighPassFilter};
use sonora::{AudioProcessing, Config, StreamConfig};
use std::collections::VecDeque;

/// Both sounds are read by hundredths of a second.
const FRAME: f64 = 0.01;
/// What the microphone hears waits this long at most for what was played then.
const LATE: f64 = 0.4;
/// The canceller learns the room from this many frames of the voice, and leaves scraps until then.
const LEARNING: u32 = 300;
/// What is left counts as the user from this share of the sound that was heard, while it learns
/// and once it knows.
const SCRAPS: (f32, f32) = (0.2, 0.06);
/// The room still gives the voice back for this many frames.
const TAIL: u32 = 30;
/// The user goes on for this many frames after a loud one.
const HOLD: u32 = 25;

pub struct Echo {
    own: AudioProcessing,
    played: Sound,
    heard: Sound,
    gate: Gate,
}

/// Leaves out the scraps of the voice, which the recogniser takes for words.
#[derive(Default)]
struct Gate {
    /// How many frames of the voice were heard.
    learned: u32,
    /// Frames left until the room is silent, and until the user is.
    tail: u32,
    open: u32,
    /// The level of what was heard, quick to rise, and of what is left of it.
    before: f32,
    after: f32,
}

impl Gate {
    fn lets(&mut self, played: &[f32], heard: &[f32], clean: &[f32]) -> bool {
        self.before = level(heard).max(self.before * 0.97);
        self.after += (level(clean) - self.after) * 0.15;
        self.tail = self.tail.saturating_sub(1);
        self.open = self.open.saturating_sub(1);
        if level(played) > 0.003 {
            self.tail = TAIL;
            self.learned += 1;
        }
        let share = if self.learned < LEARNING { SCRAPS.0 } else { SCRAPS.1 };
        if self.tail == 0 || self.after > self.before * share {
            self.open = HOLD;
        }
        self.open > 0
    }
}

fn level(samples: &[f32]) -> f32 {
    (samples.iter().map(|own| own * own).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

/// Samples in a row, with the time of the first.
struct Sound {
    rate: f64,
    from: f64,
    samples: VecDeque<f32>,
}

impl Sound {
    fn new(rate: f64) -> Self {
        Self { rate, from: 0.0, samples: VecDeque::new() }
    }

    fn end(&self) -> f64 {
        self.from + self.samples.len() as f64 / self.rate
    }

    fn add(&mut self, samples: &[f32], at: f64) {
        // A jump in time starts again, but not the jitter of a clock.
        if self.samples.is_empty() || (at - self.end()).abs() > 0.05 {
            self.samples.clear();
            self.from = at;
        }
        self.samples.extend(samples);
    }

    fn drop_first(&mut self, count: usize) {
        let count = count.min(self.samples.len());
        self.samples.drain(..count);
        self.from += count as f64 / self.rate;
    }

    fn frame(&self) -> usize {
        (self.rate * FRAME) as usize
    }

    /// The frame that starts at `at`, or silence.
    fn at(&mut self, at: f64) -> Vec<f32> {
        let size = self.frame();
        let skipped = ((at - self.from) * self.rate).round();
        if skipped > 0.0 {
            self.drop_first(skipped as usize);
        }
        if skipped < -(size as f64) || self.samples.len() < size {
            return vec![0.0; size];
        }
        self.samples.range(..size).copied().collect()
    }
}

impl Echo {
    /// The rates of the microphone and of the speakers, which are multiples of 100.
    pub fn new(heard: f64, played: f64) -> Self {
        let config = Config {
            echo_canceller: Some(EchoCanceller::default()),
            high_pass_filter: Some(HighPassFilter::default()),
            ..Config::default()
        };
        let own = AudioProcessing::builder()
            .config(config)
            .capture_config(StreamConfig::new(heard as u32, 1))
            .render_config(StreamConfig::new(played as u32, 1))
            .build();
        Self { own, played: Sound::new(played), heard: Sound::new(heard), gate: Gate::default() }
    }

    pub fn played(&mut self, samples: &[f32], at: f64) {
        self.played.add(samples, at);
        // Nobody listens any more.
        let extra = self.played.samples.len().saturating_sub((self.played.rate * 2.0) as usize);
        self.played.drop_first(extra);
    }

    /// What the microphone heard at `at`, and gives back what is ready without the echo.
    pub fn heard(&mut self, samples: &[f32], at: f64) -> Vec<f32> {
        self.heard.add(samples, at);
        let size = self.heard.frame();
        let mut ready = Vec::new();
        while self.heard.samples.len() >= size {
            let from = self.heard.from;
            if self.played.end() < from + FRAME && self.heard.end() - from < LATE {
                break;
            }
            let played = self.played.at(from);
            let heard: Vec<f32> = self.heard.samples.range(..size).copied().collect();
            self.heard.drop_first(size);
            let mut left = vec![0.0; played.len()];
            let mut clean = vec![0.0; size];
            // A frame that cannot be cleaned is given as it was heard.
            let done = self.own.process_render_f32(&[&played], &mut [&mut left]).is_ok()
                && self.own.process_capture_f32(&[&heard], &mut [&mut clean]).is_ok();
            if !done {
                clean.clone_from(&heard);
            }
            if !self.gate.lets(&played, &heard, &clean) {
                clean.fill(0.0);
            }
            ready.extend(clean);
        }
        ready
    }
}
