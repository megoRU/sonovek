use crate::{
    audio::{Format, TrackWriter},
    com::{Apartment, MediaFoundation},
    wav,
};
use anyhow::{Context, Result, ensure};
use std::{path::Path, ptr, slice};
use windows::{Win32::Media::MediaFoundation::*, core::HSTRING};

const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

fn output_format(reader: &IMFSourceReader) -> Result<Format> {
    unsafe {
        let media = reader.GetCurrentMediaType(AUDIO)?;
        let channels = media.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
        let rate = media.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
        let bits = media.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)?;
        ensure!(
            (1..=2).contains(&channels) && (8000..=192000).contains(&rate),
            "Нужен моно- или стереофайл от 8 до 192 кГц"
        );
        ensure!(
            media.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_PCM
                && matches!(bits, 16 | 24 | 32)
                && media.GetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT)? == channels * (bits / 8),
            "Не поддерживается формат звука, полученный от декодера"
        );
        Ok(Format {
            rate,
            channels: channels as u16,
            bits: bits as u16,
        })
    }
}

struct LockedBuffer<'a>(&'a IMFMediaBuffer);

impl Drop for LockedBuffer<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Unlock();
        }
    }
}

fn append_sample(sample: &IMFSample, format: Format, writer: &mut TrackWriter) -> Result<()> {
    let width = usize::from(format.bits / 8);
    let stride = width * usize::from(format.channels);
    unsafe {
        let buf = sample.ConvertToContiguousBuffer()?;
        let mut data = ptr::null_mut();
        let mut len = 0;
        buf.Lock(&mut data, None, Some(&mut len))?;
        let _lock = LockedBuffer(&buf);
        if len == 0 {
            return Ok(());
        }
        ensure!(
            !data.is_null() && (len as usize).is_multiple_of(stride),
            "Декодер вернул неполный аудиокадр"
        );
        // Lock keeps these bytes readable until the guard unlocks the buffer.
        for frame in slice::from_raw_parts(data, len as usize).chunks_exact(stride) {
            writer.push([
                wav::decode(&frame[..width], false),
                wav::decode(&frame[stride - width..], false),
            ])?;
        }
    }
    Ok(())
}

pub(super) fn decode(path: &Path, rate: Option<u32>) -> Result<(TrackWriter, Format)> {
    let _com = Apartment::new()?;
    unsafe {
        let _mf = MediaFoundation::start()?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None).context(
            "Не удалось открыть аудиофайл. Формат не поддерживается или файл повреждён.",
        )?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader
            .SetStreamSelection(AUDIO, true)
            .context("В файле нет доступной аудиодорожки")?;
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        reader
            .SetCurrentMediaType(AUDIO, None, &pcm)
            .context("Windows не удалось декодировать аудиодорожку")?;
        let format = output_format(&reader)?;
        let target = rate.unwrap_or(format.rate);
        let mut writer = TrackWriter::new(format.rate, target, 32)?;
        loop {
            let mut sample = None;
            let mut flags = 0;
            reader
                .ReadSample(AUDIO, 0, None, Some(&mut flags), None, Some(&mut sample))
                .context("Не удалось прочитать аудиодорожку")?;
            ensure!(
                flags & MF_SOURCE_READERF_ERROR.0 as u32 == 0,
                "Ошибка декодирования аудио"
            );
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                ensure!(
                    output_format(&reader)? == format,
                    "Формат звука меняется внутри файла"
                );
            }
            if let Some(sample) = sample {
                append_sample(&sample, format, &mut writer)?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
        }
        Ok((
            writer,
            Format {
                rate: target,
                ..format
            },
        ))
    }
}
