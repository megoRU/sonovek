use super::{BLOCK, Frame, Track, WaveData};
use anyhow::{Context, Result, ensure};
use memmap2::{Mmap, MmapOptions};
use rubato::{FftFixedInOut, Resampler};
use std::{fs::File, io::Write, ops::Index};

// Spill complete 1 MiB batches. The last batch stays in memory, including
// when a disk write fails partway through it.
const BATCH: usize = BLOCK * 512;

pub(super) struct Samples {
    mapped: Option<Mmap>,
    tail: Vec<Frame>,
}

impl Samples {
    fn prefix(&self) -> &[Frame] {
        self.mapped.as_deref().map_or(&[], bytemuck::cast_slice)
    }

    pub(super) fn len(&self) -> usize {
        self.prefix().len() + self.tail.len()
    }
}

impl Index<usize> for Samples {
    type Output = Frame;

    fn index(&self, index: usize) -> &Frame {
        let prefix = self.prefix();
        if index < prefix.len() {
            &prefix[index]
        } else {
            &self.tail[index - prefix.len()]
        }
    }
}

struct Storage {
    file: Option<File>,
    written: usize,
    tail: Vec<Frame>,
    peaks: Vec<f32>,
    bits: u16,
}

impl Storage {
    fn push(&mut self, mut frame: Frame) -> Result<()> {
        if self.tail.len() == BATCH {
            if self.file.is_none() {
                self.file =
                    Some(tempfile::tempfile().context("Не удалось создать временный файл")?);
            }
            self.file
                .as_mut()
                .unwrap()
                .write_all(bytemuck::cast_slice(&self.tail))
                .context("Не удалось записать звук во временный файл")?;
            self.written += self.tail.len();
            self.collect_peaks();
            self.tail.clear();
        }
        if self.bits < 32 {
            for s in &mut frame {
                *s = crate::wav::pcm(*s, self.bits) as f32 / (1u32 << (self.bits - 1)) as f32;
            }
        }
        self.tail.push(frame);
        Ok(())
    }

    fn collect_peaks(&mut self) {
        self.peaks.extend(
            self.tail
                .chunks(BLOCK)
                .map(|chunk| chunk.iter().flatten().fold(0f32, |v, s| v.max(s.abs()))),
        );
    }

    fn into_audio(mut self) -> Result<WaveData> {
        ensure!(self.written > 0 || !self.tail.is_empty(), "Пустая дорожка");
        self.collect_peaks();
        let mapped = if self.written == 0 {
            None
        } else {
            let file = self.file.take().unwrap();
            let bytes = self
                .written
                .checked_mul(size_of::<Frame>())
                .context("Переполнение размера дорожки")?;
            // SAFETY: this is a private unnamed temporary file. Its sole handle
            // is dropped here, and only fully written frames are mapped read-only.
            Some(
                unsafe { MmapOptions::new().len(bytes).map(&file) }
                    .context("Не удалось открыть временную дорожку")?,
            )
        };
        Ok(WaveData::new(
            Samples {
                mapped,
                tail: self.tail,
            },
            self.peaks,
        ))
    }
}

// One continuous resampler per take. Neither input packet boundaries nor
// disk batches reset the filter or round the duration independently.
pub struct TrackWriter {
    storage: Storage,
    converter: Option<Converter>,
}

impl TrackWriter {
    pub fn new(from: u32, to: u32, bits: u16) -> Result<Self> {
        ensure!(from > 0 && to > 0, "Некорректная частота дискретизации");
        Ok(Self {
            storage: Storage {
                file: None,
                written: 0,
                tail: Vec::new(),
                peaks: Vec::new(),
                bits,
            },
            converter: (from != to).then(|| Converter::new(from, to)).transpose()?,
        })
    }

    pub fn push(&mut self, frame: Frame) -> Result<()> {
        let Some(c) = &mut self.converter else {
            return self.storage.push(frame);
        };
        c.push(frame, &mut |s| self.storage.push(s))
    }

    pub fn finish(self, name: String) -> Result<Track> {
        Ok(Track::from_audio(name, self.finish_audio()?))
    }

    pub(super) fn finish_audio(mut self) -> Result<WaveData> {
        self.flush()?;
        self.storage.into_audio()
    }

    pub fn flush(&mut self) -> Result<()> {
        if let Some(c) = &mut self.converter {
            c.flush(&mut |s| self.storage.push(s))?;
        }
        Ok(())
    }

    // Recording can retain the complete prefix even after an I/O failure.
    pub fn into_track(self, name: String) -> Result<Track> {
        Ok(Track::from_audio(name, self.storage.into_audio()?))
    }
}

struct Converter {
    fft: FftFixedInOut<f32>,
    src: Vec<Vec<f32>>,
    dst: Vec<Vec<f32>>,
    filled: usize,
    skip: usize,
    total: usize,
    emitted: usize,
    from: u32,
    to: u32,
}

pub(crate) fn resampled_len(frames: usize, from: u32, to: u32) -> Result<usize> {
    let count = (frames as u128 * u128::from(to) + u128::from(from) / 2) / u128::from(from);
    usize::try_from(count).context("Переполнение размера дорожки")
}

impl Converter {
    fn new(from: u32, to: u32) -> Result<Self> {
        let (mut a, mut b) = (from, to);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        // Rubato 0.14 rounds in output frames. Both block lengths must be
        // even to align the sinc center with output_delay().
        let chunk = 2048_usize.next_multiple_of(2 * (to / a) as usize);
        let fft = FftFixedInOut::<f32>::new(from as usize, to as usize, chunk, 2)
            .context("Не удалось настроить пересчёт частоты звука")?;
        Ok(Self {
            src: fft.input_buffer_allocate(true),
            dst: fft.output_buffer_allocate(true),
            filled: 0,
            skip: fft.output_delay(),
            fft,
            total: 0,
            emitted: 0,
            from,
            to,
        })
    }

