//! the microphone

use crate::audio::{Builder, Source};
use std::sync::{Arc, Mutex};

/// samples per bar in the picture shown while recording
const BAR: usize = 1024;

#[derive(Default)]
struct Taken {
    rate: u32,
    ch: Vec<Vec<f32>>,
    bars: Vec<f32>,
    part: (f32, usize),
    error: Option<String>,
}

impl Taken {
    fn add(&mut self, frames: &[f32], channels: usize) {
        let keep = channels.min(2);
        self.ch.resize(keep, vec![]);
        for f in frames.chunks_exact(channels) {
            for (c, s) in self.ch.iter_mut().zip(f) {
                c.push(*s);
            }
            self.part.0 = f[..keep].iter().fold(self.part.0, |m, s| m.max(s.abs()));
            self.part.1 += 1;
            if self.part.1 == BAR {
                self.bars.push(self.part.0);
                self.part = (0.0, 0);
            }
        }
    }
}

pub struct Recorder {
    taken: Arc<Mutex<Taken>>,
    _mic: mic::Mic,
}

impl Recorder {
    pub fn start() -> Result<Self, String> {
        let taken = Arc::<Mutex<Taken>>::default();
        Ok(Recorder { _mic: mic::Mic::open(taken.clone())?, taken })
    }

    pub fn error(&self) -> Option<String> {
        self.taken.lock().unwrap().error.clone()
    }

    pub fn seconds(&self) -> f32 {
        let t = self.taken.lock().unwrap();
        t.ch.first().map_or(0.0, |c| c.len() as f32 / t.rate.max(1) as f32)
    }

    /// how loud the most recent moments were, oldest first
    pub fn bars(&self, n: usize) -> Vec<f32> {
        let t = self.taken.lock().unwrap();
        t.bars[t.bars.len().saturating_sub(n)..].to_vec()
    }

