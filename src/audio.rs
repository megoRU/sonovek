mod dynamics;
mod equalizer;
mod noise;
pub mod project_file;
mod storage;
pub use dynamics::{Compressor, Limiter};
pub use equalizer::Equalizer;
pub use noise::{NoiseProfile, NoiseSettings};
use storage::Samples;
pub use storage::TrackWriter;
pub(crate) use storage::{render_mix, resampled_len};

use anyhow::{Context, Result};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicUsize, Ordering},
    mpsc,
};

pub type Frame = [f32; 2];
pub const BLOCK: usize = 256;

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
            if matches!(self.bits, 24 | 32) {
                "а"
            } else {
                ""
            },
            self.bitrate()
        )
    }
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
    pieces: Arc<Vec<Piece>>,
    pub start: usize,
    offset: usize,
    pub len: usize,
    // Source coordinates keep split and trimmed clips on the same envelope.
    fade_in: Option<std::ops::Range<usize>>,
    fade: Option<std::ops::Range<usize>>,
}

// Edits replace only the selected samples. Split clips and undo snapshots
// continue to share their original audio and waveform caches.
#[derive(Clone)]
struct Piece {
    start: usize,
    offset: usize,
    data: Arc<WaveData>,
}

struct WaveData {
    samples: Samples,
    peaks: Vec<Vec<f32>>,
}

fn intersection(clips: &[Clip], target: &std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
    let start = target.start.max(clips.first()?.start);
    let end = target.end.min(clips.last()?.end());
    (start < end).then_some(start..end)
}

struct Selection<'a> {
    clips: &'a [Clip],
    range: std::ops::Range<usize>,
    rate: u32,
}

impl Selection<'_> {
    fn frames(&self) -> impl Iterator<Item = Frame> {
        self.clips.iter().flat_map(|clip| {
            let start = self.range.start.max(clip.start);
            let end = self.range.end.min(clip.end());
            (start..end).map(move |at| clip.sample(at - clip.start))
        })
    }

    // Crossfade over 3 ms only where an edit meets untouched audio.
    fn blend(&self, at: usize) -> f32 {
        let ramp = (self.rate as f32 * 0.003).max(1.);
        let mut blend = 1f32;
        if self.range.start > self.clips[0].start {
            blend = blend.min((at - self.range.start) as f32 / ramp);
        }
        if self.range.end < self.clips.last().unwrap().end() {
            blend = blend.min((self.range.end - 1 - at) as f32 / ramp);
        }
        blend
    }
}

