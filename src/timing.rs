use crate::audio::RATE;
use std::ops::Range;
use std::str::FromStr;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameRate {
    Display,
    Limit(f64),
}

impl FromStr for FrameRate {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == "display" {
            return Ok(Self::Display);
        }
        // Even at the highest rate each PCM frame must consume a sample.
        if let Ok(hz) = value.parse::<f64>()
            && (15.0..=f64::from(RATE)).contains(&hz)
        {
            return Ok(Self::Limit(hz));
        }
        Err(format!(
            "expected 'display' or a rate between 15 and {RATE} FPS"
        ))
    }
}

impl FrameRate {
    pub fn target(self, refresh: Option<f64>) -> f64 {
        match self {
            Self::Display => refresh.unwrap_or(60.),
            Self::Limit(limit) => refresh.map_or(limit, |hz| hz.min(limit)),
        }
    }
}

/// Demo and PCM timestamps are independent of rendering speed. Start a new
/// segment on a mode change so the new rate applies only to future frames.
pub struct FrameClock {
    hz: f64,
    origin: f64,
    ticks: u64,
    sample: u64,
}

impl FrameClock {
    pub fn new(hz: f64) -> Self {
        Self {
            hz,
            origin: 0.,
            ticks: 0,
            sample: 0,
        }
    }

    pub fn interval(&self) -> Duration {
        Duration::from_secs_f64(1. / self.hz)
    }

    pub fn set_rate(&mut self, hz: f64) -> bool {
        if hz == self.hz {
            return false;
        }
        self.origin += self.ticks as f64 / self.hz;
        self.ticks = 0;
        self.hz = hz;
        true
    }

    pub fn tick(&mut self) -> (f64, Range<u64>) {
        self.ticks += 1;
        let time = self.origin + self.ticks as f64 / self.hz;
        let start = self.sample;
        // Divide after multiplying so fixed integer rates land exactly on
        // sample boundaries, including rates that don't divide 44,100.
        let rate = f64::from(RATE);
        self.sample = (self.origin * rate + self.ticks as f64 * rate / self.hz) as u64;
        (time, start..self.sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Opt;
    use FrameRate::{Display, Limit};
    use clap::Parser;

    #[test]
    fn cli_defaults_to_60_and_accepts_explicit_rates() {
        let default = Opt::try_parse_from(["ferrosphere"]).unwrap().fps;
        assert_eq!(default, Limit(60.));
        assert_eq!(default.target(Some(239.761)), 60.);
        assert_eq!(default.target(None), 60.);

        let parse =
            |value: &str| Opt::try_parse_from(["ferrosphere", "--fps", value]).map(|opts| opts.fps);
        assert_eq!(parse("display").unwrap(), Display);
        for hz in [60., 78.43, 120., 144., 239.761, 240., 360., 480.] {
            assert_eq!(parse(&hz.to_string()).unwrap(), Limit(hz));
        }
        for value in ["", "0", "14", "NaN", "inf", "44101"] {
            assert!(parse(value).is_err());
        }
    }

    #[test]
    fn follows_display_unless_capped() {
        assert_eq!(Display.target(Some(239.761)), 239.761);
        assert_eq!(Limit(60.).target(Some(239.761)), 60.);
        assert_eq!(Limit(240.).target(Some(144.)), 144.);
        assert_eq!(Display.target(None), 60.);
        assert_eq!(Limit(240.).target(None), 240.);
    }

    #[test]
    fn fixed_rates_consume_exact_audio_samples() {
        let rate = u64::from(RATE);
        for fps in [15, 60, 120, 144, 165, 240, 360, 500] {
            let mut clock = FrameClock::new(fps as f64);
            for frame in 0..fps * 10 {
                let (time, samples) = clock.tick();
                assert_eq!(time, (frame + 1) as f64 / fps as f64);
                assert_eq!(samples, frame * rate / fps..(frame + 1) * rate / fps);
            }
        }
    }

    #[test]
    fn moving_between_displays_preserves_time_and_sample_position() {
        let mut clock = FrameClock::new(60.);
        for _ in 0..60 {
            clock.tick();
        }
        assert!(clock.set_rate(239.761));
        let (time, samples) = clock.tick();
        assert_eq!(time, 1. + 1. / 239.761);
        assert_eq!(samples, 44100..44283);
        assert!(!clock.set_rate(239.761));
        assert!(clock.set_rate(144.));
        let (next, samples) = clock.tick();
        assert_eq!(next, time + 1. / 144.);
        assert_eq!(samples.start, 44283);
        assert_eq!(samples.end, (next * 44100.) as u64);
    }
}
