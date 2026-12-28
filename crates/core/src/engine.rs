use crate::{Media, PlayError, VideoOutput};
use std::sync::Arc;

/// 재생 엔진. 명령은 바로 돌아오고 결과는 [`Event`] 로 온다(open 의 실패도 포함).
pub trait MediaEngine: Send {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    /// 영상이 나오는 곳. 한 번만 꺼낼 수 있다
    fn take_video(&mut self) -> Option<VideoOutput>;

    /// 열고 `start` 초부터 바로 재생한다. 재생 중이던 것은 닫는다. 탐색할 수 없는 엔진은 처음부터 재생한다
    fn open(&mut self, media: &Media, start: f64) -> Result<(), PlayError>;
    fn stop(&mut self) -> Result<(), PlayError>;
    fn set_paused(&mut self, paused: bool) -> Result<(), PlayError>;
    /// 처음부터 센 초
    fn seek(&mut self, _seconds: f64) -> Result<(), PlayError> {
        Err(unsupported("탐색"))
    }
    /// 0.0 ~ 1.0
    fn set_volume(&mut self, _volume: f64) -> Result<(), PlayError> {
        Err(unsupported("음량"))
    }
    fn set_speed(&mut self, _speed: f64) -> Result<(), PlayError> {
        Err(unsupported("배속"))
    }
    /// None = 끄기
    fn select_track(&mut self, _kind: TrackKind, _id: Option<i64>) -> Result<(), PlayError> {
        Err(unsupported("트랙 고르기"))
    }
    /// 켤 때와 설정을 바꿀 때 부른다. 재생 중에도 바로 적용한다. 모르는 것은 무시한다
    fn configure(&mut self, _options: &EngineOptions) -> Result<(), PlayError> {
        Ok(())
    }
    /// 자막을 화면 아래에서 이만큼(화면 높이의 0..0.5) 띄운다. 조작 화면이 자막을 가릴 때 쓴다. 자막이 없는 엔진은 무시한다
    fn set_subtitle_inset(&mut self, _fraction: f64) -> Result<(), PlayError> {
        Ok(())
    }
    /// 소리나 자막을 영상보다 늦춘다(초). 음수면 앞당긴다. 다음에 여는 것에도 남는다
    fn set_delay(&mut self, _kind: TrackKind, _seconds: f64) -> Result<(), PlayError> {
        Err(unsupported("싱크 조절"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineOptions {
    /// 그래픽 카드로 디코딩(되는 것만)
    pub hardware: bool,
    /// 1.0 = 보통
    pub subtitle_scale: f64,
}

fn unsupported(what: &str) -> PlayError {
    PlayError::new(crate::ErrorKind::Unsupported, format!("이 재생 엔진은 지원하지 않음: {what}"))
}

/// 화면은 이것을 보고 없는 기능을 숨긴다
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Capabilities {
    pub audio: bool,
    pub seek: bool,
    pub speed: bool,
    pub tracks: bool,
    pub delay: bool,
    pub hardware_decoding: bool,
}

/// 엔진의 아무 스레드에서나 불린다. 막지 말 것
pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Event {
    State(State),
    Position(f64),
    /// None = 길이를 모름(실시간)
    Duration(Option<f64>),
    Tracks(Vec<Track>),
    Video(VideoInfo),
    Error(PlayError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Idle,
    Opening,
    Playing,
    Paused,
    Buffering,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Track {
    pub kind: TrackKind,
    pub id: i64,
    pub title: Option<String>,
    pub language: Option<String>,
    pub codec: Option<String>,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// 쓰고 있는 하드웨어 가속 이름. None = CPU
    pub hardware: Option<String>,
}
