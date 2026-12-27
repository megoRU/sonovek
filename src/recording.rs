use crate::audio::{Format, Frame, Track, TrackWriter};
use anyhow::{Result, ensure};
use cpal::traits::{DeviceTrait, HostTrait};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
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
        let Ok(id) = device.id() else {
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
        let (stereo, raw) = wasapi::input_properties(id.id()).unwrap_or_default();
        #[cfg(not(windows))]
        let (stereo, raw) = match device.default_input_config() {
            Ok(config) => (config.channels() >= 2, false),
            Err(_) => continue,
        };
        list.push(Input {
            id,
            name,
            stereo,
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
    Waveform { rate: u32, peaks: Vec<f32> },
    Finished(Result<(Track, Option<String>)>),
    Cancelled,
}
#[derive(Default)]
pub struct Control {
    pub stop: AtomicBool,
    pub pause: AtomicBool,
}
pub struct Session {
    pub control: Arc<Control>,
    events: mpsc::Receiver<Event>,
    discard: bool,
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
        let (blocks, rx) = mpsc::sync_channel(64);
        let mut sink = Sink::new(control.clone(), tx.clone(), format, blocks);
        thread::spawn(move || {
            // Disk I/O and resampling must never hold a WASAPI capture buffer.
            let writer = thread::spawn(move || write_take(rx, format, name));
            let result = sink.record(|sink| capture(&input, raw, sink));
            if !sink.frames.is_empty() {
                let _ = sink.blocks.send((sink.rate, sink.frames));
            }
            drop(sink.blocks);
            let take = writer
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Поток записи прерван")));
            let finished = match take {
                Ok((track, warning)) => {
                    if result.is_err() {
                        sink.warning = Some("Запись прервалась. Полученный звук остался на дорожке. Проверьте микрофон.".into());
                    }
                    Ok((track, warning.or(sink.warning)))
                }
                Err(e) => Err(result.err().unwrap_or(e)),
            };
            let _ = tx.send(Event::Finished(finished));
        });
        Self {
            control,
            events,
            discard: false,
        }
    }

    pub fn cancel(&mut self) {
        self.discard = true;
        self.control.stop.store(true, Ordering::Relaxed);
    }

    pub fn next_event(&self) -> Option<Event> {
        let event = match self.events.try_recv() {
            Ok(event) => event,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Event::Finished(Err(anyhow::anyhow!("Поток записи прерван")))
            }
        };
        // A take can finish on the worker just before the user confirms cancellation.
        Some(match event {
            Event::Finished(_) if self.discard => Event::Cancelled,
            event => event,
        })
    }
}

const PACKET: usize = 4096;
// Send small batches of sample amplitudes, independent of the disk queue.
const PREVIEW: usize = 256;
type Packet = (u32, Vec<Frame>);

fn write_take(
    rx: mpsc::Receiver<Packet>,
    format: Format,
    name: String,
) -> Result<(Track, Option<String>)> {
    let (rate, first) = rx
        .recv()
        .map_err(|_| anyhow::anyhow!("Микрофон не передал данные"))?;
    let mut writer = TrackWriter::new(rate, format.rate, format.bits)?;
    let result = first
        .into_iter()
        .chain(rx.into_iter().flat_map(|(_, block)| block))
        .try_for_each(|frame| writer.push(frame))
        .and_then(|_| writer.flush());
    let warning = result
        .err()
        .map(|e| format!("Запись остановлена. {e}. Полученный звук остался на дорожке."));
    Ok((writer.into_track(name)?, warning))
}

struct Sink {
    control: Arc<Control>,
    tx: mpsc::Sender<Event>,
    format: Format,
    blocks: mpsc::SyncSender<Packet>,
    frames: Vec<Frame>,
    count: usize,
    rate: u32,
    peaks: Vec<f32>,
    warning: Option<String>,
}
impl Sink {
    fn new(
        control: Arc<Control>,
        tx: mpsc::Sender<Event>,
        format: Format,
        blocks: mpsc::SyncSender<Packet>,
    ) -> Self {
        Self {
            control,
            tx,
            format,
            blocks,
            frames: Vec::with_capacity(PACKET),
            count: 0,
            rate: 0,
            peaks: Vec::with_capacity(PREVIEW),
            warning: None,
        }
    }

