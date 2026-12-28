//! 프레임만 내놓는 엔진(FFmpeg)을 OpenGL 로 그린다. 엔진과 플랫폼을 모두 모른다.
use glow::HasContext;
use lp_core::{fit, FrameRenderer, FrameStream, Graphics, RedrawFn, RenderTarget};
use std::sync::Arc;

pub struct GlFrameRenderer {
    frames: Arc<dyn FrameStream>,
    gl: Option<Gl>,
}
struct Gl {
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    tex: glow::Texture,
    serial: u64,
    size: (u32, u32),
}

impl GlFrameRenderer {
    pub fn new(frames: Arc<dyn FrameStream>) -> Self {
        Self { frames, gl: None }
    }
}

// 큰 삼각형 하나로 화면을 덮는다. 텍스처는 위에서 아래로라 y 를 뒤집는다
const VS: &str = "out vec2 uv; void main(){ vec2 p=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2)); uv=vec2(p.x,1.0-p.y); gl_Position=vec4(p*2.0-1.0,0.0,1.0); }";
const FS: &str = "in vec2 uv; out vec4 c; uniform sampler2D t; void main(){ c=vec4(texture(t,uv).rgb,1.0); }";

unsafe fn build(gl: glow::Context) -> Result<Gl, String> {
    let es = gl.version().is_embedded;
    let head = if es { "#version 300 es\nprecision mediump float;\n" } else { "#version 150\n" };
    let program = gl.create_program()?;
    for (kind, src) in [(glow::VERTEX_SHADER, VS), (glow::FRAGMENT_SHADER, FS)] {
        let s = gl.create_shader(kind)?;
        gl.shader_source(s, &format!("{head}{src}"));
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) {
            return Err(gl.get_shader_info_log(s));
        }
        gl.attach_shader(program, s);
        gl.delete_shader(s);
    }
    gl.link_program(program);
    if !gl.get_program_link_status(program) {
        return Err(gl.get_program_info_log(program));
    }
    let vao = gl.create_vertex_array()?;
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
    }
    Ok(Gl { gl, program, vao, tex, serial: 0, size: (0, 0) })
}

impl FrameRenderer for GlFrameRenderer {
    fn init(&mut self, gfx: &Graphics<'_>) -> Result<(), String> {
        let Graphics::OpenGl { load, .. } = gfx else { return Err("OpenGL 이 아님".into()) };
        self.gl = Some(unsafe { build(glow::Context::from_loader_function(|s| load(s)))? });
        Ok(())
    }

    fn on_redraw(&mut self, f: RedrawFn) {
        self.frames.on_redraw(f);
    }

    fn render(&mut self, target: RenderTarget) {
        let RenderTarget::OpenGlFramebuffer { id, width, height } = target else { return };
        let Some(g) = &mut self.gl else { return };
        let gl = &g.gl;
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, std::num::NonZeroU32::new(id).map(glow::NativeFramebuffer));
            gl.viewport(0, 0, width, height);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            let Some(f) = self.frames.current() else { return };
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(g.tex));
            if g.serial != f.serial {
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
                let (w, h, px) = (f.width as i32, f.height as i32, glow::PixelUnpackData::Slice(Some(&f.rgba)));
                if g.size == (f.width, f.height) {
                    gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, px);
                } else {
                    gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, px);
                }
                (g.serial, g.size) = (f.serial, (f.width, f.height));
            }
            let (x, y, w, h) = fit((f.width, f.height), (width, height));
            gl.viewport(x, y, w, h);
            gl.use_program(Some(g.program));
            gl.bind_vertex_array(Some(g.vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
            gl.use_program(None);
        }
    }

    fn release(&mut self) {
        if let Some(g) = self.gl.take() {
            unsafe {
                g.gl.delete_program(g.program);
                g.gl.delete_vertex_array(g.vao);
                g.gl.delete_texture(g.tex);
            }
        }
    }
}
