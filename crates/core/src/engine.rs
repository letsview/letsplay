use crate::{Media, PlayError, VideoOutput};
use std::sync::{atomic::AtomicI32, Arc};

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
    /// 0.0 ~ [`MAX_VOLUME`]. 1.0 이 원래 크기이고, 넘기면 큰 소리는 찢어질 수 있다
    fn set_volume(&mut self, _volume: f64) -> Result<(), PlayError> {
        Err(unsupported("음량"))
    }
    /// 음량과 따로 더 키우거나(+) 줄이는(-) dB. 다음에 여는 것에도 남는다
    fn set_gain(&mut self, _db: f64) -> Result<(), PlayError> {
        Err(unsupported("소리 크기 맞추기"))
    }
    /// 파일 전체의 소리 크기를 재는 법. 재생과 따로 돈다
    fn meter(&self) -> Option<Meter> {
        None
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
    /// 고를 수 있는 소리 장치. 고르는 것은 [`EngineOptions::audio_device`]
    fn audio_devices(&self) -> Vec<crate::AudioDevice> {
        vec![]
    }
    /// 재생 중인 것의 자세한 정보. 아직 열지 못했으면 None
    fn details(&self) -> Option<MediaDetails> {
        None
    }
    /// 지금 보이는 장면(자막 없이). 줄 수 없으면 None
    fn still(&self) -> Option<crate::Still> {
        None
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

/// 증폭을 켰을 때의 가장 큰 음량. 귀에 고르게 들리는 눈금(세제곱이 배수)이라 원래의 약 2배(+5.8 dB)다
pub const MAX_VOLUME: f64 = 1.25;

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
    /// set_gain 으로 영상의 소리 크기를 맞춘다. 잰 대로 들리게, 스테레오 장치면 엔진이 직접 섞는다(소리 서버에 맡기면 더 작아진다). 채널이 더 많은 장치에는 있는 채널을 그대로 낸다
    pub match_loudness: bool,
    /// 소리를 내보낼 장치([`crate::AudioDevice::id`]). 비었거나 지금 없으면 시스템의 기본
    pub audio_device: String,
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

/// 파일 하나를 끝까지 풀어 소리 크기를 잰다. 부른 스레드에서 몇 초씩 걸린다. 두 번째 것이 0 이 아니게 되면 그만둔다.
/// None = 소리가 없거나 재지 못했다
pub type Meter = fn(&Media, &AtomicI32) -> Option<Loudness>;

/// 스테레오로 들을 때의 크기. 모노는 양쪽에서 같이 나는 것으로 친다
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Loudness {
    /// 처음부터 끝까지의 크기(EBU R128)
    pub lufs: f64,
    /// 가장 큰 순간(dBFS)
    pub peak: f64,
}
impl Loudness {
    /// 방송의 기준(EBU R128). 이보다 높이면 강약이 큰 영화를 거기까지 키우지 못해 서로 달라진다
    pub const STANDARD: f64 = -23.0;
    /// 이만큼 바꾸면 `target`(LUFS)에 맞춘 다른 영상과 같은 크기가 된다(dB). 가장 큰 순간이 찢어지지 않을 만큼까지만이다
    pub fn gain(&self, target: f64) -> f64 {
        if !self.lufs.is_finite() || !self.peak.is_finite() || self.lufs < -60.0 {
            return 0.0; // 거의 소리가 없는 것
        }
        (target - self.lufs).min(-1.0 - self.peak).clamp(-30.0, 20.0)
    }
}

/// 크기를 재는 FFmpeg 필터(스테레오로 바꾼 뒤에). 결과는 소리에 붙어 나온다: lavfi.r128.I, lavfi.r128.sample_peaks_ch*(배수)
pub const METER_FILTER: &str = "ebur128=metadata=1:peak=sample";
/// 재생하는 소리에 끼워 재는 것. 소리는 그대로 지나간다. 지금의 크기는 lavfi.r128.M
pub const HEAR_FILTER: &str = "ebur128=metadata=1:peak=sample:dualmono=true";
/// 스테레오로 낼 때 그 앞에 둔다. 섞은 소리로 재야 최고점이 맞다
pub const HEAR_MIXED: &str = "aformat=channel_layouts=stereo|mono,";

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
    /// 영상마다 소리 크기 맞추기(set_gain 과 meter)
    pub match_loudness: bool,
}

/// 엔진의 아무 스레드에서나 불린다. 막지 말 것
pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Event {
    State(State),
    Position(f64),
    /// 네트워크에서 여기까지 받아 두었다(초). 실시간과 파일에서는 오지 않는다
    Buffered(f64),
    /// None = 길이를 모름(실시간)
    Duration(Option<f64>),
    Tracks(Vec<Track>),
    Video(VideoInfo),
    /// 지금 보일 자막의 글자(모양 표시는 뺀 것). 빈 글자 = 없음. 그림 자막은 알리지 않는다
    Subtitle(String),
    /// 재생하면서 잰 `at` 초 언저리의 크기(LUFS)와 최고점(dBFS). 크기를 맞출 때 서버의 영상에서만 온다
    Heard { at: f64, lufs: f64, peak: f64 },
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

/// 파일에 적힌 것. 모르는 것은 비운다. 자막은 [`Track`] 으로 충분하다
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct MediaDetails {
    /// FFmpeg 이 부르는 형식 이름. "matroska,webm"
    pub format: Option<String>,
    pub bytes: Option<u64>,
    /// 초당 비트
    pub bitrate: Option<u64>,
    /// 제목·만든이 같은 꼬리표. 이름은 소문자
    pub tags: std::collections::BTreeMap<String, String>,
    /// 영상과 소리
    pub tracks: Vec<TrackDetails>,
}
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TrackDetails {
    pub kind: TrackKind,
    /// [`Track::id`]
    pub id: i64,
    pub codec: Option<String>,
    pub profile: Option<String>,
    pub bitrate: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    /// 색 하나의 비트 수
    pub depth: Option<u32>,
    /// "PQ"(HDR10)나 "HLG". None = HDR 아님
    pub hdr: Option<String>,
    pub rate: Option<u32>,
    /// "stereo", "5.1(side)"
    pub channels: Option<String>,
}
impl TrackDetails {
    pub fn new(kind: TrackKind, id: i64) -> Self {
        Self { kind, id, codec: None, profile: None, bitrate: None, width: None, height: None, fps: None, depth: None, hdr: None, rate: None, channels: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// 쓰고 있는 하드웨어 가속 이름. None = CPU
    pub hardware: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::Loudness;

    #[test]
    fn gain_never_clips() {
        let gain = |lufs, peak| Loudness { lufs, peak }.gain(Loudness::STANDARD);
        assert_eq!([gain(-13.0, 0.0), gain(-33.0, -20.0), gain(-23.0, -5.0)], [-10.0, 10.0, 0.0]);
        assert_eq!(gain(-30.0, -4.0), 3.0); // 큰 순간이 있으면 거기까지만
        assert_eq!(gain(-24.0, 2.0), -3.0); // 5.1채널을 섞으면 넘칠 수 있다
        assert_eq!([gain(-70.0, -70.0), gain(f64::NEG_INFINITY, -80.0), gain(-55.0, -50.0)], [0.0, 0.0, 20.0]);
        let to = |target| Loudness { lufs: -27.0, peak: -8.0 }.gain(target);
        assert_eq!([to(-32.0), to(-23.0), to(-14.0)], [-5.0, 4.0, 7.0]);
    }
}
