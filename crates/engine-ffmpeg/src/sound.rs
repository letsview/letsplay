//! 장치로 갈 소리와 재생 시계. 소리가 있으면 실제로 들리는 자리가 곧 시계고, 없으면 PC 의 시계로 간다
use crate::tempo::Tempo;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct Sound {
    ring: VecDeque<f32>,
    /// ring 맨 앞 표본의 시각
    next: f64,
    rate: f64,
    channels: usize,
    /// 장치로 나가고 있나. 아니면 시계만 쓴다
    pub device: bool,
    /// 더 올 소리가 없다. 남은 것이 떨어져도 시계는 간다
    ended: bool,
    /// 끝난 소리의 마지막 시각
    last: f64,
    paused: bool,
    /// 네트워크가 늦어 모이기를 기다린다. 멈춘 것과 같다
    starved: bool,
    /// 첫 그림이 준비되기 전에는 소리를 내지 않는다
    go: bool,
    volume: f32,
    /// 영상마다 다른 소리 크기를 맞추는 배수
    even: f32,
    /// 지금 내고 있는 크기. 음량을 바꾸면 따라간다
    ramp: f32,
    /// 조용하다가 다시 낼 때 0 에서 1 로. 물결 한가운데서 시작하면 딱 소리가 난다
    fade: f32,
    /// 뚝 끊은 자리에서 이어질 소리를 0 까지 줄인 것. 끊은 뒤에 이것만 더 나간다
    rest: VecDeque<f32>,
    /// rest 가 다 들리는 때
    quiet: Instant,
    /// `at` 에 `pos` 를 지나 `pace` 빠르기로 간다. 멈췄으면 늘 pos
    pos: f64,
    at: Instant,
    pace: f64,
    /// 장치에 건넸지만 아직 들리지 않는 조각들의 (at, pos, pace). 빠르기를 바꿔도 건넨 것은 옛 빠르기로 들린다
    coming: VecDeque<(Instant, f64, f64)>,
    running: bool,
    filled: Instant,
    speed: f64,
    tempo: Tempo,
    /// 소리를 영상보다 이만큼 늦춘다(초)
    delay: f64,
}

/// 장치가 이만큼 소리를 가져가지 않으면(뽑힌 장치) PC 의 시계로 간다
const LOST: Duration = Duration::from_millis(700);
/// 소리를 이만큼에 걸쳐 키우며 시작하고 줄이며 멈춘다(초)
const FADE: f64 = 0.01;

impl Default for Sound {
    fn default() -> Self {
        let t = Instant::now();
        Self { ring: VecDeque::new(), next: 0.0, rate: 48000.0, channels: 2, device: false, ended: false, last: 0.0, paused: false, starved: false, go: false, volume: 1.0, even: 1.0, ramp: 1.0, fade: 0.0, rest: VecDeque::new(), quiet: t, pos: 0.0, at: t, pace: 1.0, coming: VecDeque::new(), running: false, filled: t, speed: 1.0, tempo: Tempo::new(48000.0, 2), delay: 0.0 }
    }
}

