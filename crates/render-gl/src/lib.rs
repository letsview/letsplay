//! 프레임만 내놓는 엔진(FFmpeg)을 OpenGL 로 그린다. 엔진과 플랫폼을 모두 모른다.
use glow::HasContext;
use lp_core::{place, Color, Curve, FrameRenderer, FrameStream, Graphics, Plane, RedrawFn, RenderTarget};
use std::sync::Arc;

pub struct GlFrameRenderer {
    frames: Arc<dyn FrameStream>,
    gl: Option<Gl>,
}
struct Gl {
    gl: glow::Context,
    /// 모바일용 OpenGL — 16비트 텍스처가 없다
    es: bool,
    vao: glow::VertexArray,
    /// 그림의 모양과 색마다 하나씩, 처음 쓸 때 만든다. 그래픽 카드 없이 그릴 때는 안 쓰는 셈이 들어 있기만 해도 느리다
    video: Vec<(Look, Program)>,
    planes: [Tex; 3],
    /// planes 에 올려 둔 그림의 번호
    up: u64,
    plain: Program,
    over: Tex,
    over_up: u64,
}
/// (판의 모양, 색 셈법, 16비트인가)
type Look = (i32, i32, bool);
struct Program {
    id: glow::Program,
    at: [Option<glow::UniformLocation>; NAMES.len()],
}
/// 셰이더에 넘기는 것. 순서는 아래 상수와 같다
const NAMES: [&str; 9] = ["m", "p0", "p1", "p2", "rgb", "add", "gamut", "peak", "chroma"];
const M: usize = 0;
const P0: usize = 1;
const P1: usize = 2;
const P2: usize = 3;
const RGB: usize = 4;
const ADD: usize = 5;
const GAMUT: usize = 6;
const PEAK: usize = 7;
const CHROMA: usize = 8;
struct Tex {
    tex: glow::Texture,
    kind: (u32, u32, u8, bool),
}
impl Tex {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let tex = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
        }
        Ok(Self { tex, kind: (0, 0, 0, false) })
    }
    /// 지금 자리의 텍스처에 올린다
    unsafe fn put(&mut self, gl: &glow::Context, es: bool, p: Plane, data: &[u8]) {
        gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        let (format, narrow, wide, float) = match p.channels {
            1 => (glow::RED, glow::R8, glow::R16, glow::R16F),
            2 => (glow::RG, glow::RG8, glow::RG16, glow::RG16F),
            _ => (glow::RGBA, glow::RGBA8, glow::RGBA16, glow::RGBA16F),
        };
        let floats: Vec<u8>;
        let (inside, kind, data) = match (p.wide, es) {
            (false, _) => (narrow, glow::UNSIGNED_BYTE, data),
            (true, false) => (wide, glow::UNSIGNED_SHORT, data),
            (true, true) => {
                floats = data.chunks_exact(2).flat_map(|b| (u16::from_ne_bytes([b[0], b[1]]) as f32 / 65535.0).to_ne_bytes()).collect();
                (float, glow::FLOAT, &floats[..])
            }
        };
        let (w, h, px, now) = (p.width as i32, p.height as i32, glow::PixelUnpackData::Slice(Some(data)), (p.width, p.height, p.channels, p.wide));
        if self.kind == now {
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, w, h, format, kind, px);
        } else {
            gl.tex_image_2d(glow::TEXTURE_2D, 0, inside as i32, w, h, 0, format, kind, px);
        }
        self.kind = now;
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
/// 색이 이미 정해진 그림(자막)
const PLAIN: &str = "in vec2 uv; out vec4 c; uniform sampler2D p0; void main(){ c=texture(p0,uv); }";
/// 영상. HDR 은 가장 밝은 곳까지 담기도록 밝은 쪽을 눌러(BT.2390) 보통 화면에 맞춘다. 1.0 = 흰 종이의 밝기(203 nit)
const VIDEO: &str = "
in vec2 uv; out vec4 c;
uniform sampler2D p0, p1, p2;
uniform vec4 m;
uniform mat3 rgb, gamut;
uniform vec3 add;
uniform float peak;
uniform vec2 chroma;
#if CURVE != 0
const float WHITE = 203.0;
vec3 from_pq(vec3 v){
  vec3 e = pow(max(v, 0.0), vec3(1.0/78.84375));
  return pow(max(e-0.8359375, 0.0)/(18.8515625-18.6875*e), vec3(1.0/0.1593017578125))*(10000.0/WHITE);
}
vec3 to_pq(vec3 l){
  vec3 e = pow(max(l, 0.0)*(WHITE/10000.0), vec3(0.1593017578125));
  return pow((0.8359375+18.8515625*e)/(1.0+18.6875*e), vec3(78.84375));
}
vec3 from_hlg(vec3 v){
  v = max(v, 0.0);
  vec3 s = mix(v*v/3.0, (exp((v-0.55991073)/0.17883277)+0.28466892)/12.0, vec3(greaterThan(v, vec3(0.5))));
  return s*pow(max(dot(s, vec3(0.2627, 0.6780, 0.0593)), 1e-6), 0.2)*(1000.0/WHITE);
}
vec3 squeeze(vec3 l, float top){
  vec3 q = to_pq(vec3(top, 1.0, 0.0));
  vec3 e = to_pq(min(l, top))/q.x;
  float most = q.y/q.x, knee = 1.5*most-0.5;
  vec3 t = clamp((e-knee)/(1.0-knee), 0.0, 1.0), t2 = t*t, t3 = t2*t;
  vec3 bent = (2.0*t3-3.0*t2+1.0)*knee+(t3-2.0*t2+t)*(1.0-knee)+(3.0*t2-2.0*t3)*most;
  return from_pq(mix(bent, e, vec3(lessThan(e, vec3(knee))))*q.x);
}
// 보통 화면이 못 내는 진한 색은 잘라 내지 않고, 밝기를 지키며 옅게 한다. 그래야 무늬가 남는다
vec3 fold(vec3 l){
  l = gamut*l;
  float y = dot(l, vec3(0.2126, 0.7152, 0.0722)), low = min(min(l.r, l.g), l.b);
  if (low < 0.0 && y > 0.0) l = y+(l-y)*(y/(y-low));
  return clamp(l/max(max(max(l.r, l.g), l.b), 1.0), 0.0, 1.0);
}
#endif
void main(){
  vec2 p = uv-0.5;
  p = vec2(dot(m.xy, p), dot(m.zw, p))+0.5;
  vec3 v = texture(p0, p).rgb;
#if KIND == 1
  v = vec3(v.r, 0.0, 0.0);
#elif KIND == 2
  v = vec3(v.r, texture(p1, p+chroma).rg);
#elif KIND == 3
  v = vec3(v.r, texture(p1, p+chroma).r, texture(p2, p+chroma).r);
#endif
  v = rgb*v+add;
#if CURVE > 0
#if CURVE == 1
  vec3 l = from_pq(v);
#else
  vec3 l = from_hlg(v);
#endif
  float top = max(peak/WHITE, 1.0), high = max(max(l.r, l.g), max(l.b, 1e-6));
  if (top > 1.0) {
    vec3 each = squeeze(l, top);
    vec3 even = l*(max(max(each.r, each.g), each.b)/high);
    l = mix(even, each, 0.85*smoothstep(0.0, 0.6, high));
  }
  v = pow(fold(l), vec3(1.0/2.2));
#elif CURVE < 0
  v = pow(fold(pow(clamp(v, 0.0, 1.0), vec3(2.4))), vec3(1.0/2.4));
#endif
#if FINE == 1
  // 8비트 화면에서 매끈한 색에 띠가 지지 않게 흩뜨린다
  v += (fract(52.9829189*fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))))-0.5)/255.0;
