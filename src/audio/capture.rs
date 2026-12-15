use super::{N, RATE, Stereo, Window, stereo};
use anyhow::{Context, Result, bail, ensure};
use pipewire::{
    self as pw,
    properties::properties,
    spa,
    stream::{StreamFlags, StreamState},
};
use rtrb::{Consumer, Producer, RingBuffer};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::Duration;

/// One PipeWire loop thread, a bounded stereo FIFO and no GL calls in the
/// audio callback. The render thread always consumes the most recent window.
pub(super) struct Monitor {
    rx: Consumer<Stereo>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Monitor {
    pub fn connect(target: Option<String>) -> Result<Self> {
        pw::init();
        let (tx, rx) = RingBuffer::new(16384);
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let (ready, startup) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("pipewire-monitor".into())
            .spawn(move || {
                let tx = Rc::new(RefCell::new(tx));
                let mut first = Some(ready);
                let mut retrying = false;
                while !done.load(Ordering::Relaxed) {
                    let result = run(
                        tx.clone(),
                        target.as_deref(),
                        &done,
                        &mut first,
                        &mut retrying,
                    );
                    if let Err(e) = result {
                        if let Some(sender) = first.take() {
                            let _ = sender.send(Err(e));
                            return;
                        }
                        if !retrying {
                            eprintln!("PipeWire: {e:#}. Reconnecting …");
                        }
                        retrying = true;
                        thread::park_timeout(Duration::from_secs(2));
                    }
                }
            })?;
        let monitor = Self {
            rx,
            stop,
            worker: Some(worker),
        };
        startup.recv_timeout(Duration::from_secs(5))
            .context("waiting for PipeWire")?
            .context("could not connect to your PipeWire session. Run from a desktop terminal or use --demo")?;
        Ok(monitor)
    }

    pub fn read(&mut self, window: &mut Window) -> bool {
        let available = self.rx.slots();
        if available == 0 {
            return false;
        }
        if available > N {
            self.rx.read_chunk(available - N).unwrap().commit_all();
        }
        for sample in self.rx.read_chunk(available.min(N)).unwrap() {
            window.push(sample);
        }
        true
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

fn run(
    tx: Rc<RefCell<Producer<Stereo>>>,
    target: Option<&str>,
    stop: &AtomicBool,
    ready: &mut Option<mpsc::SyncSender<Result<()>>>,
    retrying: &mut bool,
) -> Result<()> {
    let main = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main, None)?;
    let core = context.connect_rc(None).context("connecting to PipeWire")?;
    // A daemon restart can leave the old stream "paused" indefinitely.
    // Also listen for a broken connection on the core itself.
    let disconnected = Rc::new(RefCell::new(None));
    let reason = disconnected.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _, code, msg| {
            if id == pw::sys::PW_ID_CORE || code == -libc::EPIPE {
                reason.replace(Some(msg.to_owned()));
            }
        })
        .register();
    let stream = make_stream(&core, target)?;
    let _listener = listen(&stream, tx)?;
    connect_stream(&stream)?;

    while !stop.load(Ordering::Relaxed) {
        let result = main
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(100)));
        ensure!(
            result >= 0 || result == -libc::EINTR,
            "PipeWire loop error {result}"
        );
        if let Some(message) = disconnected.take() {
            bail!("server disconnected: {message}");
        }
        match stream.state() {
            StreamState::Error(e) => bail!("monitor error: {e}"),
            StreamState::Unconnected => bail!("monitor disconnected"),
            StreamState::Connecting => {}
            StreamState::Streaming | StreamState::Paused => {
                if ready.is_some() || *retrying {
                    if let Some(sender) = ready.take() {
                        let _ = sender.send(Ok(()));
                    }
                    *retrying = false;
                    eprintln!(
                        "PipeWire monitor · {}",
                        target.unwrap_or("default audio output")
                    );
                }
            }
        }
    }
    Ok(())
}

