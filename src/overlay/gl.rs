//! Small premultiplied-alpha quads. Magnetosphere caches graphics state
//! between frames, so every changed binding and blend setting is restored.
use ::gl::*;
use anyhow::{Result, bail};
use std::ffi::CStr;

const VERTEX: &CStr = c"#version 330 core
out vec2 uv;
void main(){
    vec2 p = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    uv = vec2(p.x,1.0-p.y);
    gl_Position=vec4(p*2.0-1.0,0.0,1.0);
}";
const FRAGMENT: &CStr = c"#version 330 core
in vec2 uv;
uniform sampler2D label;
uniform float opacity;
out vec4 color;
void main(){color=texture(label,uv)*opacity;}";

fn integer(name: u32) -> i32 {
    let mut v = 0;
    unsafe {
        GetIntegerv(name, &mut v);
    }
    v
}

fn compile(kind: u32, src: &CStr) -> Result<u32> {
    unsafe {
        let shader = CreateShader(kind);
        ShaderSource(shader, 1, &src.as_ptr(), std::ptr::null());
        CompileShader(shader);
        let mut ok = 0;
        GetShaderiv(shader, COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut log = [0i8; 1024];
            GetShaderInfoLog(shader, 1024, std::ptr::null_mut(), log.as_mut_ptr());
            DeleteShader(shader);
            bail!(
                "overlay shader: {}",
                CStr::from_ptr(log.as_ptr()).to_string_lossy()
            );
        }
        Ok(shader)
    }
}

pub struct Painter {
    program: u32,
    vao: u32,
    opacity: i32,
}

impl Painter {
    pub fn new() -> Result<Self> {
        unsafe {
            let program = CreateProgram();
            let mut painter = Self {
                program,
                vao: 0,
                opacity: 0,
            };
            for (stage, source) in [(VERTEX_SHADER, VERTEX), (FRAGMENT_SHADER, FRAGMENT)] {
                let shader = compile(stage, source)?;
                AttachShader(program, shader);
                DeleteShader(shader);
            }
            LinkProgram(program);
            let mut ok = 0;
            GetProgramiv(program, LINK_STATUS, &mut ok);
            if ok == 0 {
                let mut log = [0i8; 1024];
                GetProgramInfoLog(program, 1024, std::ptr::null_mut(), log.as_mut_ptr());
                bail!(
                    "overlay program: {}",
                    CStr::from_ptr(log.as_ptr()).to_string_lossy()
                );
            }
            painter.opacity = GetUniformLocation(program, c"opacity".as_ptr());
            GenVertexArrays(1, &mut painter.vao);
            Ok(painter)
        }
    }

    /// The caller provides the bottom-left screen coordinate in pixels.
    pub fn paint(&self, texture: &Texture, x: i32, y: i32, alpha: f32) {
        if alpha <= 0. {
            return;
        }
        unsafe {
            let mut viewport = [0; 4];
            GetIntegerv(VIEWPORT, viewport.as_mut_ptr());
            let program = integer(CURRENT_PROGRAM);
            let vao = integer(VERTEX_ARRAY_BINDING);
            let active = integer(ACTIVE_TEXTURE);
            ActiveTexture(TEXTURE0);
            let previous = integer(TEXTURE_BINDING_2D);
            let sampler = integer(SAMPLER_BINDING);
            let factors = [
                BLEND_SRC_RGB,
                BLEND_DST_RGB,
                BLEND_SRC_ALPHA,
                BLEND_DST_ALPHA,
            ]
            .map(integer);
            let equations = [BLEND_EQUATION_RGB, BLEND_EQUATION_ALPHA].map(integer);
            let flags = [BLEND, CULL_FACE, DEPTH_TEST, SCISSOR_TEST, STENCIL_TEST]
                .map(|cap| (cap, IsEnabled(cap)));
            for (cap, _) in flags {
                Disable(cap);
            }
            Enable(BLEND);
            BlendEquation(FUNC_ADD);
            BlendFunc(ONE, ONE_MINUS_SRC_ALPHA);
            UseProgram(self.program);
            Uniform1f(self.opacity, alpha);
            BindVertexArray(self.vao);
            BindSampler(0, 0);
            BindTexture(TEXTURE_2D, texture.name);
            Viewport(x, y, texture.width, texture.height);
            DrawArrays(TRIANGLE_STRIP, 0, 4);
            Viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            BindTexture(TEXTURE_2D, previous as u32);
            BindSampler(0, sampler as u32);
            ActiveTexture(active as u32);
            BindVertexArray(vao as u32);
            UseProgram(program as u32);
            BlendFuncSeparate(
                factors[0] as u32,
                factors[1] as u32,
                factors[2] as u32,
                factors[3] as u32,
            );
            BlendEquationSeparate(equations[0] as u32, equations[1] as u32);
            for (cap, enabled) in flags {
                if enabled == TRUE {
                    Enable(cap);
                } else {
                    Disable(cap);
                }
            }
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe {
            DeleteVertexArrays(1, &self.vao);
            DeleteProgram(self.program);
        }
    }
}

pub struct Texture {
    name: u32,
    pub width: i32,
    pub height: i32,
}

impl Texture {
    pub fn upload(surface: cairo::ImageSurface) -> Result<Self> {
        let mut tex = Self {
            name: 0,
            width: surface.width(),
            height: surface.height(),
        };
        surface.with_data(|bytes| unsafe {
            let previous = integer(TEXTURE_BINDING_2D);
            let row = integer(UNPACK_ROW_LENGTH);
            let alignment = integer(UNPACK_ALIGNMENT);
            PixelStorei(UNPACK_ALIGNMENT, 4);
            PixelStorei(UNPACK_ROW_LENGTH, surface.stride() / 4);
            GenTextures(1, &mut tex.name);
            BindTexture(TEXTURE_2D, tex.name);
            TexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, LINEAR as i32);
            TexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, LINEAR as i32);
            TexImage2D(
                TEXTURE_2D,
                0,
                RGBA8 as i32,
                tex.width,
                tex.height,
                0,
                BGRA,
                UNSIGNED_BYTE,
                bytes.as_ptr().cast(),
            );
            BindTexture(TEXTURE_2D, previous as u32);
            PixelStorei(UNPACK_ALIGNMENT, alignment);
            PixelStorei(UNPACK_ROW_LENGTH, row);
        })?;
        Ok(tex)
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        unsafe {
            DeleteTextures(1, &self.name);
        }
    }
}