    fn output_len(&self) -> Result<usize> {
        resampled_len(self.total, self.from, self.to)
    }

    fn push(&mut self, frame: Frame, emit: &mut impl FnMut(Frame) -> Result<()>) -> Result<()> {
        self.src[0][self.filled] = frame[0];
        self.src[1][self.filled] = frame[1];
        self.filled += 1;
        self.total += 1;
        if self.filled == self.fft.input_frames_next() {
            self.process(emit)?;
        }
        Ok(())
    }

    fn flush(&mut self, emit: &mut impl FnMut(Frame) -> Result<()>) -> Result<()> {
        while self.emitted < self.output_len()? {
            for channel in &mut self.src {
                channel[self.filled..].fill(0.);
            }
            self.process(emit)?;
        }
        Ok(())
    }

    fn process(&mut self, emit: &mut impl FnMut(Frame) -> Result<()>) -> Result<()> {
        let (_, written) = self
            .fft
            .process_into_buffer(&self.src, &mut self.dst, None)
            .context("Не удалось пересчитать частоту звука")?;
        let remaining = self.output_len()? - self.emitted;
        let end = written.min(self.skip.saturating_add(remaining));
        for i in self.skip..end {
            emit([self.dst[0][i], self.dst[1][i]])?;
            self.emitted += 1;
        }
        self.skip = self.skip.saturating_sub(written);
        self.filled = 0;
        Ok(())
    }
}

pub(crate) fn render_mix(
    project: &super::Project,
    format: super::Format,
    mut write: impl FnMut(&[f32]) -> Result<()>,
) -> Result<()> {
    let rate = format.rate;
    let mut emit = |frame: Frame| {
        if format.channels == 1 {
            write(&[(frame[0] + frame[1]) * 0.5])
        } else {
            write(&frame)
        }
    };
    let mix = project.mix();
    let len = project.len();
    ensure!(
        resampled_len(len, project.format.rate, rate)? > 0,
        "Слишком короткий фрагмент для выбранной частоты"
    );
    if rate == project.format.rate {
        for at in 0..len {
            emit(mix.frame(at))?;
        }
    } else {
        let mut converter = Converter::new(project.format.rate, rate)?;
        for at in 0..len {
            converter.push(mix.frame(at), &mut emit)?;
        }
        converter.flush(&mut emit)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{Format, Project};

    #[test]
    fn mapped_batches_and_tail_survive_splits_and_undo() -> Result<()> {
        let mut writer = TrackWriter::new(48000, 48000, 32)?;
        for i in 0..2 * BATCH + 1 {
            writer.push(match i {
                0 => [0.125; 2],
                BATCH => [0.25; 2],
                i if i == 2 * BATCH - 1 => [-0.5; 2],
                i if i == 2 * BATCH => [0.75; 2],
                _ => [0.; 2],
            })?;
        }
        let mut track = writer.finish("take".into())?;
        let clip = &track.clips[0];
        let samples = &clip.pieces[0].data.samples;
        assert_eq!(samples.prefix().len(), 2 * BATCH);
        assert_eq!(samples.tail.len(), 1);
        assert_eq!(clip.peak(2 * BATCH - 1, clip.len), 0.75);
        assert_eq!(clip.peak(0, clip.len), 0.75);
        let undo = track.clone();
        track.split(BATCH);
        track.split(2 * BATCH);
        let mut project = Project::default();
        project.add(track, Format::default(), None);
        let mix = project.mix();
        project.tracks[0] = undo;
        drop(project);
        assert_eq!(mix.frame(0), [0.125; 2]);
        assert_eq!(mix.frame(BATCH), [0.25; 2]);
        assert_eq!(mix.frame(2 * BATCH - 1), [-0.5; 2]);
        assert_eq!(mix.frame(2 * BATCH), [0.75; 2]);
        Ok(())
    }

    #[test]
    fn write_error_keeps_previously_buffered_audio() -> Result<()> {
        let mut writer = TrackWriter::new(48000, 48000, 32)?;
        let file = tempfile::NamedTempFile::new()?;
        writer.storage.file = Some(File::open(file.path())?); // read-only
        writer.storage.tail = vec![[0.25; 2]; BATCH];
        assert!(writer.push([1.; 2]).is_err());
        let track = writer.into_track("partial".into())?;
        assert_eq!(track.end(), BATCH);
        assert_eq!(track.clips[0].sample(BATCH - 1), [0.25; 2]);
        Ok(())
    }

    #[test]
    fn resampling_rounds_once_for_the_whole_take() -> Result<()> {
        let mut c = Converter::new(44100, 48000)?;
        c.total = 44100 * 60 * 60 * 12 + 1;
        assert_eq!(c.output_len()?, 48000 * 60 * 60 * 12 + 1);
        let mut writer = TrackWriter::new(44100, 48000, 24)?;
        for _ in 0..44100 * 4 + 1 {
            writer.push([0.25; 2])?;
        }
        let t = writer.finish("resampled".into())?;
        assert_eq!(t.end(), 48000 * 4 + 1);
        for i in BATCH - 4..BATCH + 4 {
            assert!((t.clips[0].sample(i)[0] - 0.25).abs() < 0.001);
        }
        Ok(())
    }
}
