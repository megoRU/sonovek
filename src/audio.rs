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
    let mut fft = FftFixedInOut::<f32>::new(from as usize, to as usize, chunk, 2)
        .context("Не удалось настроить пересчёт частоты звука")?;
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
        let (used, written) = fft
            .process_into_buffer(&src, &mut dst, None)
            .context("Не удалось пересчитать частоту звука")?;
        read += used;
        let end = written.min(skip + frames - result.len());
        result.extend((skip..end).map(|i| [dst[0][i], dst[1][i]]));
        skip = skip.saturating_sub(written);
    }
    Ok(result)
}

#[derive(Clone, Default)]
pub struct Track {
    pub name: String,
    // Sorted, non-overlapping clips share the lane's mixer controls.
    pub clips: Vec<Clip>,
    pub gain_db: i32,
    pub muted: bool,
    pub solo: bool,
}

#[derive(Clone)]
pub struct Clip {
    samples: Arc<Vec<Frame>>,
    peaks: Arc<Vec<Vec<f32>>>,
    pub start: usize,
    offset: usize,
    pub len: usize,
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
            clips: vec![Clip {
                len: samples.len(),
                samples: Arc::new(samples),
                peaks: Arc::new(peaks),
                start: 0,
                offset: 0,
            }],
            ..Self::default()
        })
    }
    pub fn end(&self) -> usize {
        self.clips.last().map_or(0, Clip::end)
    }
    pub fn clip_at(&self, frame: usize) -> Option<usize> {
        let i = self.clips.partition_point(|c| c.end() <= frame);
        self.clips.get(i).filter(|c| c.start <= frame).map(|_| i)
    }
    pub fn cut_at(&self, frame: usize) -> Option<usize> {
        self.clip_at(frame).filter(|&i| self.clips[i].start < frame)
    }
    pub fn split(&mut self, frame: usize) -> Option<usize> {
        let i = self.cut_at(frame)?;
        let mut right = self.clips[i].clone();
        right.trim_start(frame);
        self.clips[i].trim_end(frame);
        self.clips.insert(i + 1, right);
        Some(i + 1)
    }
    pub fn move_bounds(&self, i: usize) -> (usize, usize) {
        let min = if i == 0 { 0 } else { self.clips[i - 1].end() };
        let max = self.clips.get(i + 1).map_or(usize::MAX, |c| c.start) - self.clips[i].len;
        (min, max)
    }
    pub fn move_clip(&mut self, i: usize, start: usize) {
        let (min, max) = self.move_bounds(i);
        self.clips[i].start = start.clamp(min, max);
    }
}

impl Clip {
    pub fn end(&self) -> usize {
        self.start + self.len
    }
    fn contains_cut(&self, at: usize) -> bool {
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
    pub fn add(&mut self, track: Track, format: Format, target: Option<usize>) -> usize {
        if self.len() == 0 {
            self.format = format;
        }
        self.format.channels = self.format.channels.max(format.channels);
        self.format.bits = self.format.bits.max(format.bits);
        if let Some(i) = target.filter(|&i| self.tracks.get(i).is_some_and(|t| t.clips.is_empty()))
        {
            self.tracks[i].name = track.name;
            self.tracks[i].clips = track.clips;
            return i;
        }
        self.tracks.push(track);
        self.tracks.len() - 1
    }
    fn gains(&self) -> impl Iterator<Item = f32> {
        let solo = self.tracks.iter().any(|t| t.solo && !t.clips.is_empty());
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
            if *gain != 0.
                && let Some(i) = t.clip_at(at)
            {
                let clip = &t.clips[i];
                let s = clip.samples[clip.offset + at - clip.start];
                sum[0] += s[0] * gain;
                sum[1] += s[1] * gain;
            }
        }
        sum
    }
}

