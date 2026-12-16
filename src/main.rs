#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
compile_error!("This host needs x86-64 Linux and the Intel iTunes 12.6.5 service.");

mod apple;
mod assets;
mod audio;
mod display;
mod mpris;
mod overlay;
#[cfg(test)]
mod smoke;
mod timing;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use display::Action;
use mpris::{Playback, Track};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use timing::{FrameClock, FrameRate};

#[derive(Parser)]
#[command(
    version,
    about,
    after_help = "Press ? for controls, M to change mode, P for a new palette, F11 for fullscreen and Esc to exit."
)]
struct Opt {
    /// Start fullscreen
    #[arg(long, short = 'f', conflicts_with = "headless")]
    fullscreen: bool,
    /// Initial width, in window units or offscreen pixels
    #[arg(long, default_value_t = 1280, value_parser = clap::value_parser!(i32).range(128..=8192))]
    width: i32,
    /// Initial height
    #[arg(long, default_value_t = 720, value_parser = clap::value_parser!(i32).range(96..=8192))]
    height: i32,
    /// Set an FPS cap or use "display" to follow the monitor's refresh rate
    #[arg(long, default_value = "60", value_name = "RATE")]
    fps: FrameRate,
    /// Start in a particular Magnetosphere mode (1–20)
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=20))]
    mode: u32,
    /// Seed for the visualizer's random number generator
    #[arg(long, default_value_t = 1)]
    seed: u32,
    /// Send native keys at startup, e.g. --keys ppn
    #[arg(long, default_value = "")]
    keys: String,
    /// Capture this PipeWire output by node.name or object.serial
    #[arg(long, conflicts_with_all = ["demo", "pcm"])]
    target: Option<String>,
    /// Scale the incoming samples without changing speaker volume
    #[arg(long, default_value_t = 1.)]
    gain: f32,
    /// Limit MPRIS to a player, such as spotify or vlc
    #[arg(long, conflicts_with_all = ["no_mpris", "demo", "pcm"])]
    player: Option<String>,
    /// Ignore MPRIS metadata
    #[arg(long)]
    no_mpris: bool,
    /// Keep the track display visible
    #[arg(long)]
    info: bool,
    /// Fetch HTTPS art or a YouTube thumbnail (local covers work by default)
    #[arg(long, conflicts_with = "offline")]
    online_art: bool,
    /// Show keyboard controls on startup
    #[arg(long)]
    guide: bool,
    /// Show measured frame rate
    #[arg(long)]
    stats: bool,
    /// Check PipeWire and MPRIS for three seconds without opening a window
    #[arg(long, conflicts_with_all = ["demo", "pcm", "prepare"])]
    probe: bool,
    /// Drive the engine with a built-in rhythm, without playing any sound
    #[arg(long, conflicts_with = "pcm")]
    demo: bool,
    /// Read interleaved stereo f32le at 44100 Hz from FILE or - for stdin
    #[arg(long, value_name = "FILE")]
    pcm: Option<PathBuf>,
    /// Title for PCM or demo input
    #[arg(long)]
    title: Option<String>,
    /// Artist for PCM or demo input
    #[arg(long, requires = "title", default_value = "")]
    artist: String,
    /// Album for PCM or demo input
    #[arg(long, requires = "title", default_value = "")]
    album: String,
    /// Local cover image for PCM or demo input
    #[arg(long, requires = "title")]
    cover: Option<PathBuf>,
    /// Render offscreen. With --demo or --pcm, run as fast as possible
    #[arg(long)]
    headless: bool,
    /// Stop after N frames (default 180 for headless or screenshot)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    frames: Option<u64>,
    /// Save a PNG of the requested final frame
    #[arg(long, value_name = "PATH")]
    screenshot: Option<PathBuf>,
    /// Write every frame to stdout as packed RGB24 (for FFmpeg)
    #[arg(long, requires = "headless")]
    rgb: bool,
    /// Verify or download the service, then exit without opening a window
    #[arg(long)]
    prepare: bool,
    /// Never download the installer
    #[arg(long)]
    offline: bool,
    /// Extract and cache the service from a local iTunes12.6.5.dmg
    #[arg(long, value_name = "FILE", conflicts_with = "service")]
    dmg: Option<PathBuf>,
    /// Use a local copy of the exact 12.6.5 VisualizerService
    #[arg(long, value_name = "FILE")]
    service: Option<PathBuf>,
}

