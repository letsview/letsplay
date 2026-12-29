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