fn output_device() -> Result<(cpal::Device, cpal::SupportedStreamConfig)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("Нет устройства вывода")?;
    match device.default_output_config() {
        Ok(config) => Ok((device, config)),
        // CPAL 0.18 uses ActivateAudioInterfaceAsync for the WASAPI default
        // device, which can fail with RPC_E_CHANGED_MODE. Resolving the same
        // endpoint by ID uses IMMDevice::Activate for both config and stream.
        #[cfg(windows)]
        Err(error) if error.kind() == cpal::ErrorKind::BackendError => {
            let endpoint = host.device_by_id(&device.id()?).context(error)?;
            let config = endpoint
                .default_output_config()
                .context("Не удалось получить формат устройства вывода")?;
            Ok((endpoint, config))
        }
        Err(error) => Err(error.into()),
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
        let (device, config) = output_device()?;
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

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a Windows audio output device"]
    fn wasapi_playback_advances_cursor() -> Result<()> {
        use std::time::{Duration, Instant};

        let mut project = Project::default();
        let format = Format::default();
        let silence = vec![[0.; 2]; format.rate as usize / 10];
        project.add(Track::new("Silence".into(), silence)?, format, None);
        let player = Playback::start(&project, 0)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while player.cursor.load(Ordering::Relaxed) == 0 {
            match player.errors.recv_timeout(Duration::from_millis(20)) {
                Ok(error) => return Err(error),
                Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("Playback stopped"),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    ensure!(Instant::now() < deadline, "Playback cursor stalled");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn split_keeps_one_lane_and_preserves_every_sample() -> Result<()> {
        let mut project = Project::default();
        let mut track = Track::new("Take".into(), vec![[0.1; 2], [0.2; 2], [0.3; 2], [0.4; 2]])?;
        track.clips[0].start = 4;
        track.clips[0].trim_start(5);
        track.solo = true;
        track.gain_db = -3;
        project.add(track, Format::default(), None);
        let before = project.mix();
        let track = &mut project.tracks[0];
        assert_eq!(track.split(5), None);
        assert_eq!(track.split(8), None);
        assert_eq!(track.split(6), Some(1));
        assert_eq!(track.split(6), None);
        assert_eq!(track.split(7), Some(2));
        assert_eq!(track.clips.len(), 3);
        assert_eq!(track.clip_at(6), Some(1));
        assert_eq!(track.clip_at(8), None);
        assert_eq!(project.tracks.len(), 1);
        let after = project.mix();
        for at in 0..=8 {
            assert_eq!(after.frame(at), before.frame(at));
        }
        Ok(())
    }

    #[test]
    fn moving_and_deleting_clips_preserves_their_neighbours() -> Result<()> {
        let mut p = Project::default();
        let mut t = Track::new("Take".into(), vec![[0.1; 2], [0.2; 2], [0.3; 2]])?;
        t.split(1);
        t.split(2);
        t.move_clip(2, 5);
        t.move_clip(1, 0);
        assert_eq!(t.clips[1].start, 1);
        t.move_clip(1, 10);
        assert_eq!(t.clips[1].start, 4);
        assert_eq!(t.clip_at(3), None);
        assert_eq!(t.split(3), None);
        t.clips.remove(1);
        p.add(t, Format::default(), None);
        assert_eq!(p.len(), 6);
        let mix = p.mix();
        assert_eq!(mix.frame(0), [0.1; 2]);
        assert_eq!(mix.frame(4), [0.; 2]);
        assert_eq!(mix.frame(5), [0.3; 2]);
        Ok(())
    }

    #[test]
    fn filling_empty_tracks_preserves_controls_and_existing_audio() -> Result<()> {
        let mut p = Project::default();
        p.tracks.push(Track {
            muted: true,
            ..Track::default()
        });
        assert_eq!(p.len(), 0);
        assert_eq!(p.mix().frame(0), [0.; 2]);
        let format = Format {
            rate: 44100,
            bits: 16,
            channels: 2,
        };
        let t = Track::new("Audio".into(), vec![[0.5; 2]; 4])?;
        assert_eq!(p.add(t.clone(), format, Some(0)), 0);
        assert_eq!(p.format, format);
        assert_eq!(p.len(), 4);
        assert!(p.tracks[0].muted);
        assert_eq!(p.add(t, format, Some(0)), 1);
        p.tracks.push(Track {
            solo: true,
            ..Track::default()
        });
        assert_eq!(p.mix().frame(0), [0.5; 2]);
        Ok(())
    }

    #[test]
    fn trims_keep_timeline_and_mix_respects_solo() {
        let mut a = Track::new("A".into(), vec![[0.1; 2], [0.2; 2], [0.3; 2]]).unwrap();
        a.clips[0].start = 2;
        a.clips[0].trim_start(3);
        a.clips[0].trim_end(4);
        let mut p = Project::default();
        p.add(a.clone(), Format::default(), None);
        p.add(a, Format::default(), None);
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
