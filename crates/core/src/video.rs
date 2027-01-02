use crate::Fit;
use std::ffi::c_void;
use std::sync::Arc;

/// 엔진이 영상을 내놓는 두 가지 방식
pub enum VideoOutput {
    /// 엔진이 직접 그린다(libmpv)
    Renderer(Box<dyn FrameRenderer>),
    /// 풀어낸 프레임만 준다(FFmpeg) — 공용 렌더러(render-gl)로 감싸 그린다
    Frames(Arc<dyn FrameStream>),
}

pub type RedrawFn = Arc<dyn Fn() + Send + Sync>;

/// 그리는 쪽. 플랫폼이 그래픽 스레드에서만 부른다.
/// init → render 반복 → release. release 는 init 때의 컨텍스트가 현재인 상태에서 불리고, 뒤에 다시 init 할 수 있다.
pub trait FrameRenderer: Send {
    fn init(&mut self, gfx: &Graphics<'_>) -> Result<(), String>;
    /// 새 그림이 생기면 부를 함수. 아무 스레드에서나 불리므로 여기서 그리지 말 것
    fn on_redraw(&mut self, f: RedrawFn);
    fn render(&mut self, target: RenderTarget);
    fn release(&mut self);
}

/// 영상이 놓일 자리. 플랫폼마다 구현한다. 화면 스레드에서만 쓴다
pub trait VideoSurface {
    /// 그리는 쪽을 건다. 앞의 것은 놓아 준다. 화면이 아직 없으면 생길 때 init 한다
    fn attach(&self, renderer: Box<dyn FrameRenderer>) -> Result<(), String>;
    fn detach(&self);
}

/// 그래픽 환경. 새 플랫폼은 여기에 갈래를 더한다(D3D11, Metal …)
#[non_exhaustive]
pub enum Graphics<'a> {
    OpenGl { load: &'a dyn Fn(&str) -> *const c_void, display: NativeDisplay },
}

/// 하드웨어로 푼 그림을 복사 없이 넘기는 데 필요하다
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NativeDisplay {
    None,
    X11(*mut c_void),
    Wayland(*mut c_void),
}

/// 크기는 실제 픽셀(배율 적용 뒤). 원점은 왼쪽 아래
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RenderTarget {
    OpenGlFramebuffer { id: u32, width: i32, height: i32 },
}

/// 프레임을 내놓는 쪽
pub trait FrameStream: Send + Sync {
    /// 지금 보여야 할 프레임. 없으면 검은 화면
    fn current(&self) -> Option<Arc<VideoFrame>>;
    fn on_redraw(&self, f: RedrawFn);
    fn fit(&self) -> Fit {
        Fit::Original
    }
    /// 영상 위에 겹칠 것(자막)
    fn overlay(&self) -> Option<Arc<Overlay>> {
        None
    }
    /// 그릴 때마다 화면의 크기(실제 픽셀)를 알린다. 겹칠 것을 여기에 맞춰 만든다
    fn viewport(&self, _width: i32, _height: i32) {}
}

/// 화면의 왼쪽 위에서 (x, y) 에 놓는 그림. 색에 투명도를 미리 곱한 RGBA
pub struct Overlay {
    /// 이 크기의 화면에 맞춰 만들었다. 화면이 달라졌으면 그만큼 늘여 그린다
    pub screen: (i32, i32),
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub rgba: Vec<u8>,
    pub serial: u64,
}

/// 풀린 그대로의 그림. 색은 그리는 쪽(그래픽 카드)이 [`Color`] 대로 바꾼다
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    /// 하나면 RGBA 나 밝기만, 둘이면 밝기 + 색차 묶음, 셋이면 밝기 + 색차 둘
    pub planes: Vec<Plane>,
    /// 판을 차례로. 위에서 아래로, 줄 사이 빈칸 없음
    pub data: Vec<u8>,
    pub color: Color,
    /// 보일 때의 폭과 높이. 화소가 정사각형이 아니거나 돌려서 찍은 영상은 위와 다르다
    pub shown: (u32, u32),
    /// 시계 방향으로 90도씩 몇 번 돌려 보일지
    pub turn: u8,
    /// 프레임마다 다른 번호 — 같은 것을 다시 올리지 않는다
    pub serial: u64,
}
impl VideoFrame {
    /// 목록에 보일 작은 그림. 가운데를 16:9 로 자른다. 색은 화면에 그릴 때와 같은 차례로 바꾼다
    pub fn still(&self) -> Option<Still> {
        const MOST: u32 = 384;
        const FINE: usize = 3; // 점 하나에 가로세로 이만큼씩 읽어 고른다
        let (sw, sh) = (self.shown.0 as f32, self.shown.1 as f32);
        if self.planes.is_empty() || sw < 16.0 || sh < 9.0 || self.planes.iter().any(|p| p.width == 0 || p.height == 0) || self.data.len() < self.planes.iter().map(Plane::bytes).sum() {
            return None;
        }
        let wide = sw * 9.0 / (sh * 16.0);
        let (cw, ch) = (1.0f32.min(1.0 / wide), 1.0f32.min(wide));
        let w = ((sw * cw) as u32).clamp(16, MOST);
        let h = w * 9 / 16;
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for i in 0..(w * h) as usize {
            let mut v = [0.0f32; 3];
            for n in 0..FINE * FINE {
                let at = |i: usize, n: usize, all: u32, c: f32| ((i as f32 + (n as f32 + 0.5) / FINE as f32) / all as f32 - 0.5) * c;
                let (x, y) = (at(i % w as usize, n % FINE, w, cw), at(i / w as usize, n / FINE, h, ch));
                let (x, y) = match self.turn % 4 {
                    0 => (x, y),
                    1 => (y, -x),
                    2 => (-x, -y),
                    _ => (-y, x),
                };
                let (mut start, mut k) = (0, 0);
                for p in &self.planes {
                    let (px, py) = (((x + 0.5) * p.width as f32) as usize, ((y + 0.5) * p.height as f32) as usize);
                    let many = p.channels as usize;
                    let o = (py.min(p.height as usize - 1) * p.width as usize + px.min(p.width as usize - 1)) * many;
                    for c in 0..many.min(3 - k) {
                        v[k] += if p.wide {
                            let b = start + (o + c) * 2;
                            u16::from_ne_bytes([self.data[b], self.data[b + 1]]) as f32 / 65535.0
                        } else {
                            self.data[start + o + c] as f32 / 255.0
                        };
                        k += 1;
                    }
                    start += p.bytes();
                }
            }
            rgb.extend(self.color.shown(v.map(|x| x / (FINE * FINE) as f32)).map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8));
        }
        Some(Still { width: w, height: h, rgb })
    }
}
/// 작은 그림. 위에서 아래로 R, G, B
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Still {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}
impl Still {
    /// 캄캄하거나 한 가지 색이라 무슨 영상인지 알 수 없다
    pub fn plain(&self) -> bool {
        let n = (self.rgb.len() / 3).max(1) as f32;
        let light = || self.rgb.chunks_exact(3).map(|c| 0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32);
        let mean = light().sum::<f32>() / n;
        light().map(|y| (y - mean).powi(2)).sum::<f32>() / n < 36.0
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plane {
    pub width: u32,
    pub height: u32,
    /// 화소마다 몇 개 — 1, 2, 4
    pub channels: u8,
    /// 하나가 16비트(이 기계의 순서). 아니면 8비트
    pub wide: bool,
}
impl Plane {
    pub fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * self.channels as usize * if self.wide { 2 } else { 1 }
    }
}
/// 텍스처에서 읽은 0~1 값(밝기, 색차 둘 또는 RGB)을 화면의 색으로 바꾸는 법: `rgb × 값 + add` → `curve` → `gamut`
#[derive(Debug, Clone, PartialEq)]
pub struct Color {
    pub rgb: [[f32; 3]; 3],
    pub add: [f32; 3],
    pub curve: Curve,
    /// 넓은 색 영역의 빛을 BT.709 의 빛으로
    pub gamut: Option<[[f32; 3]; 3]>,
    /// HDR 에서 가장 밝은 곳(nit)
    pub peak: f32,
    /// 색차를 읽을 자리를 이만큼 옮긴다(그림 크기를 1 로)
    pub chroma: (f32, f32),
}
impl Color {
    /// 이미 화면의 색이다
    pub const RGB: Self = Self { rgb: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], add: [0.0; 3], curve: Curve::Gamma, gamut: None, peak: 1000.0, chroma: (0.0, 0.0) };
    /// 텍스처에서 읽은 값을 화면의 색으로. 그래픽 카드가 하는 것(render-gl 의 VIDEO)과 같은 식이다
    fn shown(&self, v: [f32; 3]) -> [f32; 3] {
        const WHITE: f32 = 203.0;
        let times = |m: &[[f32; 3]; 3], v: [f32; 3]| m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2]);
        let from_pq = |v: f32| {
            let e = v.max(0.0).powf(1.0 / 78.84375);
            ((e - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * e)).powf(1.0 / 0.159_301_76) * (10000.0 / WHITE)
        };
        let to_pq = |l: f32| {
            let e = (l.max(0.0) * (WHITE / 10000.0)).powf(0.159_301_76);
            ((0.8359375 + 18.8515625 * e) / (1.0 + 18.6875 * e)).powf(78.84375)
        };
        let fold = |l: [f32; 3]| {
            let l = self.gamut.as_ref().map_or(l, |g| times(g, l));
            let (y, low) = (0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2], l[0].min(l[1]).min(l[2]));
            let l = if low < 0.0 && y > 0.0 { l.map(|c| y + (c - y) * (y / (y - low))) } else { l };
            let most = l[0].max(l[1]).max(l[2]).max(1.0);
            l.map(|c| (c / most).clamp(0.0, 1.0))
        };
        let v = times(&self.rgb, v);
        let v: [f32; 3] = std::array::from_fn(|i| v[i] + self.add[i]);
        let light = match self.curve {
            Curve::Gamma if self.gamut.is_none() => return v,
            Curve::Gamma => return fold(v.map(|x| x.clamp(0.0, 1.0).powf(2.4))).map(|x| x.powf(1.0 / 2.4)),
            Curve::Pq => v.map(from_pq),
            Curve::Hlg => {
                let s = v.map(|x| x.max(0.0)).map(|x| if x > 0.5 { (((x - 0.559_910_7) / 0.178_832_77).exp() + 0.284_668_92) / 12.0 } else { x * x / 3.0 });
                let y = (s[0] * 0.2627 + s[1] * 0.6780 + s[2] * 0.0593).max(1e-6).powf(0.2) * (1000.0 / WHITE);
                s.map(|x| x * y)
            }
        };
        let (top, high) = ((self.peak / WHITE).max(1.0), light[0].max(light[1]).max(light[2]).max(1e-6));
        let light = if top > 1.0 {
            let whole = to_pq(top);
            let most = to_pq(1.0) / whole;
            let knee = 1.5 * most - 0.5;
            let squeeze = |x: f32| {
                let e = to_pq(x.min(top)) / whole;
                let t = ((e - knee) / (1.0 - knee)).clamp(0.0, 1.0);
                let (t2, t3) = (t * t, t * t * t);
                from_pq(if e < knee { e } else { (2.0 * t3 - 3.0 * t2 + 1.0) * knee + (t3 - 2.0 * t2 + t) * (1.0 - knee) + (3.0 * t2 - 2.0 * t3) * most } * whole)
            };
            let each = light.map(squeeze);
            let k = each[0].max(each[1]).max(each[2]) / high;
            let t = (high / 0.6).clamp(0.0, 1.0);
            let mix = 0.85 * t * t * (3.0 - 2.0 * t);
            std::array::from_fn(|i| light[i] * k * (1.0 - mix) + each[i] * mix)
        } else {
            light
        };
        fold(light).map(|x| x.powf(1.0 / 2.2))
    }
}
/// 값과 빛의 관계
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    /// 보통 영상
    Gamma,
    /// HDR10·돌비 비전
    Pq,
    /// 방송 HDR
    Hlg,
}

