use crate::PlayError;
use std::time::Duration;

/// 장치가 받는 소리의 모양. 표본은 -1..1 의 f32 이고 채널끼리 번갈아 놓인다
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub rate: u32,
    pub channels: u16,
}

/// 장치가 달라고 할 때마다 끝까지 채운다. 뒤의 값은 이 조각의 첫 소리가 실제로 들릴 때까지 남은 시간.
/// 소리 스레드에서 불리므로 오래 붙잡지 말 것
pub type AudioFill = Box<dyn FnMut(&mut [f32], Duration) + Send>;

/// 소리가 나가는 곳. 스스로 소리를 내지 못하는 엔진(FFmpeg)이 쓴다 — libmpv 는 직접 내보낸다
pub trait AudioOutput: Send + Sync {
    /// 기본 장치를 열고 바로 흘린다. 모양은 장치가 정한다. 돌려준 것을 버리면 닫힌다
    fn open(&self, source: &mut dyn FnMut(AudioFormat) -> AudioFill) -> Result<Box<dyn AudioStream>, PlayError>;
}
/// 열려 있는 장치
pub trait AudioStream: Send {}
