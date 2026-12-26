use crate::{
    audio::{Format, Frame, MAX_FRAMES, Track, resample},
    wav,
};
use anyhow::{Result, ensure};
use cpal::traits::{DeviceTrait, HostTrait};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Clone)]
pub struct Input {
    pub id: cpal::DeviceId,
    pub name: String,
    pub stereo: bool,
    pub raw: bool,
}

pub fn inputs() -> Result<Vec<Input>> {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.id().ok());
    let mut list = Vec::new();
    for device in host.input_devices()? {
        let (Ok(id), Ok(config)) = (device.id(), device.default_input_config()) else {
            continue;
        };
        if list.iter().any(|d: &Input| d.id == id) {
            continue;
        }
        let name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| id.to_string());
        #[cfg(windows)]
        let raw = wasapi::has_raw(id.id()).unwrap_or(false);
        #[cfg(not(windows))]
        let raw = false;
        list.push(Input {
            id,
            name,
            stereo: config.channels() >= 2,
            raw,
        });
    }
    list.sort_by_key(|input| Some(&input.id) != default.as_ref());
    ensure!(
        !list.is_empty(),
        "Нет доступных микрофонов. Подключите устройство и обновите список."
    );
    Ok(list)
}

pub enum Event {
    Level(f64, f32),
    Finished(Result<(Track, Option<String>)>),
}
#[derive(Default)]
pub struct Control {
    pub stop: AtomicBool,
    pub pause: AtomicBool,
}
pub struct Session {
    pub control: Arc<Control>,
    pub events: mpsc::Receiver<Event>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Relaxed);
    }
}
impl Session {
    pub fn start(input: Input, format: Format, raw: bool, name: String) -> Self {
        let (tx, events) = mpsc::channel();
        let control = Arc::new(Control::default());
        let mut sink = Sink {
            control: control.clone(),
            tx,
            format,
            frames: Vec::new(),
            rate: 0,
            peak: 0.,
            last: 0,
            warning: None,
        };
        thread::spawn(move || {
            #[cfg(windows)]
            let result = wasapi::capture(&input, raw, &mut sink);
            #[cfg(not(windows))]
            let result = capture(&input, raw, &mut sink);
            let result = sink.finish(result, name);
            let _ = sink.tx.send(Event::Finished(result));
        });
        Self { control, events }
    }
}

struct Sink {
    control: Arc<Control>,
    tx: mpsc::Sender<Event>,
    format: Format,
    frames: Vec<Frame>,
    rate: u32,
    peak: f32,
    last: usize,
    warning: Option<String>,
}
impl Sink {
    fn active(&self) -> bool {
        !self.control.stop.load(Ordering::Relaxed)
    }
    fn push(&mut self, frame: Frame) {
        if self.control.pause.load(Ordering::Relaxed) {
            return;
        }
        let limit = MAX_FRAMES * self.rate as usize / self.rate.max(self.format.rate) as usize;
        if self.frames.len() >= limit {
            self.warning = Some("Достигнут предел длины дорожки".into());
            self.control.stop.store(true, Ordering::Relaxed);
            return;
        }
        let [l, r] = frame;
        let s = if self.format.channels == 1 {
            [(l + r) * 0.5; 2]
        } else {
            frame
        };
        self.frames.push(s);
        self.peak = self.peak.max(s[0].abs()).max(s[1].abs());
        if self.frames.len() - self.last >= self.rate as usize / 50 {
            self.last = self.frames.len();
            let _ = self
                .tx
                .send(Event::Level(self.last as f64 / self.rate as f64, self.peak));
            self.peak = 0.;
        }
    }
    fn finish(&mut self, result: Result<()>, name: String) -> Result<(Track, Option<String>)> {
        if self.frames.is_empty() {
            result?;
            anyhow::bail!("Микрофон не передал данные");
        }
        if result.is_err() {
            self.warning = Some(
                "Запись прервалась. Полученный звук добавлен в проект. Проверьте микрофон.".into(),
            );
        }
        let mut frames = resample(
            std::mem::take(&mut self.frames),
            self.rate,
            self.format.rate,
        )?;
        let bits = self.format.bits;
        if bits < 32 {
            for s in frames.iter_mut().flatten() {
                *s = wav::pcm(*s, bits) as f32 / (1u32 << (bits - 1)) as f32;
            }
        }
        Ok((Track::new(name, frames)?, self.warning.take()))
    }
}

#[cfg(windows)]
#[path = "wasapi.rs"]
mod wasapi;

#[cfg(not(windows))]
fn capture(input: &Input, raw: bool, sink: &mut Sink) -> Result<()> {
    use cpal::{SampleFormat, traits::StreamTrait};
    use std::time::Duration;
    ensure!(!raw, "RAW доступен только на Windows");
    let device = cpal::default_host()
        .device_by_id(&input.id)
        .ok_or_else(|| anyhow::anyhow!("Микрофон отключён"))?;
    let config = device.default_input_config()?;
    sink.rate = config.sample_rate();
    let channels = config.channels() as usize;
    let (tx, rx) = mpsc::sync_channel::<Result<Vec<Frame>>>(64);
    let errors = tx.clone();
    let err = move |e| {
        let _ = errors.try_send(Err(anyhow::Error::new(e)));
    };
    macro_rules! stream {
        ($t:ty) => {{
            use cpal::Sample;
            device.build_input_stream(
                config.into(),
                move |data: &[$t], _| {
                    let frames = data
                        .chunks_exact(channels)
                        .map(|s| [s[0].to_sample::<f32>(), s[1 % channels].to_sample::<f32>()])
                        .collect();
                    let _ = tx.try_send(Ok(frames));
                },
                err,
                None,
            )?
        }};
    }
    let stream = match config.sample_format() {
        SampleFormat::F32 => stream!(f32),
        SampleFormat::I16 => stream!(i16),
        SampleFormat::I32 => stream!(i32),
        _ => anyhow::bail!("Неподдерживаемый формат микрофона"),
    };
    stream.play()?;
    while sink.active() {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(data) => {
                for frame in data? {
                    sink.push(frame)
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("Микрофон отключён"),
            Err(_) => {}
        }
    }
    Ok(())
}
