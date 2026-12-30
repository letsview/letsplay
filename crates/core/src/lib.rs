//! 중립 계층: 앱은 이 타입과 트레이트만 안다.
//! 엔진(mpv·FFmpeg)과 플랫폼(GTK·Win32)은 서로를 모르고 [`FrameRenderer`] 로만 만난다.
mod audio;
mod engine;
mod heard;
mod library;
mod media;
mod sami;
mod srt;
pub mod fake;
pub mod testkit;
mod video;

pub use audio::*;
pub use engine::*;
pub use heard::*;
pub use library::*;
pub use media::*;
pub use sami::*;
pub use srt::mend_srt;
pub use video::*;
