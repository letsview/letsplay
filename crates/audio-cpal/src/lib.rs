//! 기본 소리 장치로 내보낸다. 리눅스는 PulseAudio(PipeWire 포함), 없으면 ALSA. Windows·macOS 도 같은 코드다. 엔진을 모른다.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, OutputCallbackInfo, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};
use lp_core::{AudioFill, AudioFormat, AudioOutput, AudioStream, ErrorKind, PlayError};

pub struct DefaultDevice;

struct Open(#[allow(dead_code)] cpal::Stream);
impl AudioStream for Open {}

fn bad(e: impl std::fmt::Display) -> PlayError {
    PlayError::new(ErrorKind::Engine, format!("소리 장치: {e}"))
}

impl AudioOutput for DefaultDevice {
    fn open(&self, source: &mut dyn FnMut(AudioFormat) -> AudioFill) -> Result<Box<dyn AudioStream>, PlayError> {
        let device = cpal::default_host().default_output_device().ok_or_else(|| bad("없음"))?;
        let c = device.default_output_config().map_err(bad)?;
        // 한 번에 40ms. 장치에 맡기면 PulseAudio 는 2초를 쌓아 두어 탐색과 음량이 그만큼 늦는다
        let mut frames = c.sample_rate() / 25;
        if let SupportedBufferSize::Range { min, max } = *c.buffer_size() {
            frames = frames.clamp(min, max.max(min));
        }
        let format = AudioFormat { rate: c.sample_rate(), channels: c.channels() };
        let mut last = bad("열 수 없음");
        for buffer_size in [BufferSize::Fixed(frames), BufferSize::Default] {
            let config = StreamConfig { channels: c.channels(), sample_rate: c.sample_rate(), buffer_size };
            let fill = source(format);
            let r = match c.sample_format() {
                SampleFormat::I16 => start::<i16>(&device, config, fill),
                SampleFormat::I32 => start::<i32>(&device, config, fill),
                SampleFormat::U8 => start::<u8>(&device, config, fill),
                _ => start::<f32>(&device, config, fill),
            };
            match r {
                Ok(s) => return Ok(Box::new(Open(s))),
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

fn start<T: SizedSample + FromSample<f32>>(device: &cpal::Device, config: StreamConfig, mut fill: AudioFill) -> Result<cpal::Stream, PlayError> {
    let mut buf = vec![];
    let write = move |out: &mut [T], info: &OutputCallbackInfo| {
        let t = info.timestamp();
        buf.resize(out.len(), 0.0);
        fill(&mut buf, t.playback.saturating_duration_since(t.callback));
        out.iter_mut().zip(&buf).for_each(|(o, s)| *o = T::from_sample(*s));
    };
    let s = device.build_output_stream(config, write, |e| eprintln!("소리 장치: {e}"), None).map_err(bad)?;
    s.play().map_err(bad)?;
    Ok(s)
}