fn make_stream<'a>(
    core: &'a pw::core::Core,
    target: Option<&str>,
) -> Result<pw::stream::StreamBox<'a>> {
    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Music",
        *pw::keys::NODE_NAME => "ferrosphere.monitor",
        *pw::keys::STREAM_CAPTURE_SINK => "true",
        // Setting stream.monitor as well can select the peak resampler.
        // We need signed PCM with its original phase for the FFT.
        *pw::keys::NODE_LATENCY => "512/44100",
    };
    if let Some(name) = target {
        ensure!(
            !name.is_empty() && !name.contains('\0'),
            "invalid output name"
        );
        props.insert(*pw::keys::TARGET_OBJECT, name);
    }
    Ok(pw::stream::StreamBox::new(core, "Ferrosphere", props)?)
}

fn listen(
    stream: &pw::stream::Stream,
    tx: Rc<RefCell<Producer<Stereo>>>,
) -> Result<pw::stream::StreamListener<()>> {
    Ok(stream
        .add_local_listener::<()>()
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(plane) = buffer.datas_mut().first_mut() else {
                return;
            };
            let chunk = plane.chunk();
            let (offset, size, stride) = (
                chunk.offset() as usize,
                chunk.size() as usize,
                chunk.stride(),
            );
            if let Some(bytes) = plane.data() {
                transfer(&mut tx.borrow_mut(), bytes, offset, size, stride);
            }
        })
        .register()?)
}

fn transfer(tx: &mut Producer<Stereo>, bytes: &[u8], offset: usize, size: usize, stride: i32) {
    if bytes.is_empty() {
        return;
    }
    let offset = offset % bytes.len();
    let size = size.min(bytes.len());
    let stride = stride.max(8) as usize;
    for start in (0..size).step_by(stride) {
        if size - start < 8 {
            break;
        }
        let first = (offset + start) % bytes.len();
        let frame = if let Some(pair) = bytes.get(first..first + 8) {
            stereo(pair)
        } else {
            // SPA chunks can wrap across the end of a mapped buffer.
            let pair: [u8; 8] = std::array::from_fn(|i| bytes[(first + i) % bytes.len()]);
            stereo(&pair)
        };
        if tx.push(frame).is_err() {
            break;
        }
    }
}

fn format() -> Result<Vec<u8>> {
    use spa::pod::{Object, Value, serialize::PodSerializer};
    let mut spec = spa::param::audio::AudioInfoRaw::new();
    spec.set_format(spa::param::audio::AudioFormat::F32LE);
    spec.set_rate(RATE);
    spec.set_channels(2);
    let mut positions = [0; spa::sys::SPA_AUDIO_MAX_CHANNELS as usize];
    positions[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
    positions[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    spec.set_position(positions);
    let obj = Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: spec.into(),
    };
    Ok(
        PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj))
            .map_err(|_| anyhow::anyhow!("could not serialize stereo format"))?
            .0
            .into_inner(),
    )
}

