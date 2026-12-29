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
    /// 영상을 화면에 맞추는 법. 재생 중에도 바로 바뀌고, 다음에 여는 것에도 남는다
    fn set_fit(&mut self, _fit: Fit) -> Result<(), PlayError> {
        Err(unsupported("화면 비율"))
    }
    /// None = 끄기
    fn select_track(&mut self, _kind: TrackKind, _id: Option<i64>) -> Result<(), PlayError> {
        Err(unsupported("트랙 고르기"))
    }
    /// 재생 중인 것에 따로 있는 자막을 붙이고 고른다. 붙었으면 Tracks 로 알린다. 열 수 없으면 바로 실패를 돌려준다
    fn add_subtitle(&mut self, _file: &Media, _select: bool) -> Result<(), PlayError> {
        Err(unsupported("자막 파일"))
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

/// 영상을 화면에 맞추는 법
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// 영상의 비율대로. 남는 곳은 검게
    Original,
    /// 비율이 잘못 적힌 영상을 이 비율(가로/세로)로
    Ratio(f64),
    /// 비율은 두고 화면이 찰 때까지 키운다. 넘치는 곳은 잘린다
    Crop,
    /// 비율을 버리고 화면에 꽉 채운다
    Stretch,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EngineOptions {
    /// 그래픽 카드로 디코딩(되는 것만)
    pub hardware: bool,
    /// 작은 소리는 키우고 큰 소리는 줄인다. 앞을 미리 들어야 해서 실시간에는 쓰지 않는다
    pub level_sound: bool,
    pub subtitle: SubtitleStyle,
    /// 글자 자막은 엔진이 그리지 않는다. 화면이 [`Event::Subtitle`] 을 받아 그린다. 그림 자막은 그대로 엔진이 그린다
    pub subtitle_by_app: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleStyle {
    /// 1.0 = 보통
    pub scale: f64,
    /// 글꼴 이름. 비우면 시스템 기본. 없는 글자는 엔진이 다른 글꼴로 채운다
    pub font: String,
    pub bold: bool,
    /// "#RRGGBB"
    pub color: String,
    pub outline_color: String,
    /// 보통 크기의 글자(높이 46)를 기준으로 한 두께. 0 = 없음
    pub outline: f64,
    /// 글자 뒤 검은 상자의 짙기 0.0(없음) ~ 1.0
    pub background: f64,
    /// 모양이 정해진 자막(ASS)도 이 모양으로
    pub force: bool,
}
impl Default for SubtitleStyle {
    fn default() -> Self {
        Self { scale: 1.0, font: String::new(), bold: false, color: "#FFFFFF".into(), outline_color: "#000000".into(), outline: 2.5, background: 0.0, force: false }
    }
}

/// 소리를 고르게 하는 FFmpeg 필터. 엔진이 달라도 같은 소리가 나게 여기 둔다.
/// f(토막 ms)·g(앞뒤로 보는 토막 수): 앞으로 1.3초쯤 듣고 정한다. r: 목표 크기, m: 가장 많이 키우는 배수, p: 넘지 않을 크기
pub const LEVEL_FILTER: &str = "dynaudnorm=f=250:g=11:r=0.15:m=15:p=0.9";

fn unsupported(what: &str) -> PlayError {
    PlayError::new(crate::ErrorKind::Unsupported, format!("이 재생 엔진은 지원하지 않음: {what}"))
}

/// 화면은 이것을 보고 없는 기능을 숨긴다
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Capabilities {
    pub audio: bool,
    pub seek: bool,
    pub speed: bool,
    pub fit: bool,
    pub tracks: bool,
    pub external_subtitles: bool,
    pub delay: bool,
    pub hardware_decoding: bool,
    pub level_sound: bool,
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
    /// 지금 보일 자막의 글자(모양 표시는 뺀 것). 빈 글자 = 없음. 그림 자막은 알리지 않는다
    Subtitle(String),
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