fn main() -> Result<()> {
    let opts = Opt::parse();
    ensure!(
        opts.keys
            .bytes()
            .all(|b| apple::KEYS.contains(&b.to_ascii_lowercase())),
        "supported startup keys are {}",
        String::from_utf8_lossy(apple::KEYS)
    );
    ensure!(
        opts.title.is_none() || opts.demo || opts.pcm.is_some(),
        "--title requires --pcm or --demo"
    );
    if opts.probe {
        return probe(&opts);
    }
    let service = assets::obtain(opts.service.as_deref(), opts.dmg.as_deref(), opts.offline)?;
    if opts.prepare {
        eprintln!("Verified iTunes 12.6.5 VisualizerService.");
        return Ok(());
    }
    run(opts, &service)
}

fn watch(opts: &Opt) -> Result<Option<mpris::Watcher>> {
    if opts.no_mpris || opts.pcm.is_some() || opts.demo {
        return Ok(None);
    }
    Ok(Some(mpris::Watcher::start(opts.player.clone())?))
}

fn peak(data: &apple::RenderData) -> u8 {
    data.waveform
        .iter()
        .flatten()
        .map(|b| b.abs_diff(128))
        .max()
        .unwrap_or(0)
}

fn probe(opts: &Opt) -> Result<()> {
    let watcher = watch(opts)?;
    let mut audio = audio::Audio::new(opts.target.clone(), false, None, opts.gain)?;
    let mut data = apple::RenderData::default();
    let mut playback = None;
    let mut level = 0;
    for _ in 0..150 {
        // The PipeWire monitor drains its own queue, with no file samples.
        audio.next(0..0, &mut data)?;
        level = level.max(peak(&data));
        if let Some(update) = watcher.as_ref().and_then(mpris::Watcher::poll) {
            playback = update;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Some(p) = playback {
        let t = &p.track;
        eprintln!(
            "MPRIS · {} · {} · {} — {} · {} ms",
            t.player,
            if p.playing { "playing" } else { "paused" },
            t.artist,
            t.title,
            p.position()
        );
        let art = if t.art.starts_with("file://") {
            "local"
        } else if t.art.starts_with("https://") {
            if opts.online_art {
                "HTTPS enabled"
            } else {
                "HTTPS available with --online-art"
            }
        } else if t.art.is_empty() {
            "none"
        } else {
            "unsupported URL"
        };
        eprintln!("Artwork · {art}");
    } else if watcher.is_some() {
        eprintln!("No active MPRIS player.");
    }
    eprintln!("PipeWire peak · {level}/127");
    if level == 0 {
        eprintln!("No audible signal. Try playing music or choosing an output with --target.");
    }
    Ok(())
}

fn run(opts: Opt, service: &assets::Service) -> Result<()> {
    let live = !opts.demo && opts.pcm.is_none();
    let paced = live || !opts.headless;
    let limit = opts
        .frames
        .or_else(|| (opts.headless || opts.screenshot.is_some()).then_some(180));
    let watcher = watch(&opts)?;
    let mut audio = audio::Audio::new(opts.target, opts.demo, opts.pcm.as_deref(), opts.gain)?;
    let mut display =
        display::Display::new(opts.width, opts.height, opts.headless, opts.fullscreen)?;
    let refresh = if opts.headless {
        None
    } else {
        display.refresh_rate()
    };
    let hz = opts.fps.target(refresh);
    let mut clock = FrameClock::new(hz);
    let mut interval = clock.interval();
    let (mut width, mut height) = display.size()?;
    ensure!(width > 0 && height > 0, "invalid drawable dimensions");
    let mut engine = apple::Engine::new(service, width, height, opts.seed)?;
    let mut overlay = overlay::Overlay::new(opts.online_art, opts.info, opts.guide, opts.stats)?;
    let manual = opts.title.map(|title| Track {
        title,
        artist: opts.artist,
        album: opts.album,
        ..Default::default()
    });
    let mut playback: Option<Playback> = None;
    let mut data = apple::RenderData::default();
    let mut frame = 0u64;
    let mut time = 0.;
    let mut last_signal = None;
    let mut max_peak = 0;
    let start = Instant::now();
    let live_offset = interval.as_secs_f64();
    let mut deadline = start;
    let mut stdout = std::io::stdout().lock();
    if !opts.headless {
        eprintln!(
            "Ferrosphere · {hz:.3} FPS target · ? for controls · F11 for fullscreen · Esc to quit"
        );
    }

    'render: loop {
        while let Some(action) = display.action() {
            match action {
                Action::Quit => break 'render,
                Action::Fullscreen => display.toggle_fullscreen()?,
                Action::DisplayChanged => {
                    if !opts.headless {
                        let hz = opts.fps.target(display.refresh_rate());
                        if clock.set_rate(hz) {
                            interval = clock.interval();
                            deadline = Instant::now();
                            eprintln!("Display changed · {hz:.3} FPS target");
                        }
                    }
                }
                Action::Native(key) => engine.key(key),
                Action::Help => overlay.toggle_help(),
                Action::Info => overlay.toggle_info(time),
                Action::Stats => overlay.toggle_stats(),
            }
        }
        let size = display.size()?;
        if display.minimized() || size.0 <= 0 || size.1 <= 0 {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if size != (width, height) {
            (width, height) = size;
            engine.reshape(width, height);
        }
        let (source_time, samples) = clock.tick();
        if !audio.next(samples, &mut data)? {
            break;
        }
        let level = peak(&data);
        max_peak = max_peak.max(level);
        if level > 0 {
            last_signal = Some(Instant::now());
        }
        if let Some(update) = watcher.as_ref().and_then(mpris::Watcher::poll) {
            playback = update;
        }
        let track = playback.as_ref().map(|p| &p.track).or(manual.as_ref());
        // A paused MPRIS player shouldn't freeze audio from another app.
        let playing = playback.as_ref().is_none_or(|p| p.playing)
            || last_signal.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        if frame == 0 {
            engine.playback(true, track);
            for _ in 1..opts.mode {
                engine.key(b'm');
            }
            for key in opts.keys.bytes() {
                engine.key(key.to_ascii_lowercase());
            }
        }
        engine.playback(playing, track);
        time = if live {
            start.elapsed().as_secs_f64() + live_offset
        } else {
            source_time
        };
        let position = playback
            .as_ref()
            .map_or_else(|| (time * 1000.) as u32, Playback::position);
        engine.draw(time, position, &data);
        overlay.update(track, time, opts.cover.as_deref())?;
        overlay.draw(width, height, time)?;
        frame += 1;
        let last = limit == Some(frame);
        if opts.rgb || (last && opts.screenshot.is_some()) {
            let pixels = display.read_rgb(width, height);
            if opts.rgb {
                stdout.write_all(&pixels)?;
            }
            if last && let Some(path) = &opts.screenshot {
                display::save(path, width, height, &pixels)
                    .with_context(|| format!("saving {}", path.display()))?;
            }
        }
        let error = unsafe { gl::GetError() };
        ensure!(
            error == gl::NO_ERROR,
            "OpenGL error {error:#x} on frame {frame}"
        );
        display.swap()?;
        if last {
            break;
        }
        if paced {
            deadline += interval;
            let now = Instant::now();
            if deadline > now {
                std::thread::sleep(deadline - now);
            } else if now > deadline + interval {
                deadline = now;
            }
        }
    }
    if opts.rgb {
        stdout.flush()?;
    }
    eprintln!(
        "Rendered {frame} frames in {:.2}s · peak {max_peak}/127",
        start.elapsed().as_secs_f64()
    );
    ensure!(
        opts.screenshot.is_none() || limit == Some(frame),
        "playback ended before the requested frame. Try a smaller --frames value"
    );
    Ok(())
}