    fn active(&self) -> bool {
        !self.control.stop.load(Ordering::Relaxed)
    }
    fn recording(&self) -> bool {
        self.active() && !self.control.pause.load(Ordering::Relaxed)
    }
    fn record(&mut self, mut capture: impl FnMut(&mut Self) -> Result<()>) -> Result<()> {
        while self.active() {
            if self.control.pause.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(20));
            } else {
                // Each call owns the input stream only for this part of the take.
                capture(self)?;
            }
        }
        Ok(())
    }
    fn set_rate(&mut self, rate: u32) -> Result<()> {
        ensure!(
            self.count == 0 || self.rate == rate,
            "Изменилась частота микрофона"
        );
        self.rate = rate;
        Ok(())
    }
    fn push(&mut self, frame: Frame) {
        if !self.recording() {
            return;
        }
        let [l, r] = frame;
        let s = if self.format.channels == 1 {
            [(l + r) * 0.5; 2]
        } else {
            frame
        };
        self.frames.push(s);
        self.count += 1;
        if self.frames.len() == PACKET {
            let block = std::mem::replace(&mut self.frames, Vec::with_capacity(PACKET));
            if let Err(e) = self.blocks.try_send((self.rate, block)) {
                if let mpsc::TrySendError::Full((_, block)) = e {
                    self.frames = block;
                    self.warning =
                        Some("Запись остановлена. Диск не успевает сохранять звук.".into());
                }
                self.control.stop.store(true, Ordering::Relaxed);
                return;
            }
        }
        self.peaks.push(s[0].abs().max(s[1].abs()));
        if self.peaks.len() == PREVIEW {
            let peaks = std::mem::replace(&mut self.peaks, Vec::with_capacity(PREVIEW));
            let _ = self.tx.send(Event::Waveform {
                rate: self.rate,
                peaks,
            });
        }
    }
}

#[cfg(windows)]
#[path = "wasapi.rs"]
mod wasapi;
#[cfg(windows)]
use wasapi::capture;

#[cfg(not(windows))]
fn capture(input: &Input, raw: bool, sink: &mut Sink) -> Result<()> {
    use cpal::{SampleFormat, traits::StreamTrait};
    ensure!(!raw, "RAW доступен только на Windows");
    let device = cpal::default_host()
        .device_by_id(&input.id)
        .ok_or_else(|| anyhow::anyhow!("Микрофон отключён"))?;
    let config = device.default_input_config()?;
    sink.set_rate(config.sample_rate())?;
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
    while sink.recording() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Project;

    #[test]
    fn cancellation_discards_even_an_already_finished_take() {
        for paused in [false, true] {
            let (tx, events) = mpsc::channel();
            let mut session = Session {
                control: Arc::default(),
                events,
                discard: false,
            };
            session.control.pause.store(paused, Ordering::Relaxed);
            tx.send(Event::Finished(Ok((Track::default(), None))))
                .unwrap();
            session.cancel();
            assert!(session.control.stop.load(Ordering::Relaxed));
            assert!(matches!(session.next_event(), Some(Event::Cancelled)));
        }
    }

    #[test]
    fn paused_take_reopens_input_only_on_resume() -> Result<()> {
        let control = Arc::new(Control::default());
        let (segments, closed) = mpsc::channel();
        let (tx, _events) = mpsc::channel();
        let (blocks, _rx) = mpsc::sync_channel(1);
        let mut sink = Sink::new(control.clone(), tx, Format::default(), blocks);
        let worker = thread::spawn(move || {
            sink.record(|sink| {
                sink.set_rate(48_000)?;
                sink.push([0.5; 2]);
                sink.control.pause.store(true, Ordering::Relaxed);
                segments.send(sink.count)?;
                Ok(())
            })?;
            Ok::<_, anyhow::Error>(sink.frames)
        });
        assert_eq!(closed.recv_timeout(Duration::from_secs(2))?, 1);
        control.pause.store(false, Ordering::Relaxed);
        assert_eq!(closed.recv_timeout(Duration::from_secs(2))?, 2);
        control.stop.store(true, Ordering::Relaxed);
        assert_eq!(worker.join().unwrap()?, vec![[0.5; 2]; 2]);
        Ok(())
    }

    #[test]
    fn recording_continues_across_old_limit_and_excludes_pauses() -> Result<()> {
        let (tx, events) = mpsc::channel();
        let (blocks, rx) = mpsc::sync_channel(2);
        let format = Format::default();
        let mut sink = Sink::new(Arc::default(), tx, format, blocks);
        sink.rate = format.rate;
        sink.count = 67_108_864 - 1;
        sink.control.pause.store(true, Ordering::Relaxed);
        sink.push([1.; 2]);
        sink.control.pause.store(false, Ordering::Relaxed);
        for _ in 0..PACKET {
            sink.push([0.25, 0.75]);
        }
        assert!(sink.active());
        assert_eq!(sink.count, 67_108_864 - 1 + PACKET);
        assert!(
            matches!(events.try_recv(), Ok(Event::Waveform { rate, peaks })
            if rate == format.rate && peaks == vec![0.5; PREVIEW])
        );
        drop(sink);
        let (track, warning) = write_take(rx, format, "take".into())?;
        assert!(warning.is_none());
        assert_eq!(track.end(), PACKET);
        let mut project = Project::default();
        project.add(track, format, None);
        assert_eq!(project.mix().frame(0), [0.5; 2]);
        Ok(())
    }
}
