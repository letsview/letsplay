//! 소리의 빠르기만 바꾼다(음높이는 그대로). 짧은 토막을 겹쳐 잇되, 물결이 가장 잘 맞는 자리에서 잇는다(WSOLA)
use std::collections::VecDeque;

pub struct Tempo {
    channels: usize,
    /// 한 번에 내놓는 길이, 잇는 자리를 찾는 폭(채널마다의 표본 수)
    hop: usize,
    search: usize,
    /// 앞 토막이 이어졌더라면 나왔을 소리
    tail: Vec<f32>,
    /// 나아간 자리의 소수 부분
    part: f64,
    /// 만들었지만 아직 내보내지 않은 것
    made: VecDeque<f32>,
}

impl Tempo {
    pub fn new(rate: f64, channels: usize) -> Self {
        Self { channels, hop: (rate * 0.012) as usize, search: (rate * 0.015) as usize, tail: vec![], part: 0.0, made: VecDeque::new() }
    }
    pub fn clear(&mut self) {
        self.tail.clear();
        self.made.clear();
        self.part = 0.0;
    }
    /// 아직 내보내지 않은 표본 수(채널마다)
    pub fn waiting(&self) -> usize {
        self.made.len() / self.channels
    }
    /// 이어서 나올 소리를 꺼내지 않고 본다. 빠르기를 바꾸는 중이면 한 토막(hop)까지만 정확하다
    pub fn peek<'a>(&'a self, input: &'a VecDeque<f32>) -> impl Iterator<Item = f32> + 'a {
        let ahead = if self.tail.is_empty() { input.len() } else { 0 };
        self.made.iter().chain(&self.tail).chain(input.iter().take(ahead)).copied()
    }
    /// `input` 의 앞에서 꺼내 `out` 을 채운다. 채운 수와 꺼낸 수(채널마다)를 돌려준다. `last` = 더 올 것이 없다
    pub fn fill(&mut self, input: &mut VecDeque<f32>, out: &mut [f32], speed: f64, last: bool) -> (usize, usize) {
        let ch = self.channels;
        let mut used = 0;
        while self.made.len() < out.len() {
            if speed == 1.0 && self.tail.is_empty() {
                let n = (out.len() - self.made.len()).min(input.len());
                self.made.extend(input.drain(..n));
                used += n / ch;
                break;
            }
            let real = input.len();
            let need = self.search + self.hop * 2;
            if input.len() < need * ch {
                if !last || input.is_empty() {
                    break;
                }
                input.resize(need * ch, 0.0);
            }
            let at = if self.tail.is_empty() { 0 } else { self.best(input) };
            for i in 0..self.hop {
                let k = i as f32 / self.hop as f32;
                for c in 0..ch {
                    let new = input[(at + i) * ch + c];
                    self.made.push_back(self.tail.get(i * ch + c).map_or(new, |old| old * (1.0 - k) + new * k));
                }
            }
            let step = if speed == 1.0 {
                self.tail.clear(); // 보통 빠르기로 돌아왔다 — 이은 자리부터 그대로 내보낸다
                at + self.hop
            } else {
                self.tail.clear();
                self.tail.extend(input.range((at + self.hop) * ch..(at + self.hop * 2) * ch));
                let s = self.hop as f64 * speed + self.part;
                self.part = s.fract();
                s as usize
            };
            let n = (step * ch).min(input.len());
            input.drain(..n);
            if real < need * ch {
                input.truncate(real.saturating_sub(n)); // 끝에 덧댄 것은 남기지 않는다
            }
            used += n / ch;
        }
        let n = out.len().min(self.made.len());
        out.iter_mut().zip(self.made.drain(..n)).for_each(|(o, s)| *o = s);
        (n / ch, used)
    }
    /// tail 과 가장 닮은 자리. 성기게 찾은 뒤 둘레를 촘촘히 본다
    fn best(&self, input: &VecDeque<f32>) -> usize {
        let ch = self.channels;
        let mono = |i: usize| -> f32 { (0..ch).map(|c| input[i * ch + c]).sum() };
        let want: Vec<f32> = self.tail.chunks(ch).map(|c| c.iter().sum()).collect();
        let have: Vec<f32> = (0..self.search + self.hop).map(mono).collect();
        let score = |at: usize, skip: usize| {
            let (mut dot, mut size) = (0.0f32, 1e-9f32);
            for i in (0..self.hop).step_by(skip) {
                dot += want[i] * have[at + i];
                size += have[at + i] * have[at + i];
            }
            dot / size.sqrt()
        };
        let top = |r: &mut dyn Iterator<Item = usize>, skip| r.max_by(|a, b| score(*a, skip).total_cmp(&score(*b, skip))).unwrap_or(0);
        let rough = top(&mut (0..=self.search).step_by(6), 4);
        top(&mut (rough.saturating_sub(6)..=(rough + 6).min(self.search)), 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 440Hz 를 이 빠르기로 → (길이의 비, 주파수, 이웃한 표본의 가장 큰 차이)
    fn play(speeds: &[f64]) -> (f64, f64, f32) {
        let mut input: VecDeque<f32> = (0..96000).flat_map(|i| [(i as f64 * 440.0 * std::f64::consts::TAU / 48000.0).sin() as f32; 2]).collect();
        let (mut t, mut all) = (Tempo::new(48000.0, 2), vec![]);
        for n in 0.. {
            let mut out = [0.0; 1024];
            let (got, _) = t.fill(&mut input, &mut out, speeds[n % speeds.len()], false);
            all.extend(out[..got * 2].chunks(2).map(|c| c[0]));
            if got < 512 {
                break;
            }
        }
        let up = all.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64;
        (all.len() as f64 / 96000.0, up / (all.len() as f64 / 48000.0), all.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max))
    }
    #[test]
    fn changes_the_pace_but_not_the_pitch() {
        for speed in [0.5, 0.75, 1.0, 1.25, 2.0, 4.0] {
            let (length, pitch, jump) = play(&[speed]);
            assert!((length * speed - 1.0).abs() < 0.03, "{speed}배: 길이 {length}");
            assert!((pitch - 440.0).abs() < 5.0, "{speed}배: {pitch}Hz");
            assert!(jump < 0.09, "{speed}배: 튀는 소리 {jump}"); // 440Hz 자체가 0.058
        }
        // 누르고 있기: 오가도 튀지 않는다
        let (_, pitch, jump) = play(&[1.0, 2.0, 2.0, 1.0, 1.0]);
        assert!((pitch - 440.0).abs() < 5.0 && jump < 0.09, "{pitch}Hz {jump}");
    }
    #[test]
    fn plays_to_the_very_end() {
        let (mut t, mut input, mut out) = (Tempo::new(48000.0, 1), VecDeque::from(vec![0.5; 5000]), [0.0; 480]);
        let mut n = 0;
        while !input.is_empty() {
            assert!(t.fill(&mut input, &mut out, 2.0, true).0 > 0);
            n += 1;
        }
        assert!((4..=7).contains(&n), "{n}");
    }
}
