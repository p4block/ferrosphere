use anyhow::{Result, ensure};
use std::ffi::{CStr, CString, c_void};
use std::time::{Duration, Instant};

#[allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    dead_code,
    clippy::all
)]
mod sdl {
    include!(concat!(env!("OUT_DIR"), "/sdl.rs"));
}
use sdl::*;

fn error() -> String {
    unsafe {
        CStr::from_ptr(SDL_GetError())
            .to_string_lossy()
            .into_owned()
    }
}

pub fn gl_proc(name: &str) -> *const c_void {
    unsafe {
        SDL_GL_GetProcAddress(CString::new(name).unwrap().as_ptr())
            .map_or(std::ptr::null(), |f| f as *const c_void)
    }
}

pub struct Display {
    window: *mut SDL_Window,
    context: SDL_GLContext,
    last_motion: Option<Instant>,
}

pub enum Action {
    Quit,
    Fullscreen,
    DisplayChanged,
    Help,
    Info,
    Stats,
    Native(u8),
}

impl Display {
    pub fn new(width: i32, height: i32, headless: bool, fullscreen: bool) -> Result<Self> {
        unsafe {
            if headless {
                ensure!(
                    SDL_SetHint(c"SDL_VIDEO_DRIVER".as_ptr(), c"offscreen".as_ptr()),
                    "could not select offscreen display. Unset SDL_VIDEO_DRIVER"
                );
            }
            ensure!(
                SDL_Init(SDL_INIT_VIDEO),
                "SDL video initialization failed: {}",
                error()
            );
            let mut display = Self {
                window: std::ptr::null_mut(),
                context: std::ptr::null_mut(),
                last_motion: (!headless).then(Instant::now),
            };
            SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
            SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 3);
            SDL_GL_SetAttribute(
                SDL_GL_CONTEXT_PROFILE_MASK,
                SDL_GL_CONTEXT_PROFILE_CORE as i32,
            );
            SDL_GL_SetAttribute(SDL_GL_DEPTH_SIZE, 24);
            SDL_GL_SetAttribute(SDL_GL_DOUBLEBUFFER, 1);
            let mut flags = VIZ_OPENGL;
            if headless {
                flags |= VIZ_HIDDEN;
            } else {
                flags |= VIZ_RESIZABLE | VIZ_HIDPI;
            }
            if fullscreen {
                flags |= VIZ_FULLSCREEN;
            }
            display.window = SDL_CreateWindow(c"Ferrosphere".as_ptr(), width, height, flags.into());
            ensure!(
                !display.window.is_null(),
                "creating the OpenGL window: {}",
                error()
            );
            display.context = SDL_GL_CreateContext(display.window);
            ensure!(
                !display.context.is_null(),
                "creating an OpenGL 3.3 core context: {}",
                error()
            );
            gl::load_with(gl_proc);
            SDL_GL_SetSwapInterval(if headless { 0 } else { 1 });
            if !headless {
                SDL_DisableScreenSaver();
            }
            eprintln!(
                "OpenGL {} on {}",
                CStr::from_ptr(gl::GetString(gl::VERSION).cast()).to_string_lossy(),
                CStr::from_ptr(gl::GetString(gl::RENDERER).cast()).to_string_lossy()
            );
            Ok(display)
        }
    }

    pub fn size(&self) -> Result<(i32, i32)> {
        let (mut width, mut height) = (0, 0);
        unsafe {
            ensure!(
                SDL_GetWindowSizeInPixels(self.window, &mut width, &mut height),
                "reading drawable size: {}",
                error()
            );
        }
        Ok((width, height))
    }

    pub fn refresh_rate(&self) -> Option<f64> {
        let mode = unsafe {
            let display = SDL_GetDisplayForWindow(self.window);
            if display == 0 {
                return None;
            }
            SDL_GetCurrentDisplayMode(display).as_ref()?
        };
        let hz = if mode.refresh_rate_numerator > 0 && mode.refresh_rate_denominator > 0 {
            f64::from(mode.refresh_rate_numerator) / f64::from(mode.refresh_rate_denominator)
        } else {
            f64::from(mode.refresh_rate)
        };
        (hz.is_finite() && hz > 0.).then_some(hz)
    }

    pub fn minimized(&self) -> bool {
        unsafe { SDL_GetWindowFlags(self.window) & u64::from(VIZ_MINIMIZED) != 0 }
    }

    pub fn toggle_fullscreen(&self) -> Result<()> {
        unsafe {
            let on = SDL_GetWindowFlags(self.window) & u64::from(VIZ_FULLSCREEN) != 0;
            ensure!(
                SDL_SetWindowFullscreen(self.window, !on),
                "switching fullscreen: {}",
                error()
            );
        }
        Ok(())
    }

    pub fn action(&mut self) -> Option<Action> {
        unsafe {
            let mut event = std::mem::MaybeUninit::uninit();
            while SDL_PollEvent(event.as_mut_ptr()) {
                let event = event.assume_init_ref();
                match event.type_ {
                    SDL_EVENT_QUIT | SDL_EVENT_WINDOW_CLOSE_REQUESTED => return Some(Action::Quit),
                    SDL_EVENT_WINDOW_SHOWN
                    | SDL_EVENT_WINDOW_DISPLAY_CHANGED
                    | SDL_EVENT_WINDOW_ENTER_FULLSCREEN
                    | SDL_EVENT_WINDOW_LEAVE_FULLSCREEN
                    | SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED
                    | SDL_EVENT_DISPLAY_DESKTOP_MODE_CHANGED => {
                        return Some(Action::DisplayChanged);
                    }
                    SDL_EVENT_KEY_DOWN => {
                        let key = event.key.key;
                        if event.key.repeat
                            && !matches!(
                                key,
                                SDLK_MINUS
                                    | SDLK_PLUS
                                    | SDLK_EQUALS
                                    | SDLK_KP_PLUS
                                    | SDLK_KP_MINUS
                                    | SDLK_A
                                    | SDLK_S
                            )
                        {
                            continue;
                        }
                        return Some(match key {
                            SDLK_Q | SDLK_ESCAPE => Action::Quit,
                            SDLK_I | SDLK_T => Action::Info,
                            SDLK_F => Action::Stats,
                            SDLK_HELP | SDLK_QUESTION | SDLK_SLASH | SDLK_H | SDLK_F1 => {
                                Action::Help
                            }
                            SDLK_F11 | SDLK_RETURN => Action::Fullscreen,
                            SDLK_KP_PLUS => Action::Native(b'+'),
                            SDLK_KP_MINUS => Action::Native(b'-'),
                            key if key < 128 => Action::Native((key as u8).to_ascii_lowercase()),
                            _ => continue,
                        });
                    }
                    SDL_EVENT_MOUSE_BUTTON_DOWN
                        if event.button.clicks == 2 && event.button.button == 1 =>
                    {
                        return Some(Action::Fullscreen);
                    }
                    SDL_EVENT_MOUSE_MOTION => {
                        if self.last_motion.is_none() {
                            SDL_ShowCursor();
                        }
                        self.last_motion = Some(Instant::now());
                    }
                    _ => {}
                }
            }
            if self
                .last_motion
                .is_some_and(|t| t.elapsed() > Duration::from_secs(2))
            {
                self.last_motion = None;
                SDL_HideCursor();
            }
        }
        None
    }

    pub fn swap(&self) -> Result<()> {
        unsafe {
            ensure!(
                SDL_GL_SwapWindow(self.window),
                "presenting frame: {}",
                error()
            );
        }
        Ok(())
    }

    /// Read before swapping. OpenGL's first row is the bottom of the window.
    pub fn read_rgb(&self, width: i32, height: i32) -> Vec<u8> {
        let row = width as usize * 3;
        let mut buf = vec![0u8; row * height as usize];
        unsafe {
            gl::PixelStorei(gl::PACK_ALIGNMENT, 1);
            gl::ReadPixels(
                0,
                0,
                width,
                height,
                gl::RGB,
                gl::UNSIGNED_BYTE,
                buf.as_mut_ptr().cast(),
            );
        }
        for y in 0..height as usize / 2 {
            let (top, bottom) = buf.split_at_mut((height as usize - 1 - y) * row);
            top[y * row..][..row].swap_with_slice(&mut bottom[..row]);
        }
        buf
    }
}

pub fn save(path: &std::path::Path, width: i32, height: i32, rgb: &[u8]) -> Result<()> {
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(path)?),
        width as u32,
        height as u32,
    );
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgb)?;
    writer.finish()?;
    Ok(())
}

impl Drop for Display {
    fn drop(&mut self) {
        unsafe {
            if !self.context.is_null() {
                SDL_GL_DestroyContext(self.context);
            }
            if !self.window.is_null() {
                SDL_DestroyWindow(self.window);
            }
            SDL_Quit();
        }
    }
}