/// 보일 크기가 `shown` 인 영상을 놓을 자리. 넘치면 화면 밖까지 나간다. 고른 비율은 돌리기(`turn`) 전의 것이다
pub fn place(shown: (u32, u32), turn: u8, how: Fit, dst: (i32, i32)) -> (i32, i32, i32, i32) {
    match how {
        Fit::Original => fit(shown, dst),
        Fit::Ratio(r) => {
            let r = r.clamp(0.1, 10.0);
            let (r, dw, dh) = (if turn % 2 == 1 { 1.0 / r } else { r }, dst.0.max(0) as f64, dst.1.max(0) as f64);
            let (w, h) = if dw <= dh * r { (dw, dw / r) } else { (dh * r, dh) };
            let (w, h) = ((w + 1e-6) as i32, (h + 1e-6) as i32);
            ((dst.0 - w) / 2, (dst.1 - h) / 2, w, h)
        }
        Fit::Stretch => (0, 0, dst.0.max(0), dst.1.max(0)),
        Fit::Crop => {
            let (sw, sh, dw, dh) = (shown.0 as i64, shown.1 as i64, dst.0.max(0) as i64, dst.1.max(0) as i64);
            if sw == 0 || sh == 0 {
                return (0, 0, 0, 0);
            }
            let (w, h) = if dw * sh >= dh * sw { (dw, dw * sh / sw) } else { (dh * sw / sh, dh) };
            (((dw - w) / 2) as i32, ((dh - h) / 2) as i32, w as i32, h as i32)
        }
    }
}

