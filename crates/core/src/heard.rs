//! 재생하면서 소리 크기를 잰다 — 통째로 내려받아 미리 잴 수 없는 서버의 영상에 쓴다
use crate::Loudness;

/// 한 칸의 초
const SLOT: f64 = 0.2;

/// 영상의 어디를 어떤 크기로 들었나. 같은 자리를 다시 들어도 두 번 세지 않는다
#[derive(Default)]
pub struct Heard {
    /// 칸마다의 세기. 음수 = 아직 듣지 않음
    slots: Vec<f32>,
    /// 가장 큰 순간(dBFS)
    peak: Option<f64>,
}
impl Heard {
    /// `at` 초 언저리의 크기(LUFS)와 최고점(dBFS)
    pub fn add(&mut self, at: f64, lufs: f64, peak: f64) {
        if !(0.0..1e6).contains(&at) {
            return;
        }
        let i = (at / SLOT) as usize;
        if i >= self.slots.len() {
            self.slots.resize(i + 1, -1.0);
        }
        self.slots[i] = if lufs.is_finite() { 10f64.powf(lufs / 10.0) as f32 } else { 0.0 };
        if peak.is_finite() {
            self.peak = Some(self.peak.map_or(peak, |p| p.max(peak)));
        }
    }
    /// 들은 초
    pub fn seconds(&self) -> f64 {
        self.slots.iter().filter(|s| **s >= 0.0).count() as f64 * SLOT
    }
    /// 들은 데까지의 크기. 조용한 곳은 빼고 평균을 낸다. 소리가 난 것이 `enough` 초가 안 되면 None
    pub fn loudness(&self, enough: f64) -> Option<Loudness> {
        let mean = |over: f64| {
            let (n, sum) = self.slots.iter().filter(|s| **s as f64 > over).fold((0, 0.0), |(n, sum), s| (n + 1, sum + *s as f64));
            (n > 0).then(|| (n as f64 * SLOT, sum / n as f64))
        };
        let (seconds, all) = mean(1e-7)?; // -70 LUFS
        let (_, loud) = mean((all / 10.0).max(1e-7))?;
        (seconds >= enough).then_some(Loudness { lufs: 10.0 * loud.log10(), peak: self.peak? })
    }
}

