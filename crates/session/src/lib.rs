//! 재생 목록·이어보기·설정. 엔진은 트레이트로, 저장 위치는 [`AppPaths`] 로 받아 OS 를 모른다.
mod player;
mod store;

pub use player::*;
pub use store::*;
