//! The host side of the iTunes visual plug-in audio protocol.
mod capture;
use crate::apple::RenderData;
use anyhow::{Context, Result, ensure};
use std::io::{BufReader, Read};
use std::path::Path;
use std::time::Instant;

pub const RATE: u32 = 44_100;
const N: usize = 512;
type Stereo = [f32; 2];

pub struct Audio {
    source: Source,
    window: Window,
    last_sample: Instant,
    fft: Spectrum,
    gain: f32,
}

enum Source {
    Monitor(capture::Monitor),
    Demo,
    Pcm(BufReader<Box<dyn Read>>),
}

#[derive(Clone)]
struct Window {
    frames: [Stereo; N],
    next: usize,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            frames: [[0.; 2]; N],
            next: 0,
        }
    }
}

impl Window {
    fn push(&mut self, frame: Stereo) {
        self.frames[self.next] = frame;
        self.next = (self.next + 1) % N;
    }
}

impl Audio {
    pub fn new(target: Option<String>, demo: bool, pcm: Option<&Path>, gain: f32) -> Result<Self> {
        ensure!(
            gain.is_finite() && (0.0..=100.0).contains(&gain),
            "gain must be between 0 and 100"
        );
        let source = if let Some(path) = pcm {
            let input: Box<dyn Read> = if path == Path::new("-") {
                Box::new(std::io::stdin())
            } else {
                Box::new(
                    std::fs::File::open(path)
                        .with_context(|| format!("opening {}", path.display()))?,
                )
            };
            Source::Pcm(BufReader::new(input))
        } else if demo {
            Source::Demo
        } else {
            Source::Monitor(capture::Monitor::connect(target)?)
        };
        Ok(Self {
            source,
            window: Window::default(),
            fft: Spectrum::new(),
            last_sample: Instant::now(),
            gain,
        })
    }

    /// The demo and PCM file modes are sample-clocked, so offline renders
    /// produce the same frames independently of GPU speed.
    pub fn next(&mut self, frame: u64, fps: u32, dst: &mut RenderData) -> Result<bool> {
        let start = frame * u64::from(RATE) / u64::from(fps);
        let end = (frame + 1) * u64::from(RATE) / u64::from(fps);
        match &mut self.source {
            Source::Monitor(monitor) => {
                if monitor.read(&mut self.window) {
                    self.last_sample = Instant::now();
                } else if self.last_sample.elapsed().as_millis() > 125 {
                    self.window = Window::default();
                }
            }
            Source::Demo => {
                for n in start.max(end.saturating_sub(N as u64))..end {
                    self.window.push(demo_frame(n));
                }
            }
            Source::Pcm(reader) => {
                let mut sample = [0; 8];
                for n in start..end {
                    if let Err(e) = reader.read_exact(&mut sample) {
                        if e.kind() != std::io::ErrorKind::UnexpectedEof {
                            return Err(e.into());
                        }
                        if n == start {
                            return Ok(false);
                        }
                        break;
                    }
                    self.window.push(stereo(&sample));
                }
            }
        }
        self.fft.analyze(&self.window, self.gain, dst);
        Ok(true)
    }
}

fn stereo(bytes: &[u8]) -> Stereo {
    [
        f32::from_le_bytes(bytes[..4].try_into().unwrap()),
        f32::from_le_bytes(bytes[4..8].try_into().unwrap()),
    ]
}

// A fixed-size radix-2 transform. The visualizer's host passes 512 samples
// without windowing. The real FFT excludes DC and packs Nyquist separately.
struct Spectrum {
    twiddles: [(f32, f32); N / 2],
}

impl Spectrum {
    fn new() -> Self {
        Self {
            twiddles: std::array::from_fn(|i| {
                (-std::f32::consts::TAU * i as f32 / N as f32).sin_cos()
            }),
        }
    }