/// 풀린 소리에서 짧은 동안의 크기를 낸다. 재는 필터가 따로 없는 엔진이 쓴다
pub struct Ear {
    rate: f64,
    channels: usize,
    /// 채널마다 크기에 넣는 정도. 스테레오로 섞었을 때와 같게 — 저음은 빼고 옆과 뒤는 반
    weights: Vec<f64>,
    /// 귀에 들리는 대로 만드는 두 필터의 계수(b0 b1 b2 a1 a2)와 채널마다의 상태
    how: [[f64; 5]; 2],
    kept: Vec<[[f64; 2]; 2]>,
    /// 앞의 0.1초씩의 세기 넷 — 크기는 0.4초로 낸다(EBU R128)
    last: [f64; 4],
    parts: usize,
    sum: f64,
    peak: f32,
    frames: usize,
}
impl Ear {
    pub fn new(rate: f64, channels: usize) -> Self {
        let make = |f: f64, q: f64, b: &dyn Fn(f64) -> [f64; 3]| {
            let k = (std::f64::consts::PI * f / rate).tan();
            let a0 = 1.0 + k / q + k * k;
            let b = b(k);
            [b[0] / a0, b[1] / a0, b[2] / a0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0]
        };
        // ITU-R BS.1770 의 두 필터를 어느 표본 수에서나 쓰게 푼 값
        let (vh, q) = (10f64.powf(3.999843853973347 / 20.0), 0.7071752369554196);
        let vb = vh.powf(0.4996667741545416);
        let shelf = make(1681.974450955533, q, &|k| [vh + vb * k / q + k * k, 2.0 * (k * k - vh), vh - vb * k / q + k * k]);
        let q = 0.5003270373238773;
        let high = make(38.13547087602444, q, &|k| [1.0, -2.0, 1.0].map(|b| b * (1.0 + k / q + k * k)));
        let weights = (0..channels.max(1)).map(|i| match (channels, i) { (6 | 8, 3) => 0.0, (6 | 8, 4..) => 0.5, _ => 1.0 }).collect();
        Self { rate, weights, channels: channels.max(1), how: [shelf, high], kept: vec![Default::default(); channels.max(1)], last: [0.0; 4], parts: 0, sum: 0.0, peak: 0.0, frames: 0 }
    }
    /// 채널이 번갈아 든 소리를 받아, 0.1초마다 앞 0.4초의 (끝난 자리의 초, LUFS, dBFS)를 알린다. `end` 는 이 소리가 끝나는 자리
    pub fn hear(&mut self, data: &[f32], end: f64, mut tell: impl FnMut(f64, f64, f64)) {
        let frames = data.len() / self.channels;
        for (n, frame) in data.chunks_exact(self.channels).enumerate() {
            for ((s, kept), weight) in frame.iter().zip(&mut self.kept).zip(&self.weights) {
                self.peak = self.peak.max(s.abs());
                let mut x = *s as f64;
                for (h, z) in self.how.iter().zip(kept) {
                    let y = h[0] * x + z[0];
                    *z = [h[1] * x - h[3] * y + z[1], h[2] * x - h[4] * y];
                    x = y;
                }
                self.sum += x * x * weight;
            }
            self.frames += 1;
            if self.frames as f64 >= self.rate * 0.1 {
                // 모노는 양쪽에서 같이 난다
                self.last[self.parts % 4] = self.sum / self.frames as f64;
                self.parts += 1;
                let power = self.last.iter().sum::<f64>() / 4.0 * if self.channels == 1 { 2.0 } else { 1.0 };
                if self.parts < 4 {
                    (self.sum, self.frames) = (0.0, 0);
                    continue; // 최고점은 이어서 센다
                }
                tell(end - (frames - n - 1) as f64 / self.rate, -0.691 + 10.0 * power.max(1e-15).log10(), 20.0 * (self.peak as f64).max(1e-6).log10());
                (self.sum, self.peak, self.frames) = (0.0, 0.0, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_what_was_heard() {
        let mut h = Heard::default();
        assert_eq!(h.loudness(0.0), None);
        let mut hear = |from: usize, to: usize, lufs, peak| (from..to).for_each(|i| h.add(i as f64 * SLOT + 0.1, lufs, peak));
        hear(0, 10, -20.0, -9.0);
        hear(0, 10, -20.0, -12.0); // 되돌려 다시 들어도 한 번이다
        hear(100, 110, f64::NEG_INFINITY, f64::NEG_INFINITY);
        hear(110, 120, -45.0, -40.0); // 평균보다 한참 조용한 곳은 뺀다
        assert!((h.seconds() - 6.0).abs() < 1e-6);
        let l = h.loudness(4.0).unwrap();
        assert!((l.lufs + 20.0).abs() < 0.01 && l.peak == -9.0, "{l:?}");
        assert_eq!(h.loudness(4.5), None, "소리가 난 것은 4초다");
        h.add(f64::NAN, 0.0, 0.0);
        h.add(-1.0, 0.0, 0.0);
        assert_eq!(h.loudness(0.0), Some(l));
    }

    /// 5.1채널도 스테레오로 섞은 것과 같은 크기로 듣는다
    #[test]
    fn hears_surround_as_mixed() {
        let one = |on: usize| {
            let mut ear = Ear::new(48000.0, 6);
            let tone: Vec<f32> = (0..48000).flat_map(|i| (0..6).map(move |c| if c == on { (0.1 * (i as f64 / 48.0 * std::f64::consts::TAU).sin()) as f32 } else { 0.0 })).collect();
            let mut last = 0.0;
            ear.hear(&tone, 1.0, |_, lufs, _| last = lufs);
            last
        };
        let front = one(0);
        assert!((one(2) - front).abs() < 0.01 && (one(4) - front + 3.01).abs() < 0.01 && one(3) < -100.0, "{front} {} {} {}", one(2), one(3), one(4));
    }

    /// 1kHz 는 최고점과 같은 크기로 정해져 있다. 표본 수와 채널, 나눠 준 길이가 달라도 같다
    #[test]
    fn hears_a_tone() {
        for (rate, channels) in [(48000.0, 2), (44100.0, 1), (96000.0, 2)] {
            let mut ear = Ear::new(rate, channels);
            let tone: Vec<f32> = (0..rate as usize).flat_map(|i| vec![(0.1 * (i as f64 / rate * 1000.0 * std::f64::consts::TAU).sin()) as f32; channels]).collect();
            let (mut got, mut done) = (vec![], 0);
            for part in tone.chunks(777 * channels) {
                done += part.len() / channels;
                ear.hear(part, 5.0 + done as f64 / rate, |at, lufs, peak| got.push((at, lufs, peak)));
            }
            assert_eq!(got.len(), 7);
            for (i, (at, lufs, peak)) in got.iter().enumerate() {
                assert!((at - 5.4 - 0.1 * i as f64).abs() < 1e-3 && (lufs + 20.0).abs() < 0.15 && (peak + 20.0).abs() < 0.05, "{rate} {channels}: {got:?}");
            }
        }
    }
}
