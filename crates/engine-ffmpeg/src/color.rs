//! 영상이 스스로 밝힌 색 정보(H.273 번호)를, 그리는 쪽이 쓰는 셈법([`Color`])으로 옮긴다.
use crate::Shape;
use lp_core::{Color, Curve};

pub fn color(s: &Shape) -> Color {
    let curve = match s.curve {
        16 => Curve::Pq,
        18 => Curve::Hlg,
        _ => Curve::Gamma,
    };
    let gamut = match s.primaries {
        // 넓은 색 영역(BT.2020, P3)의 빛을 보통 화면(BT.709)의 빛으로
        9 => Some([[1.6605, -0.5876, -0.0729], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1188]]),
        11 | 12 => Some([[1.2249, -0.2249, 0.0], [-0.0420, 1.0420, 0.0], [-0.0197, -0.0786, 1.0983]]),
        _ => None,
    };
    // 밝기를 밝히지 않은 HDR 은 대개 1000 nit 에 맞춰 만든다
    let peak = if curve == Curve::Pq && s.peak > 0.0 { s.peak.clamp(203.0, 10000.0) as f32 } else { 1000.0 };
    if s.planes == 0 {
        return Color { curve, gamut, peak, ..Color::RGB };
    }
    // 빨강과 파랑이 밝기에 차지하는 몫
    let (kr, kb) = match s.matrix {
        1 => (0.2126, 0.0722),
        4 => (0.30, 0.11),
        5 | 6 => (0.299, 0.114),
        7 => (0.212, 0.087),
        9 | 10 | 14 => (0.2627, 0.0593),
        _ if s.w >= 1280 || s.h > 576 => (0.2126, 0.0722),
        _ => (0.299, 0.114),
    };
    let kg = 1.0 - kr - kb;
    // 텍스처에서 읽은 0~1 을 밝기 0~1, 색차 -0.5~0.5 로
    let read = if s.bytes == 2 { 65535.0 } else { 255.0 } / f64::from(1 << s.shift);
    let step = f64::from(1 << (s.depth - 8));
    let top = f64::from((1u32 << s.depth) - 1);
    let mid = f64::from(1u32 << (s.depth - 1));
    let (black, y, c) = if s.full != 0 { (0.0, read / top, read / top) } else { (16.0 * step, read / (219.0 * step), read / (224.0 * step)) };
    let rows = [[0.0, 2.0 * (1.0 - kr)], [-2.0 * kb * (1.0 - kb) / kg, -2.0 * kr * (1.0 - kr) / kg], [2.0 * (1.0 - kb), 0.0]];
    let rgb = rows.map(|[u, v]| [y as f32, (u * c) as f32, (v * c) as f32]);
    let add = rows.map(|[u, v]| (-(black / read) * y - (mid / read) * c * (u + v)) as f32);
    // 색차는 대개 화소의 왼쪽(HDR 은 왼쪽 위)에 맞춰 줄여 놓았다. 0 = 안 밝힘
    let left = s.sub[0] > 0 && matches!(s.chroma, 0 | 1 | 3 | 5);
    let top = s.sub[1] > 0 && matches!(s.chroma, 3 | 4);
    let chroma = (if left { 0.5 / s.w as f32 } else { 0.0 }, if top { 0.5 / s.h as f32 } else { 0.0 });
    Color { rgb, add, curve, gamut, peak, chroma }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_rgb(s: &Shape, raw: [f32; 3]) -> [i32; 3] {
        let c = color(s);
        let max = if s.bytes == 2 { 65535.0 } else { 255.0 };
        std::array::from_fn(|i| ((0..3).map(|k| c.rgb[i][k] * raw[k] / max).sum::<f32>() + c.add[i]).clamp(0.0, 1.0).mul_add(255.0, 0.5) as i32)
    }
    fn shape(depth: i32, shift: i32, matrix: i32, full: i32) -> Shape {
        Shape { w: 1920, h: 1080, planes: 3, bytes: if depth + shift > 8 { 2 } else { 1 }, depth, shift, matrix, full, sub: [1, 1], ..Default::default() }
    }

    #[test]
    fn known_colors_come_out() {
        for (raw, rgb) in [([16.0, 128.0, 128.0], [0, 0, 0]), ([235.0, 128.0, 128.0], [255, 255, 255]), ([63.0, 102.0, 240.0], [255, 0, 0]), ([32.0, 240.0, 118.0], [0, 0, 255])] {
            let got = to_rgb(&shape(8, 0, 1, 0), raw);
            assert!(got.iter().zip(rgb).all(|(a, b)| (a - b).abs() <= 2), "{raw:?} → {got:?}, 바란 것 {rgb:?}");
        }
        assert_eq!(to_rgb(&shape(8, 0, 1, 1), [255.0, 128.0, 128.0])[1], 255);
        // 10비트: 낮은 자리에 담은 것과 높은 자리에 담은 것(하드웨어)이 같다
        let low = to_rgb(&shape(10, 0, 9, 0), [500.0, 600.0, 400.0]);
        assert_eq!(low, to_rgb(&shape(10, 6, 9, 0), [500.0 * 64.0, 600.0 * 64.0, 400.0 * 64.0]));
        assert_eq!(to_rgb(&shape(10, 0, 9, 0), [940.0, 512.0, 512.0]), [255; 3]);
        // 안 밝힌 것은 크기로 짐작한다
        assert_eq!(color(&shape(8, 0, 2, 0)).rgb, color(&shape(8, 0, 1, 0)).rgb);
        assert_eq!(color(&Shape { w: 720, h: 480, ..shape(8, 0, 2, 0) }).rgb, color(&shape(8, 0, 6, 0)).rgb);
    }
}
