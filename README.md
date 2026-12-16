# Ferrosphere

**Run the original iTunes Magnetosphere visualizer on Linux.** Play music in any app and watch it drive the particles, gravity and camera from iTunes 12.6.5.

![Ferrosphere running Magnetosphere in mode 18, with pink particle trails around two dark spheres against a red and teal nebula](docs/ferrosphere.png)

*Try the scene above with `./run --demo --mode 18`.*

Ferrosphere is a small Rust compatibility shim for x86-64 Linux. It captures your audio output through PipeWire, reads track information and cover art over MPRIS, and opens an SDL3 window for the original OpenGL renderer. No macOS installation, VM, Wine, Darling or Rosemary is needed.

The repository contains only the host. On first launch, Ferrosphere downloads Apple's Intel iTunes installer (about 301 MiB), verifies it and extracts a single 1.52 MiB component. That component runs as native code in the Ferrosphere process. You can also [use a local copy](#the-apple-component).

## Quick start

Use a terminal in your desktop session with Rust 1.92 or newer and Cargo. On Arch Linux or CachyOS, install the remaining dependencies and start Ferrosphere with the following commands.

```sh
sudo pacman -S --needed git base-devel clang pkgconf sdl3 libpipewire glib2 pango cairo libc++ curl 7zip libarchive
git clone https://github.com/p4block/ferrosphere.git
cd ferrosphere
./run
```

You also need an x86-64 CPU with SSE4.1, a desktop OpenGL 3.3 core driver and a running PipeWire session with an audio session manager such as WirePlumber. On other distributions install the corresponding development packages, including SDL 3.2 or newer, libclang, PipeWire 0.3.65 or newer, and PangoCairo. SDL can use Wayland or X11.

`./run` builds a release binary when needed. For a manual build use `cargo build --release --locked` and run `target/release/ferrosphere`. The Rust build needs no Apple files.

| Command | What it does |
| --- | --- |
| `./run` | Visualize the default output and show each new track for eight seconds |
| `./run -f --mode 18 --seed 28` | Start fullscreen in a mode with dark spheres and radiating trails. Music changes the colors and motion |
| `./run --info` | Keep the track display visible |
| `./run --probe` | Print the active player, artwork source and peak level over three seconds, without loading Apple code |
| `./run --player firefox` | Use Firefox metadata while still listening to the whole output |
| `./run --target NAME` | Monitor a specific output by PipeWire `node.name` or `object.serial` |
| `./run --demo` | Use a built-in test rhythm without playing sound or connecting to PipeWire or D-Bus |
| `./run --stats` | Show the measured frame rate with the default 60 FPS cap |
| `./run --fps 144` | Raise the frame rate cap to 144 FPS |
| `./run --fps display` | Follow the current monitor's refresh rate |
| `./run --help` | List all options |

## Frame rate

Windowed and fullscreen playback default to **60 FPS**. This keeps Magnetosphere's original pacing on high-refresh monitors. Above about 78.43 FPS, [some effects speed up](docs/engine.md#frame-timing). Press `F` to see the measured frame rate.

Use `--fps` with a number to set a different cap, or `--fps display` to follow the monitor as you move the window or change display modes. The display setting falls back to 60 FPS if SDL cannot report a refresh rate.

## Controls

| Key | Action |
| --- | --- |
| `M` | Next mode, cycling through 20 |
| `P` | Pick a random color palette from 100 choices |
| `C` | Toggle automatic mode changes on track changes |
| `N` | Show or hide the nebula |
| `E` | Switch between long-lived and short-lived nebula clouds |
| `L` / `X` | Lock the camera / freeze motion |
| `A` / `S` | Request 100 more / fewer particles |
| `+` / `-` / `R` | Increase / decrease / reset audio sensitivity |
| `I` or `T` | Hide the current track display or pin it on screen |
| `F` | Toggle the frame rate |
| `?` or `H` | Toggle the shortcut guide |
| `F11`, Enter or double-click | Toggle fullscreen |
| Esc or `Q` | Quit |

