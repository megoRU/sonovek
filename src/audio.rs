use anyhow::{Context, Result, ensure};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rubato::{FftFixedInOut, Resampler};
use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicUsize, Ordering},
    mpsc,
};

pub type Frame = [f32; 2];
pub const BLOCK: usize = 256;
pub const MAX_FRAMES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
}
impl Default for Format {
    fn default() -> Self {
        Self {
            rate: 48000,
            channels: 1,
            bits: 24,
        }
    }
}
impl Format {
    pub fn bitrate(self) -> f64 {
        self.rate as f64 * self.channels as f64 * self.bits as f64 / 1000.
    }
    pub fn description(self) -> String {
        format!(
            "{}  ·  {} кГц  ·  {} бит{}  ·  {} кбит/с",
            if self.channels == 1 {
                "Моно"
            } else {
                "Стерео"
            },
            self.rate as f64 / 1000.,
            self.bits,
            if self.bits == 32 { " float" } else { "" },
            self.bitrate()
        )
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

pub fn resample(input: Vec<Frame>, from: u32, to: u32) -> Result<Vec<Frame>> {
    ensure!(from > 0 && to > 0, "Некорректная частота дискретизации");
    if from == to {
        return Ok(input);
    }
    let frames = ((input.len() as u64 * to as u64 + from as u64 / 2) / from as u64) as usize;
    ensure!(
        frames <= MAX_FRAMES,
        "Слишком длинная дорожка после пересчёта частоты"
    );
    // Rubato 0.14 rounds the requested size in output frames. Both block lengths
    // must be even so the sinc center and output_delay() describe the same instant.
    let output_period = (to / gcd(from, to)) as usize;
    let chunk = 2048_usize.next_multiple_of(2 * output_period);
    let mut fft = FftFixedInOut::<f32>::new(from as usize, to as usize, chunk, 2)?;
    let mut src = fft.input_buffer_allocate(true);
    let mut dst = fft.output_buffer_allocate(true);
    let mut result = Vec::with_capacity(frames);
    let mut read = 0;
    let mut skip = fft.output_delay();
    // Pad the last block and flush the overlap, compensating the filter delay.
    while result.len() < frames {
        for i in 0..fft.input_frames_next() {
            let frame = input.get(read + i).copied().unwrap_or_default();
            src[0][i] = frame[0];
            src[1][i] = frame[1];
        }
        let (used, written) = fft.process_into_buffer(&src, &mut dst, None)?;
        read += used;
        let end = written.min(skip + frames - result.len());
        result.extend((skip..end).map(|i| [dst[0][i], dst[1][i]]));
        skip = skip.saturating_sub(written);
    }
    Ok(result)
}

#[derive(Clone)]
pub struct Track {
    pub name: String,
    samples: Arc<Vec<Frame>>,
    peaks: Arc<Vec<Vec<f32>>>,
    pub start: usize,
    pub offset: usize,
    pub len: usize,
    pub gain_db: i32,
    pub muted: bool,
    pub solo: bool,
}

impl Track {
    pub fn new(name: String, samples: Vec<Frame>) -> Result<Self> {
        ensure!(!samples.is_empty(), "Пустая дорожка");
        let mut peaks = vec![
            samples
                .chunks(BLOCK)
                .map(|chunk| chunk.iter().flatten().fold(0f32, |v, s| v.max(s.abs())))
                .collect::<Vec<_>>(),
        ];
        // Bound waveform work by the number of visible bars even on long takes.
        while let Some(level) = peaks.last().filter(|level| level.len() > 8) {
            let next = level
                .chunks(8)
                .map(|chunk| chunk.iter().copied().fold(0., f32::max))
                .collect();
            peaks.push(next);
        }
        Ok(Self {
            name,
            len: samples.len(),
            samples: Arc::new(samples),
            peaks: Arc::new(peaks),
            start: 0,
            offset: 0,
            gain_db: 0,
            muted: false,
            solo: false,
        })
    }
    pub fn end(&self) -> usize {
        self.start + self.len
    }
    pub fn contains_cut(&self, at: usize) -> bool {
        self.start < at && at < self.end()
    }
    pub fn trim_start(&mut self, at: usize) {
        if self.contains_cut(at) {
            self.offset += at - self.start;
            self.len -= at - self.start;
            self.start = at;
        }
    }
    pub fn trim_end(&mut self, at: usize) {
        if self.contains_cut(at) {
            self.len = at - self.start;
        }
    }
    pub fn peak(&self, first: usize, last: usize) -> f32 {
        let start = self.offset + first.min(self.len - 1);
        let end = self.offset + last.min(self.len);
        if end.saturating_sub(start) < BLOCK {
            return self.samples[start..end.max(start + 1)]
                .iter()
                .flatten()
                .fold(0f32, |v, x| v.max(x.abs()));
        }
        let mut size = BLOCK;
        let mut level = 0;
        while level + 1 < self.peaks.len() && end - start >= size * 8 {
            size *= 8;
            level += 1;
        }
        self.peaks[level][start / size..end.div_ceil(size)]
            .iter()
            .copied()
            .fold(0., f32::max)
    }
}

#[derive(Clone, Default)]
pub struct Project {
    pub tracks: Vec<Track>,
    pub format: Format,
}
impl Project {
    pub fn len(&self) -> usize {
        self.tracks.iter().map(Track::end).max().unwrap_or(0)
    }
    pub fn add(&mut self, track: Track, format: Format) {
        if self.tracks.is_empty() {
            self.format = format;
        }
        self.format.channels = self.format.channels.max(format.channels);
        self.format.bits = self.format.bits.max(format.bits);
        self.tracks.push(track);
    }
    fn gains(&self) -> impl Iterator<Item = f32> {
        let solo = self.tracks.iter().any(|t| t.solo);
        self.tracks.iter().map(move |t| {
            if t.muted || (solo && !t.solo) {
                0.
            } else {
                10f32.powf(t.gain_db as f32 / 20.)
            }
        })
    }
    pub fn mix(&self) -> Mix {
        Mix(self.tracks.iter().cloned().zip(self.gains()).collect())
    }
}
pub struct Mix(Vec<(Track, f32)>);
impl Mix {
    pub fn frame(&self, at: usize) -> Frame {
        let mut sum = [0.; 2];
        for (t, gain) in &self.0 {
            if at >= t.start && at < t.end() {
                let s = t.samples[t.offset + at - t.start];
                sum[0] += s[0] * gain;
                sum[1] += s[1] * gain;
            }
        }
        sum
    }
}

pub struct Playback {
    _lifetime: mpsc::Sender<()>,
    pub cursor: Arc<AtomicUsize>,
    pub errors: mpsc::Receiver<anyhow::Error>,
    gains: Arc<[AtomicU32]>,
}
impl Playback {
    pub fn update_gains(&self, project: &Project) {
        for (gain, value) in self.gains.iter().zip(project.gains()) {
            gain.store(value.to_bits(), Ordering::Relaxed);
        }
    }
    pub fn start(project: &Project, at: usize) -> Result<Self> {
        let (lifetime, stop) = mpsc::channel();
        let (tx, errors) = mpsc::channel();
        let cursor = Arc::new(AtomicUsize::new(at));
        let position = cursor.clone();
        let gains: Arc<[AtomicU32]> = project
            .gains()
            .map(|g| AtomicU32::new(g.to_bits()))
            .collect();
        let levels = gains.clone();
        let project = project.clone();
        // Opening and dropping a WASAPI stream can wait on a driver.
        std::thread::Builder::new()
            .name("playback".into())
            .spawn(move || {
                let result =
                    Self::connect(&project, position, levels, tx.clone()).and_then(|stream| {
                        if matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                            stream.play()?;
                            let _ = stop.recv();
                        }
                        Ok(())
                    });
                if let Err(e) = result {
                    let _ = tx.send(e);
                }
            })?;
        Ok(Self {
            _lifetime: lifetime,
            cursor,
            errors,
            gains,
        })
    }
    fn connect(
        project: &Project,
        position: Arc<AtomicUsize>,
        levels: Arc<[AtomicU32]>,
        tx: mpsc::Sender<anyhow::Error>,
    ) -> Result<cpal::Stream> {
        let device = cpal::default_host()
            .default_output_device()
            .context("Нет устройства вывода")?;
        let config = device.default_output_config()?;
        match config.sample_format() {
            SampleFormat::F32 => Self::open::<f32>(device, config, project, position, levels, tx),
            SampleFormat::I16 => Self::open::<i16>(device, config, project, position, levels, tx),
            SampleFormat::I32 => Self::open::<i32>(device, config, project, position, levels, tx),
            SampleFormat::U16 => Self::open::<u16>(device, config, project, position, levels, tx),
            f => anyhow::bail!("Формат выхода {f} не поддерживается"),
        }
    }
    fn open<T: SizedSample + FromSample<f32>>(
        device: cpal::Device,
        config: cpal::SupportedStreamConfig,
        project: &Project,
        position: Arc<AtomicUsize>,
        levels: Arc<[AtomicU32]>,
        tx: mpsc::Sender<anyhow::Error>,
    ) -> Result<cpal::Stream> {
        let channels = config.channels() as usize;
        let step = project.format.rate as f64 / config.sample_rate() as f64;
        let mut mix = project.mix();
        let mut pos = position.load(Ordering::Relaxed) as f64;
        let end = project.len();
        let stream = device.build_output_stream(
            config.into(),
            move |buf: &mut [T], _| {
                for ((_, gain), level) in mix.0.iter_mut().zip(levels.iter()) {
                    *gain = f32::from_bits(level.load(Ordering::Relaxed));
                }
                for out in buf.chunks_exact_mut(channels) {
                    let i = pos as usize;
                    let mut s = mix.frame(i);
                    let fract = pos.fract() as f32;
                    if fract != 0. {
                        let next = mix.frame(i + 1);
                        for c in 0..2 {
                            s[c] += fract * (next[c] - s[c]);
                        }
                    }
                    for (ch, sample) in out.iter_mut().enumerate() {
                        let value = if channels == 1 {
                            (s[0] + s[1]) * 0.5
                        } else {
                            s.get(ch).copied().unwrap_or(0.)
                        };
                        *sample = T::from_sample(value.clamp(-1., 1.));
                    }
                    pos += step;
                }
                // Leave one buffer in the device before reporting completion.
                position.store(
                    (pos - step * (buf.len() / channels) as f64).min(end as f64) as usize,
                    Ordering::Relaxed,
                );
            },
            move |e| {
                let _ = tx.send(e.into());
            },
            None,
        )?;
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trims_keep_timeline_and_mix_respects_solo() {
        let mut a = Track::new("A".into(), vec![[0.1; 2], [0.2; 2], [0.3; 2]]).unwrap();
        a.start = 2;
        a.trim_start(3);
        a.trim_end(4);
        let mut p = Project::default();
        p.add(a.clone(), Format::default());
        p.add(a, Format::default());
        assert_eq!(p.len(), 4);
        assert_eq!(p.mix().frame(2), [0.; 2]);
        assert_eq!(p.mix().frame(3), [0.4; 2]);
        p.tracks[0].solo = true;
        assert_eq!(p.mix().frame(3), [0.2; 2]);
        p.tracks[0].muted = true;
        assert_eq!(p.mix().frame(3), [0.; 2]);
        assert_eq!(p.mix().frame(4), [0.; 2]);
    }
    #[test]
    fn conversion_preserves_duration_and_alignment() {
        for (from, to) in [(44100, 48000), (32000, 48000), (48000, 44100)] {
            let mut source = vec![[0.; 2]; from as usize];
            source[from as usize / 2][0] = 1.;
            let out = resample(source, from, to).unwrap();
            assert_eq!(out.len(), to as usize);
            let (peak, frame) = out
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a[0].abs().total_cmp(&b[0].abs()))
                .unwrap();
            assert_eq!(peak, to as usize / 2, "{from} -> {to}");
            assert!(frame[0] > 0.8, "{from} -> {to}: {}", frame[0]);
            assert!(out.iter().all(|frame| frame[1] == 0.));
        }
    }
}