#endif
  c = vec4(v, 1.0);
}";

unsafe fn compile(gl: &glow::Context, es: bool, fs: &str) -> Result<Program, String> {
    let head = if es { "#version 300 es\nprecision highp float;\nprecision highp int;\n" } else { "#version 150\n" };
    let id = gl.create_program()?;
    for (kind, src) in [(glow::VERTEX_SHADER, VS), (glow::FRAGMENT_SHADER, fs)] {
        let s = gl.create_shader(kind)?;
        gl.shader_source(s, &format!("{head}{src}"));
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) {
            return Err(gl.get_shader_info_log(s));
        }
        gl.attach_shader(id, s);
        gl.delete_shader(s);
    }
    gl.link_program(id);
    if !gl.get_program_link_status(id) {
        return Err(gl.get_program_info_log(id));
    }
    let at = NAMES.map(|n| gl.get_uniform_location(id, n));
    gl.use_program(Some(id));
    for (k, unit) in [(P0, 0), (P1, 1), (P2, 2)] {
        gl.uniform_1_i32(at[k].as_ref(), unit);
    }
    Ok(Program { id, at })
}
unsafe fn build(gl: glow::Context) -> Result<Gl, String> {
    let es = gl.version().is_embedded;
    let plain = compile(&gl, es, PLAIN)?;
    gl.use_program(None);
    let vao = gl.create_vertex_array()?;
    let planes = [Tex::new(&gl)?, Tex::new(&gl)?, Tex::new(&gl)?];
    let over = Tex::new(&gl)?;
    Ok(Gl { es, vao, video: vec![], planes, up: 0, plain, over, over_up: 0, gl })
}
/// 셰이더의 행렬은 세로로 읽는다
fn columns(m: &[[f32; 3]; 3]) -> [f32; 9] {
    std::array::from_fn(|i| m[i % 3][i / 3])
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
            gl.bind_vertex_array(Some(g.vao));
            let mut at = 0;
            for (i, (t, p)) in g.planes.iter_mut().zip(&f.planes).enumerate() {
                gl.active_texture(glow::TEXTURE0 + i as u32);
                if g.up == f.serial {
                    gl.bind_texture(glow::TEXTURE_2D, Some(t.tex));
                } else {
                    t.put(gl, g.es, *p, &f.data[at..at + p.bytes()]);
                }
                at += p.bytes();
            }
            g.up = f.serial;
            let c = &f.color;
            let look = (
                if f.planes[0].channels == 4 { 0 } else { f.planes.len() as i32 },
                match c.curve {
                    Curve::Pq => 1,
                    Curve::Hlg => 2,
                    Curve::Gamma => -(c.gamut.is_some() as i32),
                },
                f.planes[0].wide,
            );
            let known = g.video.iter().position(|(l, _)| *l == look).unwrap_or_else(|| {
                let made = compile(gl, g.es, &format!("#define KIND {}\n#define CURVE {}\n#define FINE {}\n{VIDEO}", look.0, look.1, look.2 as u8));
                // 하나라도 되면 나머지도 된다. 안 되면 검은 화면보다 색이 틀린 것이 낫다
                let p = made.or_else(|e| {
                    eprintln!("영상 셰이더 {look:?}: {e}");
                    compile(gl, g.es, PLAIN)
                });
                p.map_or(usize::MAX, |p| {
                    g.video.push((look, p));
                    g.video.len() - 1
                })
            });
            let Some((_, program)) = g.video.get(known) else { return };
            let u = |k: usize| program.at[k].as_ref();
            gl.use_program(Some(program.id));
            gl.uniform_4_f32_slice(u(M), &TURNS[f.turn as usize % 4]);
            gl.uniform_matrix_3_f32_slice(u(RGB), false, &columns(&c.rgb));
            gl.uniform_3_f32_slice(u(ADD), &c.add);
            gl.uniform_matrix_3_f32_slice(u(GAMUT), false, &columns(&c.gamut.unwrap_or(Color::RGB.rgb)));
            gl.uniform_1_f32(u(PEAK), c.peak);
            gl.uniform_2_f32(u(CHROMA), c.chroma.0, c.chroma.1);
            let (x, y, w, h) = place(f.shown, f.turn, self.frames.fit(), (width, height));
            gl.viewport(x, height - y - h, w, h);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            if let Some(o) = self.frames.overlay() {
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(g.over.tex));
                if g.over_up != o.serial {
                    g.over.put(gl, g.es, Plane { width: o.width as u32, height: o.height as u32, channels: 4, wide: false }, &o.rgba);
                    g.over_up = o.serial;
                }
                let (sx, sy) = (width as f64 / o.screen.0 as f64, height as f64 / o.screen.1 as f64);
                let (w, h) = ((o.width as f64 * sx).round() as i32, (o.height as f64 * sy).round() as i32);
                gl.viewport((o.x as f64 * sx).round() as i32, height - (o.y as f64 * sy).round() as i32 - h, w, h);
                gl.use_program(Some(g.plain.id));
                gl.enable(glow::BLEND);
                gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.disable(glow::BLEND);
            }
            gl.active_texture(glow::TEXTURE0); // 화면(GTK)이 쓰던 자리로
            gl.bind_vertex_array(None);
            gl.use_program(None);
        }
    }

    fn release(&mut self) {
        if let Some(g) = self.gl.take() {
            unsafe {
                g.video.iter().for_each(|(_, p)| g.gl.delete_program(p.id));
                g.gl.delete_program(g.plain.id);
                g.gl.delete_vertex_array(g.vao);
                g.planes.iter().chain([&g.over]).for_each(|t| g.gl.delete_texture(t.tex));
            }
        }
    }
}