fn connect_stream(stream: &pw::stream::Stream) -> Result<()> {
    let bytes = format()?;
    let pod = spa::pod::Pod::from_bytes(&bytes).context("invalid SPA format")?;
    stream.connect(
        spa::utils::Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut [pod],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spa_chunk_respects_offset_stride_and_wrap() {
        let mut bytes = Vec::new();
        for f in [1f32, 2., 0., 3., 4., 0.] {
            bytes.extend(f.to_le_bytes());
        }
        let (mut tx, mut rx) = RingBuffer::new(64);
        transfer(&mut tx, &bytes, 12, 24, 12);
        assert_eq!(rx.pop(), Ok([3., 4.]));
        assert_eq!(rx.pop(), Ok([1., 2.]));
        assert!(rx.pop().is_err());
    }

    #[test]
    #[ignore = "requires local Unix sockets and PipeWire modules"]
    fn graph_receives_audio() -> Result<()> {
        pw::init();
        let main = pw::main_loop::MainLoopRc::new(None)?;
        let context = pw::context::ContextRc::new(
            &main,
            Some(properties! {
                *pw::keys::CONFIG_NAME=>concat!(env!("CARGO_MANIFEST_DIR"),"/tests/pipewire.conf"),
            }),
        )?;
        // PipeWire hosts both sides. Context outlives the uniquely owned core.
        let core = unsafe {
            let ptr =
                pw::sys::pw_context_connect_self(context.as_raw_ptr(), std::ptr::null_mut(), 0);
            pw::core::CoreBox::from_raw(
                std::ptr::NonNull::new(ptr).context("creating a local core")?,
            )
        };
        // A playback stream sends two known tones into the virtual output.
        // The real capture callback must receive them on the correct sides
        // after PipeWire's 44.1 kHz -> 48 kHz -> 44.1 kHz conversion.
        let output = pw::stream::StreamBox::new(
            &core,
            "tone",
            properties! {
                *pw::keys::NODE_NAME=>"test-tone",
                *pw::keys::MEDIA_TYPE=>"Audio",
                *pw::keys::MEDIA_CATEGORY=>"Playback",
            },
        )?;
        let mut sample = 0u32;
        let _tone = output
            .add_local_listener::<()>()
            .process(move |s, _| {
                let Some(mut buf) = s.dequeue_buffer() else {
                    return;
                };
                let count = buf.requested() as usize;
                let plane = &mut buf.datas_mut()[0];
                let bytes = plane.data().unwrap();
                let count = if count == 0 { 512 } else { count }.min(bytes.len() / 8);
                for frame in bytes.as_chunks_mut::<8>().0.iter_mut().take(count) {
                    let t = sample as f32 * std::f32::consts::TAU / N as f32;
                    frame[..4].copy_from_slice(&((5. * t).sin() * 0.03).to_le_bytes());
                    frame[4..].copy_from_slice(&((11. * t).sin() * 0.02).to_le_bytes());
                    sample = (sample + 1) % N as u32;
                }
                let chunk = plane.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.size_mut() = (count * 8) as u32;
                *chunk.stride_mut() = 8;
            })
            .register()?;
        let bytes = format()?;
        output.connect(
            spa::utils::Direction::Output,
            None,
            StreamFlags::MAP_BUFFERS,
            &mut [spa::pod::Pod::from_bytes(&bytes).unwrap()],
        )?;
        let (tx, mut rx) = RingBuffer::new(16384);
        let stream = make_stream(&core, Some("test-sink"))?;
        let _listener = listen(&stream, Rc::new(RefCell::new(tx)))?;
        connect_stream(&stream)?;
        let iterate = || {
            main.loop_()
                .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(10)))
        };
        let bound = std::time::Instant::now() + Duration::from_secs(2);
        while (stream.node_id() == u32::MAX || output.node_id() == u32::MAX)
            && std::time::Instant::now() < bound
        {
            iterate();
        }
        let mut links = Vec::new();
        for ch in ["FL", "FR"] {
            for (out, out_port, input, in_port) in [
                ("test-tone", "output", "test-sink", "playback"),
                ("test-sink", "monitor", "ferrosphere.monitor", "input"),
            ] {
                links.push(core.create_object::<pw::link::Link>(
                    "link-factory",
                    &properties! {
                        "link.output.node"=>out,
                        "link.output.port"=>format!("{out_port}_{ch}"),
                        "link.input.node"=>input,
                        "link.input.port"=>format!("{in_port}_{ch}"),
                    },
                )?);
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut window = Window::default();
        let mut data = crate::apple::RenderData::default();
        let fft = super::super::Spectrum::new();
        // Wait for a full window after resampling and link negotiation.
        while std::time::Instant::now() < deadline {
            iterate();
            if rx.slots() < N {
                continue;
            }
            while let Ok(frame) = rx.pop() {
                window.push(frame);
            }
            fft.analyze(&window, 1., &mut data);
            if [(0, 5), (1, 11)].iter().all(|&(side, k)| {
                let bins = &data.spectrum[side];
                (60..=75).contains(&bins[k - 1]) && bins.iter().max() == Some(&bins[k - 1])
            }) {
                return Ok(());
            }
        }
        bail!(
            "missing stereo tones, stream {:?}, L {:?}, R {:?}",
            stream.state(),
            &data.spectrum[0][..15],
            &data.spectrum[1][..15]
        )
    }
}