    pub fn finish(self) -> Option<Source> {
        let t = std::mem::take(&mut *self.taken.lock().unwrap());
        let mut ch = t.ch;
        // most microphones have one channel, even when they say two
        if ch.len() == 2 && ch[0] == ch[1] {
            ch.pop();
        }
        if t.rate == 0 || ch.first().is_none_or(|c| c.is_empty()) {
            return None;
        }
        // no microphone is so quiet that 16 bits would not be enough for it
        let mut b = Builder::new(t.rate, ch.len(), true);
        ch.iter().enumerate().for_each(|(i, c)| b.push(i, c));
        Some(b.finish())
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod mic {
    use super::*;
    use cpal::{
        FromSample, SampleFormat, SizedSample, Stream,
        traits::{DeviceTrait, HostTrait, StreamTrait},
    };

    pub struct Mic(#[allow(dead_code)] Stream);

    impl Mic {
        pub fn open(taken: Arc<Mutex<Taken>>) -> Result<Self, String> {
            let device = cpal::default_host().default_input_device().ok_or("no microphone found")?;
            let cfg = device.default_input_config().map_err(|e| format!("could not use the microphone: {e}"))?;
            taken.lock().unwrap().rate = cfg.sample_rate();
            let stream = match cfg.sample_format() {
                SampleFormat::I16 => build::<i16>(&device, cfg.config(), taken),
                SampleFormat::I32 => build::<i32>(&device, cfg.config(), taken),
                SampleFormat::U16 => build::<u16>(&device, cfg.config(), taken),
                SampleFormat::U8 => build::<u8>(&device, cfg.config(), taken),
                _ => build::<f32>(&device, cfg.config(), taken),
            };
            let stream = stream.map_err(|e| format!("could not use the microphone: {e}"))?;
            stream.play().map_err(|e| format!("could not use the microphone: {e}"))?;
            Ok(Mic(stream))
        }
    }

    fn build<T: SizedSample>(device: &cpal::Device, cfg: cpal::StreamConfig, taken: Arc<Mutex<Taken>>) -> Result<Stream, cpal::Error>
    where
        f32: FromSample<T>,
    {
        let ch = cfg.channels as usize;
        let errors = taken.clone();
        let mut block = vec![];
        device.build_input_stream(
            cfg,
            move |x: &[T], _: &cpal::InputCallbackInfo| {
                block.clear();
                block.extend(x.iter().map(|s| <f32 as FromSample<T>>::from_sample_(*s)));
                taken.lock().unwrap().add(&block, ch);
            },
            move |e| {
                if crate::player::fatal(&e) {
                    errors.lock().unwrap().error = Some(format!("the microphone stopped: {e}"));
                }
            },
            None,
        )
    }
}

#[cfg(target_arch = "wasm32")]
mod mic {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::{JsCast, prelude::*};
    use web_sys::{AudioContext, AudioProcessingEvent, MediaStream, MediaStreamConstraints, MediaStreamTrack, ScriptProcessorNode};

    type Hear = Closure<dyn FnMut(AudioProcessingEvent)>;

    #[derive(Default)]
    struct Open {
        closed: bool,
        ctx: Option<AudioContext>,
        stream: Option<MediaStream>,
        node: Option<(ScriptProcessorNode, Hear)>,
    }

    pub struct Mic(Rc<RefCell<Open>>);

    impl Mic {
        pub fn open(taken: Arc<Mutex<Taken>>) -> Result<Self, String> {
            let open = Rc::<RefCell<Open>>::default();
            let theirs = open.clone();
            wasm_bindgen_futures::spawn_local(async move {
                if start(&theirs, &taken).await.is_err() {
                    taken.lock().unwrap().error = Some("the browser did not allow using the microphone".into());
                }
            });
            Ok(Mic(open))
        }
    }

    async fn start(open: &Rc<RefCell<Open>>, taken: &Arc<Mutex<Taken>>) -> Result<(), JsValue> {
        // made before asking, because browsers only let sound run right after a click
        let ctx = AudioContext::new()?;
        let _ = ctx.resume()?;
        let want = MediaStreamConstraints::new();
        // plain sound, without the changes browsers make for calls
        let audio = js_sys::Object::new();
        for k in ["echoCancellation", "noiseSuppression", "autoGainControl"] {
            js_sys::Reflect::set(&audio, &k.into(), &false.into())?;
        }
        want.set_audio(&audio);
        let devices = web_sys::window().unwrap().navigator().media_devices()?;
        let stream: MediaStream =
            wasm_bindgen_futures::JsFuture::from(devices.get_user_media_with_constraints(&want)?).await?.unchecked_into();
        taken.lock().unwrap().rate = ctx.sample_rate() as u32;
        let source = ctx.create_media_stream_source(&stream)?;
        #[allow(deprecated)]
        let node = ctx.create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(4096, 1, 1)?;
        let taken = taken.clone();
        let hear = Hear::new(move |e: AudioProcessingEvent| {
            if let Ok(x) = e.input_buffer().and_then(|b| b.get_channel_data(0)) {
                taken.lock().unwrap().add(&x, 1);
            }
        });
        node.set_onaudioprocess(Some(hear.as_ref().unchecked_ref()));
        source.connect_with_audio_node(&node)?;
        node.connect_with_audio_node(&ctx.destination())?;
        let mut o = open.borrow_mut();
        (o.ctx, o.stream, o.node) = (Some(ctx), Some(stream), Some((node, hear)));
        if o.closed {
            o.close();
        }
        Ok(())
    }

    impl Open {
        fn close(&mut self) {
            self.closed = true;
            if let Some((node, _)) = self.node.take() {
                node.set_onaudioprocess(None);
                let _ = node.disconnect();
            }
            if let Some(s) = self.stream.take() {
                for t in s.get_tracks() {
                    t.unchecked_into::<MediaStreamTrack>().stop();
                }
            }
            if let Some(c) = self.ctx.take() {
                let _ = c.close();
            }
        }
    }

    impl Drop for Mic {
        fn drop(&mut self) {
            self.0.borrow_mut().close();
        }
    }
}