/// 비율을 지켜 가운데에 맞춘 자리 (x, y, 폭, 높이)
pub fn fit(src: (u32, u32), dst: (i32, i32)) -> (i32, i32, i32, i32) {
    let (sw, sh, dw, dh) = (src.0 as i64, src.1 as i64, dst.0.max(0) as i64, dst.1.max(0) as i64);
    if sw == 0 || sh == 0 {
        return (0, 0, 0, 0);
    }
    let (w, h) = if dw * sh <= dh * sw { (dw, dw * sh / sw) } else { (dh * sw / sh, dh) };
    (((dw - w) / 2) as i32, ((dh - h) / 2) as i32, w as i32, h as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 왼쪽은 빨강, 오른쪽은 파랑인 그림
    fn halves(w: u32, h: u32, turn: u8) -> VideoFrame {
        let data = (0..w * h).flat_map(|i| if i % w < w / 2 { [255, 0, 0, 255] } else { [0, 0, 255, 255] }).collect();
        VideoFrame { width: w, height: h, planes: vec![Plane { width: w, height: h, channels: 4, wide: false }], data, color: Color::RGB, shown: if turn % 2 == 1 { (h, w) } else { (w, h) }, turn, serial: 1 }
    }
    #[test]
    fn makes_a_small_picture() {
        let at = |s: &Still, x: u32, y: u32| <[u8; 3]>::try_from(&s.rgb[((y * s.width + x) * 3) as usize..][..3]).unwrap();
        let (red, blue) = ([255, 0, 0], [0, 0, 255]);
        let s = halves(1920, 1080, 0).still().unwrap();
        assert_eq!((s.width, s.height, at(&s, 0, 0), at(&s, 383, 215)), (384, 216, red, blue));
        // 시계 방향으로 90도 돌리면 왼쪽이 위로 간다. 세로 영상은 가운데만
        let s = halves(1920, 1080, 1).still().unwrap();
        assert_eq!((s.width, s.height, at(&s, 200, 2), at(&s, 200, 213)), (384, 216, red, blue));
        let s = halves(1920, 1080, 2).still().unwrap();
        assert_eq!((at(&s, 0, 0), at(&s, 383, 0)), (blue, red));
        let s = halves(1920, 1080, 3).still().unwrap();
        assert_eq!((at(&s, 200, 2), at(&s, 200, 213)), (blue, red));
        let s = halves(64, 48, 0).still().unwrap();
        assert_eq!((s.width, s.height), (64, 36));
        assert!(halves(8, 8, 0).still().is_none() && !s.plain());
        assert!(Still { width: 2, height: 1, rgb: vec![3, 3, 3, 9, 9, 9] }.plain());
    }
    #[test]
    fn small_picture_keeps_hdr_in_range() {
        let pq = Color { curve: Curve::Pq, ..Color::RGB };
        let of = |v: f32| pq.shown([v; 3])[0];
        let (black, grey, white, top) = (of(0.0), of(0.4), of(0.58), of(0.75));
        assert!(black < 0.02 && black < grey && grey < white && white <= top && top <= 1.0 && white > 0.7, "{black} {grey} {white} {top}");
    }
    #[test]
    fn keeps_aspect_ratio() {
        assert_eq!(fit((1920, 1080), (1280, 720)), (0, 0, 1280, 720));
        assert_eq!(fit((1920, 1080), (1280, 1000)), (0, 140, 1280, 720));
        assert_eq!(fit((100, 200), (400, 200)), (150, 0, 100, 200));
        assert_eq!(fit((0, 10), (400, 200)), (0, 0, 0, 0));
        assert_eq!(fit((10, 10), (-1, 5)), (0, 2, 0, 0));
    }
    #[test]
    fn places_the_way_that_was_chosen() {
        let at = |how| place((1920, 1080), 0, how, (1200, 900));
        assert_eq!(at(Fit::Original), (0, 112, 1200, 675));
        assert_eq!(at(Fit::Ratio(4.0 / 3.0)), (0, 0, 1200, 900));
        assert_eq!(place((1080, 1920), 1, Fit::Ratio(16.0 / 9.0), (1600, 1600)), (350, 0, 900, 1600));
        assert_eq!(at(Fit::Crop), (-200, 0, 1600, 900));
        assert_eq!(at(Fit::Stretch), (0, 0, 1200, 900));
        assert_eq!(place((0, 0), 0, Fit::Crop, (10, 10)), (0, 0, 0, 0));
    }
}
