//! 프레임만 내놓는 엔진(FFmpeg)을 OpenGL 로 그린다. 엔진과 플랫폼을 모두 모른다.
use glow::HasContext;
use lp_core::{place, FrameRenderer, FrameStream, Graphics, RedrawFn, RenderTarget};
use std::sync::Arc;

pub struct GlFrameRenderer {
    frames: Arc<dyn FrameStream>,
    gl: Option<Gl>,
}
struct Gl {
    gl: glow::Context,
    program: glow::Program,
    turn: Option<glow::UniformLocation>,
    vao: glow::VertexArray,
    video: Tex,
    over: Tex,
}
/// 올려 둔 그림
struct Tex {
    tex: glow::Texture,
    serial: u64,
    size: (i32, i32),
}
impl Tex {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let tex = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
        }
        Ok(Self { tex, serial: 0, size: (0, 0) })
    }
    unsafe fn put(&mut self, gl: &glow::Context, serial: u64, (w, h): (i32, i32), rgba: &[u8]) {
        gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
        if self.serial == serial {
            return;
        }
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        let px = glow::PixelUnpackData::Slice(Some(rgba));
        if self.size == (w, h) {
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, px);
        } else {
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, px);
        }
        (self.serial, self.size) = (serial, (w, h));
    }
}

impl GlFrameRenderer {
    pub fn new(frames: Arc<dyn FrameStream>) -> Self {
        Self { frames, gl: None }
    }
}

// 큰 삼각형 하나로 화면을 덮는다. 텍스처는 위에서 아래로라 y 를 뒤집는다
/// 보이는 자리에서 원본의 자리로: 시계 방향으로 0·90·180·270도 돌려 보일 때
const TURNS: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, -1.0, 0.0], [-1.0, 0.0, 0.0, -1.0], [0.0, -1.0, 1.0, 0.0]];
const VS: &str = "out vec2 uv; void main(){ vec2 p=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2)); uv=vec2(p.x,1.0-p.y); gl_Position=vec4(p*2.0-1.0,0.0,1.0); }";
const FS: &str = "in vec2 uv; out vec4 c; uniform sampler2D t; uniform vec4 m; void main(){ vec2 p=uv-0.5; c=texture(t,vec2(dot(m.xy,p),dot(m.zw,p))+0.5); }";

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
    let (video, over) = (Tex::new(&gl)?, Tex::new(&gl)?);
    let turn = gl.get_uniform_location(program, "m");
    Ok(Gl { gl, program, turn, vao, video, over })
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
            self.frames.viewport(width, height);
            let Some(f) = self.frames.current() else { return };
            gl.active_texture(glow::TEXTURE0);
            gl.use_program(Some(g.program));
            gl.bind_vertex_array(Some(g.vao));
            g.video.put(gl, f.serial, (f.width as i32, f.height as i32), &f.rgba);
            let (x, y, w, h) = place(f.shown, f.turn, self.frames.fit(), (width, height));
            gl.viewport(x, height - y - h, w, h);
            gl.uniform_4_f32_slice(g.turn.as_ref(), &TURNS[f.turn as usize % 4]);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            if let Some(o) = self.frames.overlay() {
                g.over.put(gl, o.serial, (o.width, o.height), &o.rgba);
                let (sx, sy) = (width as f64 / o.screen.0 as f64, height as f64 / o.screen.1 as f64);
                let (w, h) = ((o.width as f64 * sx).round() as i32, (o.height as f64 * sy).round() as i32);
                gl.viewport((o.x as f64 * sx).round() as i32, height - (o.y as f64 * sy).round() as i32 - h, w, h);
                gl.uniform_4_f32_slice(g.turn.as_ref(), &TURNS[0]);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.disable(glow::BLEND);
            }
            gl.bind_vertex_array(None);
            gl.use_program(None);
        }
    }

    fn release(&mut self) {
        if let Some(g) = self.gl.take() {
            unsafe {
                g.gl.delete_program(g.program);
                g.gl.delete_vertex_array(g.vao);
                g.gl.delete_texture(g.video.tex);
                g.gl.delete_texture(g.over.tex);
            }
        }
    }
}