impl Track {
    // One continuous render across cuts. Gaps reset the processor, and the
    // original track stays available for preview and undo.
    fn process_selection(
        mut self,
        range: std::ops::Range<usize>,
        rate: u32,
        mut render: impl FnMut(&Selection<'_>, &mut TrackWriter) -> Result<()>,
    ) -> Result<Self> {
        for clips in self.clips.chunk_by_mut(|a, b| a.end() == b.start) {
            let Some(selected) = intersection(clips, &range) else {
                continue;
            };
            let mut writer = TrackWriter::new(rate, rate, 32)?;
            render(
                &Selection {
                    clips,
                    range: selected.clone(),
                    rate,
                },
                &mut writer,
            )?;
            let data = Arc::new(writer.finish_audio()?);
            anyhow::ensure!(
                data.samples.len() == selected.len(),
                "Эффект изменил длину выделения"
            );
            for clip in clips {
                let start = selected.start.max(clip.start);
                let end = selected.end.min(clip.end());
                if start < end {
                    clip.replace_audio(
                        start - clip.start..end - clip.start,
                        data.clone(),
                        start - selected.start,
                    );
                }
            }
        }
        Ok(self)
    }

    fn gain(&self) -> f32 {
        10f32.powf(self.gain_db as f32 / 20.)
    }

    #[cfg(test)]
    pub fn new(name: String, samples: Vec<Frame>) -> Result<Self> {
        let mut writer = TrackWriter::new(48000, 48000, 32)?;
        for frame in samples {
            writer.push(frame)?;
        }
        writer.finish(name)
    }

    fn from_audio(name: String, audio: WaveData) -> Self {
        Self {
            name,
            clips: vec![Clip {
                len: audio.samples.len(),
                pieces: Arc::new(vec![Piece {
                    start: 0,
                    offset: 0,
                    data: Arc::new(audio),
                }]),
                start: 0,
                offset: 0,
                fade_in: None,
                fade: None,
            }],
            ..Self::default()
        }
    }
    pub fn end(&self) -> usize {
        self.clips.last().map_or(0, Clip::end)
    }
    pub fn clip_at(&self, frame: usize) -> Option<usize> {
        let i = self.clips.partition_point(|c| c.end() <= frame);
        self.clips.get(i).filter(|c| c.start <= frame).map(|_| i)
    }
    pub fn contiguous_range_at(&self, frame: usize) -> Option<std::ops::Range<usize>> {
        let hit = self.clip_at(frame)?;
        let mut first = hit;
        let mut last = hit;
        while first > 0 && self.clips[first - 1].end() == self.clips[first].start {
            first -= 1;
        }
        while last + 1 < self.clips.len() && self.clips[last].end() == self.clips[last + 1].start {
            last += 1;
        }
        Some(self.clips[first].start..self.clips[last].end())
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
    // Split only at the two boundaries. The untouched pieces retain their
    // original sample offsets, effect renders and fade envelopes.
    fn remove_span(&mut self, range: std::ops::Range<usize>) -> usize {
        self.split(range.start);
        self.split(range.end);
        let first = self.clips.partition_point(|c| c.end() <= range.start);
        let last = self.clips.partition_point(|c| c.start < range.end);
        self.clips.drain(first..last);
        first
    }

    pub fn overwrite(&mut self, start: usize, mut take: Clip) -> usize {
        take.start = start;
        let index = self.remove_span(start..take.end());
        self.clips.insert(index, take);
        index
    }

    pub fn delete_range(&mut self, range: std::ops::Range<usize>) {
        if range.is_empty() {
            return;
        }
        let duration = range.len();
        let first = self.remove_span(range);
        for clip in &mut self.clips[first..] {
            clip.start -= duration;
        }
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
    fn piece_at(&self, source: usize) -> usize {
        self.pieces.partition_point(|p| p.start <= source) - 1
    }

    fn sample(&self, local: usize) -> Frame {
        let source = self.offset + local;
        let piece = &self.pieces[self.piece_at(source)];
        piece.data.samples[piece.offset + (source - piece.start)]
    }

    fn replace_audio(&mut self, local: std::ops::Range<usize>, data: Arc<WaveData>, offset: usize) {
        let start = self.offset + local.start;
        let end = self.offset + local.end;
        let tail = (local.end < self.len).then(|| {
            let p = &self.pieces[self.piece_at(end)];
            Piece {
                start: end,
                offset: p.offset + (end - p.start),
                data: p.data.clone(),
            }
        });
        let pieces = Arc::make_mut(&mut self.pieces);
        let from = pieces.partition_point(|p| p.start < start);
        let to = pieces.partition_point(|p| p.start <= end);
        pieces.splice(
            from..to,
            [Piece {
                start,
                offset,
                data,
            }]
            .into_iter()
            .chain(tail),
        );
    }

    pub fn fade_in_len(&self) -> usize {
        self.fade_in
            .as_ref()
            .map_or(0, |fade| fade.end.saturating_sub(self.offset).min(self.len))
    }
    pub fn set_fade_in_len(&mut self, frames: usize) {
        let len = frames.min(self.len - self.fade_len());
        self.fade_in = (len > 0).then(|| self.offset..self.offset + len);
    }
    pub fn fade_len(&self) -> usize {
        self.fade.as_ref().map_or(0, |fade| {
            (self.offset + self.len).saturating_sub(fade.start.max(self.offset))
        })
    }
    pub fn set_fade_len(&mut self, frames: usize) {
        let end = self.offset + self.len;
        let len = frames.min(self.len - self.fade_in_len());
        self.fade = (len > 0).then(|| end - len..end);
    }
    pub fn fade_gain(&self, frame: usize) -> f32 {
        let source = self.offset + frame;
        if let Some(fade) = &self.fade_in
            && source < fade.end
        {
            return source.saturating_sub(fade.start) as f32 / (fade.len() - 1).max(1) as f32;
        }
        let Some(fade) = &self.fade else { return 1. };
        if source < fade.start {
            return 1.;
        }
        (fade.end - 1).saturating_sub(source) as f32 / (fade.len() - 1).max(1) as f32
    }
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
        let end = (self.offset + last.min(self.len)).max(start + 1);
        let mut peak = 0f32;
        for (index, piece) in self.pieces.iter().enumerate().skip(self.piece_at(start)) {
            if piece.start >= end {
                break;
            }
            let next = self.pieces.get(index + 1).map_or(end, |p| p.start.min(end));
            let from = piece.offset + (start.max(piece.start) - piece.start);
            let to = piece.offset + (next - piece.start);
            peak = peak.max(piece.data.peak(from, to));
        }
        peak
    }
}

impl WaveData {
    fn new(samples: Samples, base_peaks: Vec<f32>) -> Self {
        let mut peaks = vec![base_peaks];
        // Bound waveform work by the number of visible bars even on long takes.
        while let Some(level) = peaks.last().filter(|level| level.len() > 8) {
            let next = level
                .chunks(8)
                .map(|chunk| chunk.iter().copied().fold(0., f32::max))
                .collect();
            peaks.push(next);
        }
        Self { samples, peaks }
    }

    fn peak(&self, start: usize, end: usize) -> f32 {
        if end.saturating_sub(start) < BLOCK {
            return (start..end.max(start + 1))
                .flat_map(|i| self.samples[i])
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
    /// Find a legal start and insertion index, snapping either edge to another clip.
    pub fn drag_placement(
        &self,
        source: usize,
        index: usize,
        destination: usize,
        desired: usize,
        tolerance: usize,
    ) -> Option<(usize, usize)> {
        let track = &self.tracks[destination];
        let len = self.tracks[source].clips[index].len;
        let (min, max) = if source == destination {
            track.move_bounds(index)
        } else {
            (0, usize::MAX - len)
        };
        let desired = desired.clamp(min, max);
        let slot_at = |start: usize| {
            if source == destination {
                return Some(index);
            }
            let slot = track.clips.partition_point(|clip| clip.end() <= start);
            track
                .clips
                .get(slot)
                .is_none_or(|next| start + len <= next.start)
                .then_some(slot)
        };
        let mut nearest = None;
        for (lane, other) in self.tracks.iter().enumerate() {
            for (i, clip) in other.clips.iter().enumerate() {
                if (lane, i) == (source, index) {
                    continue;
                }
                for edge in [clip.start, clip.end()] {
                    for start in [Some(edge), edge.checked_sub(len)].into_iter().flatten() {
                        let distance = desired.abs_diff(start);
                        if distance <= tolerance
                            && (min..=max).contains(&start)
                            && nearest.is_none_or(|(best, _, _)| distance < best)
                            && let Some(slot) = slot_at(start)
                        {
                            nearest = Some((distance, start, slot));
                        }
                    }
                }
            }
        }
        nearest
            .map(|(_, start, slot)| (start, slot))
            .or_else(|| slot_at(desired).map(|slot| (desired, slot)))
    }
    pub fn include_format(&mut self, format: Format) {
        self.format.channels = self.format.channels.max(format.channels);
        self.format.bits = self.format.bits.max(format.bits);
    }

    pub fn add(&mut self, track: Track, format: Format, target: Option<usize>) -> usize {
        if self.len() == 0 {
            self.format = format;
        }
        self.include_format(format);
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
                t.gain()
            }
        })
    }
    pub fn mix(&self) -> Mix {
        Mix {
            rate: self.format.rate,
            tracks: self.tracks.iter().cloned().zip(self.gains()).collect(),
        }
    }
}
pub struct Mix {
    rate: u32,
    tracks: Vec<(Track, f32)>,
}
impl Mix {
    pub fn frame(&self, at: usize) -> Frame {
        let mut sum = [0.; 2];
        for (t, gain) in &self.tracks {
            if *gain != 0.
                && let Some(i) = t.clip_at(at)
            {
                let clip = &t.clips[i];
                let local = at - clip.start;
                let s = clip.sample(local);
                let gain = *gain * clip.fade_gain(local);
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
    pub fn update_preview_gain(&self, track: &Track) {
        self.gains[0].store(track.gain().to_bits(), Ordering::Relaxed);
    }

    pub fn update_gains(&self, project: &Project) {
        for (gain, value) in self.gains.iter().zip(project.gains()) {
            gain.store(value.to_bits(), Ordering::Relaxed);
        }
    }
    pub fn start(project: &Project, at: usize) -> Result<Self> {
        Self::start_range(project, at..project.len())
    }

    pub fn start_range(project: &Project, range: std::ops::Range<usize>) -> Result<Self> {
        Self::start_mix(project.mix(), range)
    }

    pub fn preview(
        track: &Track,
        subtract: Option<&Track>,
        rate: u32,
        range: std::ops::Range<usize>,
    ) -> Result<Self> {
        let gain = track.gain();
        let mut tracks = vec![(track.clone(), gain)];
        if let Some(original) = subtract {
            tracks.push((original.clone(), -gain));
        }
        Self::start_mix(Mix { tracks, rate }, range)
    }

    fn start_mix(mix: Mix, range: std::ops::Range<usize>) -> Result<Self> {
        let (lifetime, stop) = mpsc::channel();
        let (tx, errors) = mpsc::channel();
        let cursor = Arc::new(AtomicUsize::new(range.start));
        let position = cursor.clone();
        let gains: Arc<[AtomicU32]> = mix
            .tracks
            .iter()
            .map(|(_, g)| AtomicU32::new(g.to_bits()))
            .collect();
        let levels = gains.clone();
        // Opening and dropping a WASAPI stream can wait on a driver.
        std::thread::Builder::new()
            .name("playback".into())
            .spawn(move || {
                let result = Self::connect(mix, range.end, position, levels, tx.clone()).and_then(
                    |stream| {
                        if matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                            stream.play()?;
                            let _ = stop.recv();
                        }
                        Ok(())
                    },
                );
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
        mix: Mix,
        end: usize,
        position: Arc<AtomicUsize>,
        levels: Arc<[AtomicU32]>,
        tx: mpsc::Sender<anyhow::Error>,
    ) -> Result<cpal::Stream> {
        let (device, config) = output_device()?;
        match config.sample_format() {
            SampleFormat::F32 => Self::open::<f32>(device, config, mix, end, position, levels, tx),
            SampleFormat::I16 => Self::open::<i16>(device, config, mix, end, position, levels, tx),
            SampleFormat::I32 => Self::open::<i32>(device, config, mix, end, position, levels, tx),
            SampleFormat::U16 => Self::open::<u16>(device, config, mix, end, position, levels, tx),
            f => anyhow::bail!("Формат выхода {f} не поддерживается"),
        }
    }
    fn open<T: SizedSample + FromSample<f32>>(
        device: cpal::Device,
        config: cpal::SupportedStreamConfig,
        mut mix: Mix,
        end: usize,
        position: Arc<AtomicUsize>,
        levels: Arc<[AtomicU32]>,
        tx: mpsc::Sender<anyhow::Error>,
    ) -> Result<cpal::Stream> {
        let channels = config.channels() as usize;
        let step = mix.rate as f64 / config.sample_rate() as f64;
        let mut pos = position.load(Ordering::Relaxed) as f64;
        let stream = device.build_output_stream(
            config.into(),
            move |buf: &mut [T], _| {
                for ((_, gain), level) in mix.tracks.iter_mut().zip(levels.iter()) {
                    *gain = f32::from_bits(level.load(Ordering::Relaxed));
                }
                for out in buf.chunks_exact_mut(channels) {
                    let i = pos as usize;
                    let mut s = if i < end { mix.frame(i) } else { [0.; 2] };
                    let fract = pos.fract() as f32;
                    if fract != 0. && i < end {
                        let next = if i + 1 < end {
                            mix.frame(i + 1)
                        } else {
                            [0.; 2]
                        };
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
    use anyhow::ensure;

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
    fn overdub_preserves_both_sides_across_cuts_gaps_and_fades() -> Result<()> {
        let mut track = Track::new("Voice".into(), vec![[0.8; 2]; 20])?;
        track.clips[0].set_fade_in_len(8);
        track.clips[0].set_fade_len(8);
        for cut in [5, 9, 14] {
            track.split(cut);
        }
        track.clips[1].trim_end(7);
        let mut project = Project::default();
        project.add(track, Format::default(), None);
        let original = project.mix();
        let take = Track::new("Take".into(), vec![[0.25; 2]; 11])?;
        let index = project.tracks[0].overwrite(4, take.clips[0].clone());
        assert_eq!(index, 1);
        assert_eq!(project.len(), 20);
        assert_eq!(project.tracks[0].clips.len(), 3);
        let edited = project.mix();
        for i in 0..20 {
            assert_eq!(
                edited.frame(i),
                if (4..15).contains(&i) {
                    [0.25; 2]
                } else {
                    original.frame(i)
                }
            );
        }
        project.tracks[0].overwrite(15, take.clips[0].clone());
        assert_eq!(project.len(), 26);
        assert_eq!(project.mix().frame(25), [0.25; 2]);
        Ok(())
    }

    #[test]
    fn recording_beyond_the_end_keeps_the_gap_silent() -> Result<()> {
        let mut project = Project::default();
        let original = Track::new("Voice".into(), vec![[0.25; 2]; 4])?;
        project.add(original, Format::default(), None);
        let take = Track::new("Take".into(), vec![[0.5; 2]; 2])?;
        project.tracks[0].overwrite(7, take.clips[0].clone());
        let mix = project.mix();
        assert_eq!(project.len(), 9);
        assert_eq!(mix.frame(3), [0.25; 2]);
        for i in 4..7 {
            assert_eq!(mix.frame(i), [0.; 2]);
        }
        assert_eq!(mix.frame(7), [0.5; 2]);
        Ok(())
    }

    #[test]
    fn punch_in_and_delete_match_sample_edits_at_every_boundary() -> Result<()> {
        let mut original = Project::default();
        let mut track = Track::new(
            "Voice".into(),
            (1..=12).map(|i| [i as f32 / 16.; 2]).collect(),
        )?;
        track.split(4);
        track.split(8);
        track.clips[1].trim_start(6);
        original.add(track, Format::default(), None);
        let before = original.mix();
        let take = Track::new("Take".into(), vec![[-0.5; 2]; 12])?;
        for start in 0..=12 {
            for len in 1..=12 {
                let mut clip = take.clips[0].clone();
                clip.trim_end(len);
                let mut project = original.clone();
                project.tracks[0].overwrite(start, clip);
                let after = project.mix();
                let mut cut = original.clone();
                cut.tracks[0].delete_range(start..start + len);
                let shorter = cut.mix();
                for i in 0..=24 {
                    let expected = if (start..start + len).contains(&i) {
                        [-0.5; 2]
                    } else {
                        before.frame(i)
                    };
                    assert_eq!(after.frame(i), expected);
                    assert_eq!(
                        shorter.frame(i),
                        before.frame(if i < start { i } else { i + len })
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn delete_range_closes_only_the_selected_time_and_can_empty_the_lane() -> Result<()> {
        let mut track = Track::new(
            "Voice".into(),
            (0..12).map(|i| [i as f32 / 16.; 2]).collect(),
        )?;
        track.split(4);
        track.split(8);
        let undo = track.clone();
        track.delete_range(2..9);
        assert_eq!(track.end(), 5);
        assert_eq!(track.clips[1].start, 2);
        assert_eq!(track.clips[1].sample(0), [9. / 16.; 2]);
        assert_eq!(undo.clips[1].sample(0), [4. / 16.; 2]);
        track.delete_range(0..5);
        assert!(track.clips.is_empty());
        let take = Track::new("Take".into(), vec![[0.25; 2]; 3])?;
        track.overwrite(0, take.clips[0].clone());
        track.overwrite(1, take.clips[0].clone());
        assert_eq!(track.end(), 4);
        Ok(())
    }

    #[test]
    fn contiguous_selection_crosses_cuts_and_stops_at_one_frame_gaps() -> Result<()> {
        let mut track = Track::new("Take".into(), vec![[0.; 2]; 12])?;
        for cut in [2, 4, 6, 8, 10] {
            track.split(cut);
        }
        track.clips[0].trim_end(1);
        track.move_clip(5, 11);
        for frame in 2..10 {
            assert_eq!(track.contiguous_range_at(frame), Some(2..10));
        }
        assert_eq!(track.contiguous_range_at(0), Some(0..1));
        assert_eq!(track.contiguous_range_at(11), Some(11..13));
        for frame in [1, 10, 13] {
            assert_eq!(track.contiguous_range_at(frame), None);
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
    fn fade_reaches_silence_and_survives_splitting_and_moving() -> Result<()> {
        let mut project = Project::default();
        let mut track = Track::new("Take".into(), vec![[1., -1.]; 6])?;
        track.clips[0].set_fade_len(3);
        track.clips[0].set_fade_in_len(6);
        assert_eq!(track.clips[0].fade_in_len(), 3);
        track.split(4);
        track.move_clip(1, 8);
        track.split(1);
        project.add(track, Format::default(), None);
        let mix = project.mix();
        assert_eq!(mix.frame(0), [0.; 2]);
        assert_eq!(mix.frame(1), [0.5, -0.5]);
        assert_eq!(mix.frame(2), [1., -1.]);
        assert_eq!(mix.frame(3), [1., -1.]);
        assert_eq!(mix.frame(8), [0.5, -0.5]);
        assert_eq!(mix.frame(9), [0.; 2]);
        project.tracks[0].clips[2].set_fade_len(0);
        assert_eq!(project.mix().frame(9), [1., -1.]);
        Ok(())
    }

    #[test]
    fn dragging_snaps_both_edges_and_only_uses_free_space() -> Result<()> {
        let moving = Track::new("Moving".into(), vec![[0.; 2]; 10])?;
        let mut other = Track::new("Other".into(), vec![[0.; 2]; 20])?;
        other.split(10);
        other.move_clip(1, 50);
        other.move_clip(0, 20);
        let project = Project {
            tracks: vec![moving, other, Track::default()],
            ..Project::default()
        };
        // The moving clip is ten frames long. The other lane contains 20..30 and 50..60.
        assert_eq!(project.drag_placement(0, 0, 0, 19, 2), Some((20, 0)));
        assert_eq!(project.drag_placement(0, 0, 0, 11, 2), Some((10, 0)));
        assert_eq!(project.drag_placement(0, 0, 0, 1, 2), Some((1, 0)));
        assert_eq!(project.drag_placement(0, 0, 1, 29, 2), Some((30, 1)));
        assert_eq!(project.drag_placement(0, 0, 1, 41, 2), Some((40, 1)));
        assert_eq!(project.drag_placement(0, 0, 1, 35, 2), Some((35, 1)));
        assert_eq!(project.drag_placement(0, 0, 1, 22, 2), None);
        assert_eq!(project.drag_placement(0, 0, 2, 0, 2), Some((0, 0)));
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
            let mut writer = TrackWriter::new(from, to, 32).unwrap();
            for frame in source {
                writer.push(frame).unwrap();
            }
            let track = writer.finish("take".into()).unwrap();
            let out = (0..track.end())
                .map(|i| track.clips[0].sample(i))
                .collect::<Vec<_>>();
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
