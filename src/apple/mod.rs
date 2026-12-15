//! Native x86-64 calls to the Magnetosphere C++ engine. The macOS Intel
//! calling convention for these functions matches the Linux SysV ABI.
mod image;
mod platform;
use crate::{assets::Service, mpris::Track};
use anyhow::{Result, ensure};
use image::Image;
use std::ffi::c_void;
use std::ptr::null_mut;

#[repr(C)]
pub struct RenderData {
    pub waveform_channels: u8,
    pub waveform: [[u8; 512]; 2],
    pub spectrum_channels: u8,
    pub spectrum: [[u8; 512]; 2],
}
const _: () = assert!(size_of::<RenderData>() == 0x802);

impl Default for RenderData {
    fn default() -> Self {
        Self {
            waveform_channels: 2,
            waveform: [[128; 512]; 2],
            spectrum_channels: 2,
            spectrum: [[0; 512]; 2],
        }
    }
}

pub const KEYS: &[u8] = b"mcnpelxas+-=r";

type Object = *mut c_void;
#[repr(C)]
struct Size {
    width: f64,
    height: f64,
}
#[repr(C)]
struct Rect {
    x: f64,
    y: f64,
    size: Size,
}

pub struct Engine {
    image: Image,
    object: Object,
    pulse_id: u32,
    playing: bool,
    // Magnetosphere retains this opaque record until the next event.
    // The Rust overlay reads the fields that the Mac UI would present.
    track: Option<Box<Track>>,
}

macro_rules! entry {
    ($image:expr, $offset:expr, $t:ty) => {
        std::mem::transmute::<*const (), $t>($image.function($offset))
    };
}

impl Engine {
    /// Requires a current desktop GL 3.3 context through destruction.
    pub fn new(service: &Service, width: i32, height: i32, seed: u32) -> Result<Self> {
        let image = Image::new(service)?;
        platform::seed(seed);
        platform::time(0.);
        let bounds = Rect {
            x: 0.,
            y: 0.,
            size: Size {
                width: width.into(),
                height: height.into(),
            },
        };
        type Create = unsafe extern "C" fn(&Rect, f64, u32, Object, Object, f64) -> Object;
        // SAFETY: the only accepted service is pinned by digest. These are
        // PlatformGetUpTime, followed by Magnetosphere::CreateVisualizer.
        let object = unsafe {
            // __mod_init_func[1] initializes the native particle stride
            // and its shift. The other entries are for Classic and Cocoa.
            entry!(image, 0x48bae, unsafe extern "C" fn())();
            let time = entry!(image, 0x5d7fe, unsafe extern "C" fn() -> f64)();
            // RendererRequestHint 1 selects OpenGL3, no CGL or Metal delegate.
            entry!(image, 0x5c8d6, Create)(&bounds, 1., 1, null_mut(), null_mut(), time)
        };
        ensure!(!object.is_null(), "Magnetosphere initialization failed");
        Ok(Self {
            image,
            object,
            pulse_id: 0,
            playing: false,
            track: None,
        })
    }

    pub fn playback(&mut self, playing: bool, track: Option<&Track>) {
        if !playing {
            if self.playing {
                // Visualizer::PlaybackStopped releases the host record.
                unsafe { entry!(self.image, 0x50fe2, unsafe extern "C" fn(Object))(self.object) };
                self.track = None;
                self.playing = false;
            }
            return;
        }
        let same = match (self.track.as_deref(), track) {
            (Some(a), Some(b)) => a.same_song(b),
            (None, None) => true,
            _ => false,
        };
        if self.playing && same {
            return;
        }
        let mut next = track.cloned().map(Box::new);
        let record = next
            .as_deref_mut()
            .map_or(null_mut(), |t| std::ptr::from_mut(t).cast());
        let offset = if self.playing { 0x50faa } else { 0x50f5a };
        // PlaybackInfoChanged / PlaybackStarted use the record by identity.
        // Leave stream and extended track dictionaries unset.
        unsafe {
            entry!(
                self.image,
                offset,
                unsafe extern "C" fn(Object, Object, Object, Object, i32, u32)
            )(self.object, record, null_mut(), null_mut(), 0, 0);
        }
        self.track = next;
        self.playing = true;
    }

    pub fn draw(&mut self, time: f64, position_ms: u32, data: &RenderData) {
        platform::time(time);
        self.pulse_id = self.pulse_id.wrapping_add(1);
        unsafe {
            // Pulse copies the two pairs of 512-byte buffers synchronously.
            entry!(
                self.image,
                0x51082,
                unsafe extern "C" fn(Object, &RenderData, u32, u32)
            )(self.object, data, self.pulse_id, position_ms);
            // UpdateTimesAndFrameRates with the shim clock, then Draw.
            entry!(
                self.image,
                0x50bd4,
                unsafe extern "C" fn(Object, Object, u32) -> bool
            )(self.object, null_mut(), 0);
            entry!(self.image, 0x599be, unsafe extern "C" fn(Object, u32))(self.object, 0);
        }
    }

    pub fn reshape(&mut self, width: i32, height: i32) {
        assert!(width > 0 && height > 0);
        unsafe {
            entry!(self.image, 0x50df2, unsafe extern "C" fn(Object, Size))(
                self.object,
                Size {
                    width: width.into(),
                    height: height.into(),
                },
            );
        }
    }

    pub fn key(&mut self, key: u8) {
        // Only these commands don't need the macOS window delegate.
        if !KEYS.contains(&key) {
            return;
        }
        unsafe {
            entry!(
                self.image,
                0x59c00,
                unsafe extern "C" fn(Object, u32, &u16, u32, Object) -> bool
            )(self.object, 1, &u16::from(key), 0, null_mut());
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // C++ deleting destructor. The image is unmapped after it returns.
        unsafe { entry!(self.image, 0x58906, unsafe extern "C" fn(Object))(self.object) };
    }
}