Try `./run --demo --mode 1 --seed 1` and press `E`. Give the existing clouds time to fade, then try `N`. You can also send the keys at startup with `--keys e` or `--keys n`. See [inside Magnetosphere](docs/engine.md#inside-magnetosphere) for what the engine does with these keys and with the music.

## The Apple component

The host looks for `VisualizerService` under `$XDG_CACHE_HOME/ferrosphere/12.6.5/`, normally `~/.cache/ferrosphere/12.6.5/`. Override the parent directory with `FERROSPHERE_CACHE_DIR`. If a checkout already contains `.cache/ferrosphere/12.6.5/VisualizerService`, `./run` uses that local cache unless you set the override.

If the service is absent, the host uses curl to fetch [iTunes 12.6.5 from Apple](https://secure-appldnld.apple.com/itunes12/091-87821-20180912-69177170-B085-11E8-B6AB-C1D03409AD2A/iTunes12.6.5.dmg) once, about 301 MiB. It checks the SHA-256 digest, streams the package through `7z` and `bsdtar`, verifies the extracted component and caches only that 1.52 MiB file. It never mounts the disk image or runs the installer. Every load checks the service digest, including explicitly supplied files.

```sh
./run --prepare                                  # Fetch or verify, then exit
./run --offline --dmg /path/to/iTunes12.6.5.dmg  # Extract a local installer
./run --offline --service /path/to/VisualizerService
./run --offline                                  # Require a cache hit
```

Only the pinned Intel build is supported. If an existing cache entry fails verification, the app exits. Use the correct `--dmg` to replace it. The download link may change or disappear.

## Audio and track information

The capture stream monitors the speaker output. It does not open a microphone or change playback volume. `--gain 1.5` boosts the samples sent to the visualizer. If `--probe` shows zero while music plays, check the selected output with `wpctl status` and use `wpctl inspect ID` to find its `node.name`. A numeric node ID is different from the object serial.

An [MPRIS](https://specifications.freedesktop.org/mpris/latest/Player_Interface.html) player can supply a title, artist, album, art and playback position. The host prefers a playing instance and keeps the previous one when multiple players are active. It only reads player state. Use `--no-mpris` to disable it. Audio visualization still works with players that provide no metadata.

Local `file://` covers, including browser-cached YouTube thumbnails, work by default. Artwork keeps its aspect ratio. `--online-art` allows HTTPS cover downloads and, if a browser supplies a recognized YouTube link without artwork, a thumbnail request using the video ID. These requests go directly to the image host. `--offline` disables these downloads and the Apple download. It does not control Cargo if a build is needed.

## Offscreen rendering

```sh
./run --demo --headless --frames 240 --screenshot frame.png
ffmpeg -v error -i song.flac -f f32le -ac 2 -ar 44100 - |
    ./run --pcm - --headless --frames 240 --title "Example" --screenshot frame.png
```

`--pcm` accepts little-endian interleaved stereo float32 at 44,100 Hz. Headless file and demo rendering run as fast as possible. `--fps` sets the output timebase, which defaults to 60 FPS regardless of your monitor. Live capture follows real time. Headless output defaults to 180 frames unless `--frames` is specified. The screenshot is taken on the final requested frame.

To encode ten seconds of silent video from the demo signal, use the same size and frame rate on both sides of the pipe.

```sh
./run --demo --headless --width 960 --height 540 --fps 60 --frames 600 --rgb |
    ffmpeg -f rawvideo -pixel_format rgb24 -video_size 960x540 -framerate 60 -i - \
        -c:v libx264 -pix_fmt yuv420p demo.mp4
```

## How it works

The [engine walkthrough](docs/engine.md) follows one frame from PipeWire to OpenGL. It covers the Mach-O loader, the particle simulator, music analysis, keyboard controls and tests. The original [Magnetosphere](https://roberthodgin.com/project/magnetosphere) was created by Robert Hodgin and The Barbarian Group.

## License and distribution

Copyright © 2026 Ferrosphere contributors. The original host code and documentation are available under the [WTFPL, version 2](LICENSE), without warranty to the extent permitted by law.

This is an independent project. Apple software, artwork, third-party media and dependencies retain their own licenses. Use a copy of the Apple software you are entitled to use. Keep the installer, extracted service, analysis files, artwork and runtime caches out of source distributions.