    fn analyze(&self, window: &Window, gain: f32, data: &mut RenderData) {
        let mut bins = [[0f32; 2]; N];
        for channel in 0..2 {
            for i in 0..N {
                let sample = window.frames[(window.next + i) % N][channel] * gain;
                let sample = if sample.is_finite() {
                    sample.clamp(-1., 1.)
                } else {
                    0.
                };
                data.waveform[channel][i] = (sample * 127.) as i8 as u8 ^ 0x80;
                bins[i.reverse_bits() >> (usize::BITS - N.ilog2())] = [sample * 32767., 0.];
            }
            let mut size = 2;
            while size <= N {
                for group in bins.chunks_exact_mut(size) {
                    let (lo, hi) = group.split_at_mut(size / 2);
                    for i in 0..size / 2 {
                        let (s, c) = self.twiddles[i * (N / size)];
                        let [x, y] = hi[i];
                        let [a, b] = lo[i];
                        let re = x * c - y * s;
                        let im = y * c + x * s;
                        lo[i] = [a + re, b + im];
                        hi[i] = [a - re, b - im];
                    }
                }
                size *= 2;
            }
            // iTunes normalizes vDSP's doubled real FFT by 1/2 for
            // k=1..255, then weights by sqrt(k), shifts 13 and saturates.
            let spectrum = &mut data.spectrum[channel];
            for k in 1..N / 2 {
                let [re, im] = bins[k];
                spectrum[k - 1] = (((re * re + im * im) * k as f32).sqrt() / 8192.) as u8;
            }
            spectrum[N / 2 - 1] = (bins[N / 2][0].abs() * 16. / 8192.) as u8;
            spectrum[N / 2..].fill(0);
        }
    }
}

// A silent-to-the-speakers rhythmic test signal with bass transients,
// staggered stereo plucks and hats. It uses exactly the live analysis path.
fn demo_frame(n: u64) -> Stereo {
    use std::f64::consts::TAU;
    let t = n as f64 / f64::from(RATE);
    let beat = t * 2.;
    let kick = beat.fract() * 0.5;
    let kick =
        ((TAU * 51. * kick + 17. * (1. - (-35. * kick).exp())).sin() * (-14. * kick).exp()) * 0.78;
    let tick = (beat * 2.).fract() * 0.25;
    let mut hash = (n as u32).wrapping_mul(0x9e3779b9);
    hash = (hash ^ (hash >> 16)).wrapping_mul(0x7feb352d);
    let hat = (hash as i32 as f64 / i32::MAX as f64) * (-60. * tick).exp() * 0.14;
    let seq = [110., 164.81, 220., 329.63, 98., 146.83, 196., 293.66];
    let freq = seq[(beat * 2.) as usize % seq.len()];
    let pluck = |pan: f64| {
        let phase = TAU * freq * tick * pan;
        (phase.sin() + 0.22 * (phase * 3.).sin() + 0.12 * (phase * 5.).sin())
            * 0.26
            * (-10. * tick).exp()
    };
    [
        (kick + pluck(1.) + hat) as f32,
        (kick + pluck(1.5) - hat) as f32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channels_waveform_and_bins() {
        let mut input = Window::default();
        for n in 0..N {
            let tone = (std::f32::consts::TAU * n as f32 * 9. / N as f32).cos() * 0.05;
            input.push([tone, 0.]);
        }
        let mut data = RenderData::default();
        Spectrum::new().analyze(&input, 1., &mut data);
        assert_eq!(data.spectrum[0][8], 153); // floor(256 * .05 * 32767 * sqrt(9) / 8192)
        assert_eq!(data.spectrum[0].iter().filter(|&&b| b != 0).count(), 1);
        assert_eq!(data.spectrum[1], [0; N]);
        assert_eq!(data.waveform[0][0], 134);
        assert_eq!(data.waveform[1], [128; N]);
    }
    #[test]
    fn omits_dc_and_packs_nyquist() {
        let mut input = Window::default();
        for n in 0..N {
            input.push([1., if n % 2 == 0 { 0.001 } else { -0.001 }]);
        }
        let mut data = RenderData::default();
        Spectrum::new().analyze(&input, 1., &mut data);
        assert_eq!(data.spectrum[0], [0; N]);
        assert_eq!(data.spectrum[1][255], 32);
        assert_eq!(data.waveform[0][0], 255);
    }
    #[test]
    fn clips_and_ignores_invalid_pcm() {
        let mut input = Window::default();
        input.push([f32::NAN, -2.]);
        let mut data = RenderData::default();
        Spectrum::new().analyze(&input, 1., &mut data);
        assert_eq!(data.waveform[1][511], 1);
        assert_eq!(data.spectrum[0], [0; N]);
        assert_eq!(data.spectrum[1][63], 31);
    }
}
