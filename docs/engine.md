# How Ferrosphere runs Magnetosphere on Linux

The visualizer is [Magnetosphere](https://roberthodgin.com/project/magnetosphere), using the version inside the Intel iTunes 12.6.5 installer. It runs in the same process as the Rust host. The engine supplies the particle simulation, camera, textures, palettes, shaders, and 20 visual modes. Rust supplies Linux I/O, audio analysis, a clock, the graphics context, a small set of platform functions and the overlay.

## Following a frame

1. [`Display::new`](../src/display.rs) opens an SDL3 window and makes a desktop OpenGL context current. The same renderer can draw offscreen.
2. [`Engine::new`](../src/apple/mod.rs) loads the verified Intel executable, initializes particle storage and asks `Magnetosphere::CreateVisualizer` for OpenGL. Many C++ names survived in the executable. That made it possible to find the factory with LLVM tools and trace the call sequence in Ghidra.
3. [`Spectrum::analyze`](../src/audio/mod.rs) converts the latest stereo samples to the format iTunes sent to visualizers. [`Engine::draw`](../src/apple/mod.rs) advances the clock, calls `Visualizer::Pulse` with the audio and track position, updates the engine's timing and calls `Draw`.
4. [`Overlay::draw`](../src/overlay/mod.rs) composites the track, help or frame rate. [The main loop](../src/main.rs) can read the finished pixels for a PNG or RGB stream before SDL swaps the buffers.

## Which Apple files are needed?

| File | Bytes | SHA-256 |
| --- | ---: | --- |
| `iTunes12.6.5.dmg` | 315,834,030 | `7404f9b766075f45f8441cd0657f51ac227249cf205281212618dffa371c50f0` |
| `VisualizerService` | 1,591,968 | `e720694615a4d684c19bb424e7f8ad8ce07254333e72b8dc37104dc6deb918e0` |

The only runtime file is the second row. The installer contains `iTunes/Install iTunes.pkg`. Its `iTunesX.pkg/Payload` contains `./Applications/iTunes.app/Contents/XPCServices/VisualizerService.xpc/Contents/MacOS/VisualizerService`. See [assets.rs](../src/assets.rs) for extraction and verification.

The SHA-256 check binds the implementation to the exact image inspected. A different iTunes version can have a different layout, calling convention or set of imports. Do not update the hash alone. There is no process isolation around the native component.

## How much macOS?

Running `llvm-otool -L` on the service identifies 16 dependencies. The Mac executable includes several renderer and UI paths. Both Metal and MetalKit are weak imports in this build. The host chooses the desktop OpenGL path when it creates the visualizer.

| Mach-O dependency | Handling on Linux |
| --- | --- |
| OpenGL | SDL3 resolves desktop GL entry points from the active driver |
| GLKit | Eleven matrix stack operations implemented in Rust with glam |
| libSystem.B | Linux libc and libm, host clock, random numbers and synchronous dispatch of particle jobs |
| libc++.1 | Linux LLVM `libc++.so.1` for allocation, guards and strings |
| CoreFoundation | Borrowed render data, opaque track records and lifetime management for matrix stacks |
| libobjc.A, CoreGraphics | Minimal empty results for Mac cover-art and help callbacks. Pango and Cairo draw the Linux overlay |
| ViewBridge, QuartzCore, Metal, MetalKit, Foundation, AppKit, CoreServices, CoreText, ImageIO | The selected renderer does not require these frameworks |

To inspect the local copy with LLVM tools, set `svc` to the file in the cache.

```sh
llvm-otool -L "$svc"
llvm-otool -l "$svc" | grep -A 4 LC_LOAD_WEAK_DYLIB
llvm-nm --demangle "$svc" | grep -E 'CreateVisualizer|PlaybackStarted|MagnetosphereVisualizer::Draw'
```

## The native boundary

[image.rs](../src/apple/image.rs) maps the pinned image into anonymous memory and relocates its 6,691 data pointers. It resolves the required imports before making executable pages read-only and executable, constant pages read-only and data pages writable. [platform.rs](../src/apple/platform.rs) provides the platform functions. The particle jobs finish before the engine continues, so the host can run them serially on the GL thread. The app does not start the service's Cocoa or XPC entry point.

[apple/mod.rs](../src/apple/mod.rs) uses Intel-compatible argument and return layouts for the selected functions. The following offsets are relative to the image base, `0x100000000` in the original executable.

| Offset | Purpose |
| --- | --- |
| `0x48bae` | Particle storage initializer |
| `0x5d7fe` | Platform clock setup |
| `0x5c8d6` | `Magnetosphere::CreateVisualizer` with renderer hint 1 |
| `0x50f5a`, `0x50faa`, `0x50fe2` | Playback start, track change and stop |
| `0x51082` | `Visualizer::Pulse` with the current audio, pulse counter and position |
| `0x50bd4`, `0x599be` | Update timing and draw the frame |
| `0x50df2`, `0x59c00` | Resize and process supported native keys |
| `0x58906` | Destroy the visualizer before unmapping its image |

Two details made a large difference during development.

* **The missing initializer.** Calling the factory directly skips the work the Mac loader normally does before startup. Particle loops advance a pointer by a global stride. It was still zero at the first launch. The second entry in `__mod_init_func` computes a shift of 12 from 2,096 and sets the stride to `1 << 12`, or 4,096 bytes. Calling just that initializer lets the loops reach the next particle and leaves the Cocoa and Classic startup routines alone.
* **Four jobs, one thread.** Apple submits four particle jobs using `dispatch_apply`. The caller expects all four to finish before it resumes. The small `apply` function in [platform.rs](../src/apple/platform.rs) reads the callback from the Apple block and invokes it once for each index on the render thread. The engine still does the particle math.

## Frame timing

The host asks SDL for the [display containing the window](https://wiki.libsdl.org/SDL3/SDL_GetDisplayForWindow) and its [current mode](https://wiki.libsdl.org/SDL3/SDL_GetCurrentDisplayMode). It uses the [refresh rate fraction](https://wiki.libsdl.org/SDL3/SDL_DisplayMode) when available. SDL handles VSync and the host limits the rate with a monotonic timer. For file and demo input, [FrameClock](../src/timing.rs) tracks elapsed time and sample boundaries across rate changes. PipeWire capture uses real elapsed time.

Magnetosphere draws on each call. Its `Visualizer::UpdateTimesAndFrameRates` routine at `0x50bd4` calculates a simulation step of `clamp(40 × elapsed_seconds, 0.51, 1.49)`. At a steady 60 FPS this gives about 0.667. The step reaches its lower bound at `40 / 0.51 ≈ 78.43` FPS. At 120 FPS, effects proportional to that step advance 1.53 times as far per second as at 60 FPS. At 240 FPS the ratio is 3.06. Other effects use elapsed time or count updates directly.

The host leaves the native step intact and caps playback at 60 FPS by default. An experiment supplying smaller steps at 240 FPS caused particle trails to bunch together in some modes. Use `--fps display` or a higher numeric cap to render more native frames without interpolation.

## Audio

PipeWire captures the output monitor as interleaved stereo float32 at 44,100 Hz. The capture callback writes to a bounded queue. Drawing consumes the latest 512 samples per channel. If input stops, the host clears the window after 125 ms.

Set `stream.capture.sink=true` to select the output. Setting `stream.monitor=true` as well can select a peak resampler. In the 48 kHz test graph that removed the sign from both channels and doubled the measured tone frequencies. The integration test found peaks at bins 10 and 22 where it expected 5 and 11. A simple volume meter would have missed that.

Each pulse uses a 2,050-byte buffer. The waveform count byte is followed by two 512-byte waveforms. The spectrum count byte and two 512-byte spectra follow. Samples use unsigned silence at 128. For the spectrum the host takes an unwindowed 512-point transform of each channel scaled by 32,767. For bins 1 through 255 it truncates `abs(FFT[k]) * sqrt(k) / 8192` and saturates to an unsigned byte. It omits DC, stores Nyquist separately and zeroes the unused half. Apple documents the [real FFT scaling convention](https://developer.apple.com/library/archive/documentation/Performance/Conceptual/vDSP_Programming_Guide/UsingFourierTransforms/UsingFourierTransforms.html) used by vDSP.

## Inside Magnetosphere

### Why two beats can look different

`Sounds::UpdateForTimeDelta` averages the left and right spectra, subtracts the lowest value across 256 bins and adjusts the sensitivity using a rolling 256-update average. A sudden rise above three times a separate, decaying reference level requests a random camera rotation. That branch also has a 10% chance of refreshing the background and gravity colors.

Six frequency bands track their own peaks and 128-update averages. Their widths are 8, 8, 16, 32, 64 and 128 spectrum bins, from low to high. For a band to fire again it has to exceed its threshold and more than a second must have passed since its previous trigger. Other reactions, including the overall level response above, can happen in the meantime.

The two lowest bands each have a one-in-five chance on a trigger to request a new count of gravity centers between one and six. The third band can change camera rotation and colors. `Sounds::Trigger` makes these choices in the original executable. The seed, recent musical history and current mode all matter. `ModeMgr::NextMode` also rolls several random choices when you switch modes.

One way to check which part of the audio the engine uses is to invert the polarity of both channels. That changes the waveform while preserving the magnitude spectrum. In a separate experiment with a two-second stereo signal, mode 1, seed 1 and 320 × 180 pixels at 60 fps, the original and inverted inputs produced 120 identical RGB frames on llvmpipe. Substituting silence changed all 120. That result supports the spectrum-based explanation for this scene.

Some useful landmarks in this build are `Sounds::Sounds` at `0x5b966`, `Sounds::UpdateForTimeDelta` at `0x5b0a4`, the band peak check at `0x5bafe`, `Sounds::Trigger` at `0x5bc14` and `ModeMgr::NextMode` at `0x5c720`.

### The two nebula keys

`N` changes whether the engine draws the clouds. `E` changes the simulation. The native key handler calls a toggle at `0x52b2a`. When a cloud is created, the routine at `0x52e46` reads that flag and assigns a lifetime of 150 or 50 updates. The setting also affects motion and the probability of spawning a cloud. The update routine at `0x52c82` ages existing clouds until they expire. Changing this setting can affect later random choices elsewhere in the scene.

To compare the same point in the demo, run these from the project root.

```sh
for keys in '' e n en ee; do
    ./run --demo --headless --mode 1 --seed 1 --width 530 --height 298 \
        --frames 200 --keys "$keys" --screenshot "clouds$keys.png"
done
```

In one comparison with Mesa llvmpipe the default and `ee` runs produced identical RGB streams across all 200 frames. The `e` and `n` runs each produced a different result. In some other scenes the clouds are barely visible or absent. A fixed seed makes it easier to compare scenes, though individual pixels can vary between runs.

### Names worth looking up

`Particle::UpdateMoveHistoryVector`, `Particle::AdvanceNoiseVector`, `GravityControl::RepelAllGravities` and `GravityControl::MakeSureOneGravityIsLight` are names from the binary. It also contains waveform effects named `UberDrunkenSparkleFunctor`, `HeartoftheBeastFunctor` and `SparklingTableWaterFunctor`. Those are part of the service's other visualizer code. There is no evidence that you can select them as extra Magnetosphere modes.

## Metadata and UI

A worker queries the session bus every 500 ms. MPRIS supplies playback state, position, rate, track ID, name, artists, album, duration and artwork when available. The engine receives a stable opaque track reference, playback events and the position in milliseconds. It uses track changes to advance modes when cycling is enabled. The Linux overlay reads the actual strings and artwork. It redraws them to a cached texture and restores the OpenGL state after compositing.

## Testing

GitHub Actions builds the release binary with Rust 1.92 and runs the host and virtual PipeWire tests on Linux. The renderer test stays local because it requires a copy of the Apple component.

Dependabot checks direct and transitive Cargo dependencies monthly. It groups updates that fit the existing version requirements into one pull request and keeps at most one version update open. A separate workflow squash-merges a Dependabot PR only when CI passes for its current commit and the only change is to `Cargo.lock`. Changes to the version requirements in `Cargo.toml` need manual review.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked graph_receives_audio -- --ignored
./run --prepare
cargo test --locked --release renders_magnetosphere -- --ignored
```

The 16 default tests run without an Apple component or a desktop music player. The two integration tests require local resources and run only when requested.

| Tests | What would break the test |
| --- | --- |
| [Component verification](../src/assets.rs) (1) | Accepting a file of the right size with the wrong digest |
| [Audio conversion](../src/audio/mod.rs) (3) | Crosstalk, wrong scaling, an incorrect silence byte, DC leakage, a misplaced Nyquist bin or mishandling NaN and clipping. A cosine at bin 9 with amplitude 0.05 must produce exactly 153 in spectrum byte 8 |
| [Buffer handling](../src/audio/capture.rs) (1) | Reading padding as samples, ignoring a starting offset or dropping frames at a buffer wrap |
| [Frame timing](../src/timing.rs) (4) | Losing the default 60 FPS cap, rejecting explicit rates, consuming the wrong samples or jumping in time when switching displays |
| [MPRIS](../src/mpris.rs) (3) | Selecting the wrong player name, overriding a supplied cover with a YouTube fallback or failing to read properties from a GDBus peer over pipes |
| [Artwork](../src/overlay/art.rs) and [labels](../src/overlay/labels.rs) (4) | Fetching remote art by default, decoding a PNG incorrectly, losing long Unicode titles or distorting wide, portrait or square covers |
| [`graph_receives_audio`](../src/audio/capture.rs) (opt-in) | Swapping channels, shifting peaks away from bins 5 and 11 or changing their levels outside the expected range after a 44.1 → 48 → 44.1 kHz round trip |
| [`renders_magnetosphere`](../src/smoke.rs) (opt-in) | A GL error, an invisible overlay, leaked graphics state, missing bright or dark pixels, or a repeated demo frame at 240 FPS |

The PipeWire test uses [a private graph](../tests/pipewire.conf) with a virtual output and separate left and right tones. It requires Unix sockets and PipeWire modules. No physical audio device is used.

The renderer test only reads a verified local service. Set `FERROSPHERE_TEST_SERVICE` to its path if it is outside the standard cache, including when using the launcher's checkout-local cache. On a headless Mesa system, `EGL_PLATFORM=surfaceless` can help select a suitable driver.

The test plays 180 frames at 60 FPS with a resize, pause and track change. It checks that the overlay draws visible pixels and restores the GL bindings, viewport, blending and pixel unpack settings on each frame. Comparing state within a single frame avoids relying on two runs of the native simulation taking the same random branches. It then exercises native keys and 20 mode advances. Finally, it renders 60 frames at a 240 FPS timebase with the overlay disabled and compares adjacent RGB frames. This tests that the engine produces fresh images. It cannot establish pixel parity with iTunes on a Mac.

For a live check, play music and run `./run --probe` followed by `./run --info`. A missing MPRIS player affects the title display only.