impl Sound {
    pub fn format(&mut self, rate: u32, channels: u16) {
        (self.rate, self.channels) = (rate as f64, channels.max(1) as usize);
        self.tempo = Tempo::new(self.rate, self.channels);
    }
    /// 1 이 원래 크기인 음량을 귀에 고르게 들리는 크기로(libmpv 와 같은 곡선)
    pub fn volume(&mut self, v: f64) {
        self.volume = v.clamp(0.0, lp_core::MAX_VOLUME).powi(3) as f32;
    }
    pub fn gain(&mut self, db: f64) {
        self.even = 10f64.powf(db / 20.0) as f32;
    }
    pub fn speed(&mut self, speed: f64) {
        self.speed = speed;
        if !self.device {
            self.hold(self.now());
            self.pace = speed;
        }
    }
    /// 시계를 여기서 다시 잰다
    fn hold(&mut self, pos: f64) {
        (self.pos, self.at) = (pos, Instant::now());
        self.coming.clear();
    }
    pub fn pace(&self) -> f64 {
        self.speed
    }
    /// 이미 쌓인 것도 그만큼 밀거나 버린다
    pub fn delay(&mut self, seconds: f64) {
        let by = seconds - self.delay;
        self.delay = seconds;
        if by > 0.0 {
            self.silence(by);
        } else {
            let n = (-by * self.rate).round() as usize * self.channels;
            self.ring.truncate(self.ring.len().saturating_sub(n));
        }
    }
    /// 다른 자리에서 다시 시작한다. 첫 그림이 나올 때까지 멈춰 있는다
    pub fn restart(&mut self, at: f64) {
        self.cut();
        self.ring.clear();
        self.tempo.clear();
        self.coming.clear();
        (self.next, self.pos, self.running, self.go, self.ended, self.starved) = (at, at, false, false, false, false);
    }
    /// 내던 소리를 여기서 끊는다. 바로 이어서 다시 내면 둘이 겹쳐 끊긴 티가 나지 않는다
    fn cut(&mut self) {
        let (n, from) = ((FADE * self.rate) as usize, self.ramp * std::mem::take(&mut self.fade));
        if from > 0.0 {
            let ch = self.channels;
            self.rest = self.tempo.peek(&self.ring).take(n * ch).enumerate().map(|(i, s)| s * from * (1.0 - (i / ch + 1) as f32 / n as f32)).collect();
        }
    }
    /// 그만둔다. 장치는 [`Self::silent`] 뒤에 닫는다
    pub fn hush(&mut self) {
        self.cut();
        self.go = false;
    }
    /// 끊은 소리가 끝까지 들렸다
    pub fn silent(&self) -> bool {
        self.rest.is_empty() && self.quiet <= Instant::now()
    }
    /// 첫 그림이 `pts` 에 준비됐다
    pub fn go(&mut self, pts: f64) {
        if !self.go {
            self.go = true;
            self.filled = Instant::now();
            self.set(pts);
        }
    }
    /// 시계를 여기로. 소리가 있으면 소리가 정한다
    pub fn set(&mut self, pts: f64) {
        if !self.device {
            self.hold(pts);
            (self.pace, self.running) = (self.speed, !self.still());
        }
    }
    pub fn pause(&mut self, paused: bool) {
        self.settle(paused, self.starved);
    }
    pub fn starve(&mut self, starved: bool) {
        self.settle(self.paused, starved);
    }
    pub fn starved(&self) -> bool {
        self.starved
    }
    fn still(&self) -> bool {
        self.paused || self.starved
    }
    fn settle(&mut self, paused: bool, starved: bool) {
        let (before, still) = (self.still(), paused || starved);
        if before != still {
            if still {
                self.cut();
            }
            self.hold(self.now());
            self.filled = Instant::now();
            self.running = !still && self.go && !self.device;
        }
        (self.paused, self.starved) = (paused, starved);
    }
    pub fn now(&self) -> f64 {
        if !self.running {
            return self.pos;
        }
        let n = Instant::now();
        let (at, pos, pace) = self.coming.iter().rev().find(|c| c.0 <= n).copied().unwrap_or((self.at, self.pos, self.pace));
        let p = pos + (n.saturating_duration_since(at).as_secs_f64() - at.saturating_duration_since(n).as_secs_f64()) * pace;
        // 장치가 살아 있으면 건넨 소리보다 앞서가지 않는다
        if self.device && self.filled.elapsed() < LOST { p.min(self.next.max(self.pos)) } else { p }
    }
    /// 더 올 소리가 없다
    pub fn finish(&mut self) {
        (self.ended, self.last) = (true, self.end());
    }
    /// 끝까지 들렸다
    pub fn heard_all(&self) -> bool {
        self.ended && self.now() >= self.last - 0.01
    }
    /// 장치가 소리를 가져가지 않으면 그만큼 버려 영상은 이어지게 한다
    pub fn rescue(&mut self) {
        if !self.device || !self.go || self.still() || self.filled.elapsed() < LOST {
            return;
        }
        if !self.running {
            self.hold(self.pos);
            (self.pace, self.running) = (self.speed, true);
        }
        let n = ((self.now() - self.next).max(0.0) * self.rate) as usize;
        self.ring.drain(..(n * self.channels).min(self.ring.len()));
        self.next += n as f64 / self.rate;
    }
    pub fn going(&self) -> bool {
        self.go
    }
    pub fn rate(&self) -> f64 {
        self.rate
    }
    pub fn channels(&self) -> usize {
        self.channels
    }
    /// 쌓인 소리의 초
    pub fn stored(&self) -> f64 {
        (self.ring.len() / self.channels) as f64 / self.rate
    }
    /// 다음에 올 소리의 시각
    pub fn end(&self) -> f64 {
        self.next + self.stored()
    }
    /// 소리를 잇는다. 시각이 비면 조용한 소리로 채우고, 겹치면 버린다
    pub fn push(&mut self, pts: f64, data: &[f32], live: bool) {
        let mut data = data;
        let pts = if pts < 0.0 { pts } else { pts + self.delay };
        let gap = if pts < 0.0 { 0.0 } else { pts - self.end() };
        if live || gap > 30.0 {
            if gap.abs() > 0.3 {
                self.ring.clear();
                self.next = pts;
            }
        } else if gap > 0.05 {
            self.silence(gap);
        } else if gap < -0.05 {
            data = &data[(((-gap * self.rate).round() as usize) * self.channels).min(data.len())..];
        }
        self.ring.extend(data);
        // 실시간은 밀리면 지난 것을 버리고 따라간다
        if live && self.stored() > 0.6 {
            let n = ((self.stored() - 0.2) * self.rate) as usize;
            self.ring.drain(..n * self.channels);
            self.next += n as f64 / self.rate;
        }
    }
    pub fn silence(&mut self, seconds: f64) {
        let n = (seconds * self.rate).round() as usize * self.channels;
        self.ring.extend(std::iter::repeat_n(0.0, n));
    }
    /// 장치가 달라는 만큼. `delay` 뒤에 들린다
    pub fn fill(&mut self, out: &mut [f32], delay: Duration) {
        self.make(out, delay);
        let n = out.len().min(self.rest.len());
        if n > 0 {
            out.iter_mut().zip(self.rest.drain(..n)).for_each(|(o, s)| *o += s);
            self.quiet = self.filled + delay + Duration::from_secs_f64((n / self.channels) as f64 / self.rate);
        }
    }
    fn make(&mut self, out: &mut [f32], delay: Duration) {
        self.filled = Instant::now();
        out.fill(0.0);
        if self.still() || !self.go {
            return;
        }
        // 만들어 두고 못 내보낸 것이 먼저 나간다
        let start = self.next - self.tempo.waiting() as f64 / self.rate * self.speed;
        let (n, used) = self.tempo.fill(&mut self.ring, out, self.speed, self.ended);
        self.next += used as f64 / self.rate;
        if n == 0 && !self.ended {
            // 소리가 늦는다 — 시계도 기다린다
            self.hold(self.now());
            (self.running, self.fade) = (false, 0.0);
            return;
        }
        let new = (self.filled + delay, start, self.speed);
        if !self.running {
            (self.at, self.pos, self.pace) = new;
            self.running = true;
        } else {
            while let Some(c) = self.coming.pop_front_if(|c| c.0 <= self.filled) {
                (self.at, self.pos, self.pace) = c;
            }
            self.coming.push_back(new);
        }
        // 크기가 확 바뀌면 딱 소리가 난다
        let to = self.volume * self.even;
        if self.fade == 0.0 {
            self.ramp = to; // 앞에 나던 소리가 없으니 처음부터 이 크기다
        }
        let (step, rise) = ((to - self.ramp) / n.max(1) as f32, (1.0 / (FADE * self.rate)) as f32);
        for frame in out[..n * self.channels].chunks_mut(self.channels) {
            self.ramp += step;
            self.fade = (self.fade + rise).min(1.0);
            frame.iter_mut().for_each(|o| *o *= self.ramp * self.fade);
        }
        self.ramp = to;
        if n * self.channels < out.len() {
            self.fade = 0.0; // 모자라 끊겼다
        }
        if self.ended {
            self.next += (out.len() / self.channels - n) as f64 / self.rate * self.speed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound() -> Sound {
        let mut s = Sound { device: true, ..Default::default() };
        s.format(1000, 1);
        s
    }
    const NOW: Duration = Duration::ZERO;

    #[test]
    fn the_clock_is_what_is_heard() {
        let mut s = sound();
        s.restart(10.0);
        s.push(10.0, &[0.5; 200], false);
        let mut out = [9.0; 100];
        s.fill(&mut out, NOW);
        assert_eq!((out[0], s.now()), (0.0, 10.0), "그림보다 소리가 먼저 나감");
        s.go(10.0);
        s.fill(&mut out, Duration::from_millis(50));
        assert_eq!(out[99], 0.5);
        assert!(s.now() < 9.96, "아직 들리지 않는 것을 들린다고 함: {}", s.now());
        s.fill(&mut out, NOW);
        assert!((10.09..10.15).contains(&s.now()));
        // 소리가 떨어지면 시계도 선다
        s.fill(&mut out, NOW);
        let p = s.now();
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!((out[0], s.now()), (0.0, p));
        // 끝난 것이면 계속 간다
        s.finish();
        s.fill(&mut out, NOW);
        std::thread::sleep(Duration::from_millis(30));
        assert!(s.now() > p);
    }
    #[test]
    fn fills_gaps_and_drops_overlaps() {
        let mut s = sound();
        s.restart(0.0);
        s.push(0.5, &[1.0; 100], false); // 소리가 0.5초 늦게 시작하는 영상
        assert!((s.end() - 0.6).abs() < 1e-6 && s.ring[499] == 0.0 && s.ring[500] == 1.0);
        s.push(0.4, &[1.0; 300], false);
        assert!((s.end() - 0.7).abs() < 1e-6, "겹친 것을 두 번 냄: {}", s.end());
        s.push(-1.0, &[1.0; 100], false); // 시각을 모르면 그냥 잇는다
        assert!((s.end() - 0.8).abs() < 1e-6);
    }
    #[test]
    fn pauses_and_changes_volume() {
        let mut s = sound();
        s.restart(0.0);
        s.go(0.0);
        s.push(0.0, &[1.0; 400], false);
        let mut out = [0.0; 100];
        s.fill(&mut out, NOW);
        s.volume(0.5);
        s.fill(&mut out, NOW);
        assert!((out[99] - 0.125).abs() < 1e-4 && out[0] > 0.9, "한 번에 바뀌면 딱 소리가 난다");
        s.pause(true);
        let p = s.now();
        s.fill(&mut out, NOW);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!((out[50], s.now(), s.stored()), (0.0, p, 0.2));
        s.pause(false);
        s.fill(&mut out, NOW);
        assert!((out[50] - 0.125).abs() < 1e-4);
        // 증폭은 125% 까지
        s.volume(9.0);
        s.push(s.end(), &[0.1; 200], false);
        (0..2).for_each(|_| s.fill(&mut out, NOW));
        assert!((out[50] - 0.1 * 1.25f32.powi(3)).abs() < 1e-4, "{}", out[50]);
    }
    /// 시작하는 소리는 정한 크기를 넘지 않고, 앞에 듣던 크기가 묻어나지 않고, 0 에서 커진다
    #[test]
    fn starts_softly_at_the_right_volume() {
        let mut s = sound();
        s.volume(0.5);
        let mut out = [0.0; 100];
        let starts = |out: &[f32], to: f32, what: &str| {
            assert!(out[0] <= to * 0.11, "{what}: {} 에서 시작", out[0]);
            assert!(out.iter().all(|x| *x <= to * 1.001), "{what}: 정한 크기를 넘음");
            assert!((out[10] - to).abs() < 1e-4 && (out[99] - to).abs() < 1e-4, "{what}: {}", out[10]);
        };
        s.restart(3.0);
        s.push(3.0, &[1.0; 500], false);
        s.go(3.0);
        s.fill(&mut out, NOW);
        starts(&out, 0.125, "켜고 처음");
        s.fill(&mut out, NOW);
        assert!((out[0] - 0.125).abs() < 1e-4, "이어지는 소리가 흔들림");
        s.pause(true);
        s.fill(&mut out, NOW);
        s.pause(false);
        s.fill(&mut out, NOW);
        starts(&out, 0.125, "멈췄다 다시");
        s.gain(-20.0);
        s.restart(0.0);
        s.fill(&mut out, NOW); // 앞의 소리가 줄며 끝난다
        assert!(out[0] > 0.1 && out[10] == 0.0);
        s.push(0.0, &[1.0; 150], false);
        s.go(0.0);
        s.fill(&mut out, NOW);
        starts(&out, 0.0125, "다음 영상");
        s.fill(&mut out, NOW); // 반만 있다
        s.push(-1.0, &[1.0; 100], false);
        s.fill(&mut out, NOW);
        starts(&out, 0.0125, "끊겼다 다시");
    }
    /// 멈추거나 옮겨도 물결이 뚝 끊기지 않고, 멈춘 자리도 그대로다
    #[test]
    fn stops_without_a_click() {
        const RATE: usize = 48000;
        let wave = |i: usize| (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin();
        let steepest = |v: &[f32]| v.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        let natural = 0.0577; // 440Hz 물결 자체의 가장 가파른 곳
        for speed in [1.0, 1.5] {
            for (what, len) in [("멈춤", 1000), ("옮김", 1000), ("멈췄다 바로", 1000), ("작은 조각", 200)] {
                let mut s = Sound { device: true, ..Default::default() };
                s.format(RATE as u32, 2);
                s.restart(0.0);
                s.push(0.0, &(0..RATE * 2).map(|i| wave(i / 2)).collect::<Vec<_>>(), false);
                s.speed(speed);
                s.go(0.0);
                let mut heard = vec![];
                let play = |s: &mut Sound, heard: &mut Vec<f32>, n: usize| {
                    for _ in 0..n {
                        let mut out = vec![0.0; len * 2];
                        s.fill(&mut out, NOW);
                        heard.extend(out);
                    }
                };
                play(&mut s, &mut heard, 5);
                let (left, waiting) = (s.stored(), s.tempo.waiting());
                match what {
                    "옮김" => s.restart(0.5),
                    "멈췄다 바로" => {
                        s.pause(true);
                        s.pause(false);
                    }
                    _ => s.pause(true),
                }
                play(&mut s, &mut heard, 4);
                let step = steepest(&heard);
                assert!(step < natural * 1.3, "{speed}배속 {what}: 한 번에 {step} 만큼 뜀");
                if what == "멈춤" || what == "작은 조각" {
                    assert_eq!((s.stored(), s.tempo.waiting()), (left, waiting), "멈춘 자리가 밀림");
                    assert!(heard[heard.len() - 200..].iter().all(|x| *x == 0.0), "멈췄는데 소리가 남음");
                    s.pause(false);
                    play(&mut s, &mut heard, 3);
                    assert!(steepest(&heard) < natural * 1.3, "{speed}배속 {what} 뒤에 이을 때 뜀");
                }
            }
        }
    }
    #[test]
    fn the_clock_follows_the_speed() {
        let mut s = sound();
        s.restart(0.0);
        s.push(0.0, &[0.5; 2000], false);
        s.go(0.0);
        s.speed(2.0);
        let mut out = [0.0; 100];
        for i in 0..5 {
            s.fill(&mut out, NOW);
            let p = s.now();
            assert!((p - i as f64 * 0.2).abs() < 0.04, "{i}: {p}");
        }
        std::thread::sleep(Duration::from_millis(40));
        assert!(s.now() > 0.86, "{}", s.now());
        // 소리가 없으면 PC 의 시계가 그만큼 빨리 간다
        let mut s = Sound::default();
        s.go(0.0);
        s.speed(4.0);
        std::thread::sleep(Duration::from_millis(50));
        assert!((0.2..0.4).contains(&s.now()));
    }
    #[test]
    fn what_was_handed_over_keeps_its_speed() {
        let mut s = sound();
        s.restart(0.0);
        s.push(0.0, &[0.5; 2000], false);
        s.go(0.0);
        s.speed(2.0);
        let mut out = [0.0; 100];
        let late = Duration::from_millis(100);
        s.fill(&mut out, late);
        assert!((s.now() + 0.2).abs() < 0.02, "{}", s.now());
        s.speed(1.0);
        s.fill(&mut out, late * 2);
        std::thread::sleep(Duration::from_millis(150));
        assert!((0.08..0.13).contains(&s.now()), "{}", s.now()); // 0.05초 동안 2배속
        std::thread::sleep(Duration::from_millis(100));
        assert!((0.22..0.29).contains(&s.now()), "{}", s.now());
    }
    #[test]
    fn shifts_what_is_already_stored() {
        let mut s = sound();
        s.restart(0.0);
        s.push(0.0, &[1.0; 300], false);
        s.delay(0.05);
        s.push(0.3, &[1.0; 100], false);
        assert_eq!(s.ring.iter().filter(|x| **x == 0.0).count(), 50);
        assert!((s.end() - 0.45).abs() < 1e-6);
        s.delay(-0.05);
        s.push(0.4, &[1.0; 100], false);
        assert!((s.end() - 0.45).abs() < 1e-6 && s.ring.len() == 450);
    }
    #[test]
    fn goes_on_when_the_device_is_gone() {
        let mut s = sound();
        s.restart(0.0);
        s.push(0.0, &[1.0; 1000], false);
        s.go(0.0);
        s.rescue();
        assert_eq!((s.now(), s.stored()), (0.0, 1.0));
        s.filled -= LOST;
        s.rescue();
        std::thread::sleep(Duration::from_millis(60));
        s.rescue();
        assert!(s.now() > 0.05 && s.stored() < 0.95);
        s.finish();
        assert!(!s.heard_all());
        s.at -= Duration::from_secs(1);
        assert!(s.heard_all());
    }
    #[test]
    fn runs_by_itself_without_a_device() {
        let mut s = Sound::default();
        s.restart(5.0);
        assert_eq!(s.now(), 5.0);
        s.go(5.0);
        std::thread::sleep(Duration::from_millis(30));
        assert!(s.now() >= 5.03);
        s.pause(true);
        let p = s.now();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(s.now(), p);
    }
}
