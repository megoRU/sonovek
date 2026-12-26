use crate::{
    audio::{Format, Project, render_mix},
    com::{Apartment, MediaFoundation},
    wav::pcm,
};
use anyhow::{Context, Result, bail};
use std::{path::Path, ptr};
use windows::{
    Win32::Media::MediaFoundation::*,
    core::{HSTRING, Interface},
};

fn output_type(format: Format, kbps: u32) -> Result<IMFMediaType> {
    unsafe {
        let types = MFTranscodeGetAudioOutputAvailableTypes(
            &MFAudioFormat_MP3,
            MFT_ENUM_FLAG_ALL.0 as u32,
            None,
        )?;
        for i in 0..types.GetElementCount()? {
            let ty: IMFMediaType = types.GetElement(i)?.cast()?;
            if ty.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)? == format.rate
                && ty.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? == u32::from(format.channels)
                && ty.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND)? == kbps * 125
            {
                return Ok(ty);
            }
        }
    }
    bail!("Кодировщик MP3 не поддерживает выбранное сочетание частоты, каналов и битрейта")
}

fn write_packet(
    writer: &IMFSinkWriter,
    stream: u32,
    format: Format,
    frame: u64,
    pcm: &[i16],
) -> Result<()> {
    let bytes = bytemuck::cast_slice::<i16, u8>(pcm);
    let timestamp = |at: u64| i64::try_from(u128::from(at) * 10_000_000 / u128::from(format.rate));
    let start = timestamp(frame)?;
    let end = timestamp(frame + pcm.len() as u64 / u64::from(format.channels))?;
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
        let mut dest = ptr::null_mut();
        buffer.Lock(&mut dest, None, None)?;
        // MF allocated and locked exactly this many writable bytes.
        ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(start)?;
        sample.SetSampleDuration(end - start)?;
        writer.WriteSample(stream, &sample)?;
    }
    Ok(())
}

pub fn write(path: &Path, project: &Project, format: Format, kbps: u32) -> Result<()> {
    let _com = Apartment::new()?;
    let _mf = MediaFoundation::start()?;
    let tmp = tempfile::Builder::new()
        .suffix(".mp3")
        .tempfile_in(path.parent().context("Укажите папку")?)?
        .into_temp_path();
    unsafe {
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(tmp.as_ref() as &Path), None, None)?;
        let stream = writer.AddStream(&output_type(format, kbps)?)?;
        let input = MFCreateMediaType()?;
        let stride = u32::from(format.channels) * 2;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, format.rate)?;
        input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(format.channels))?;
        input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, stride)?;
        input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, format.rate * stride)?;
        writer.SetInputMediaType(stream, &input, None)?;
        writer.BeginWriting()?;
        const FRAMES: usize = 4096;
        let mut packet = Vec::with_capacity(FRAMES * usize::from(format.channels));
        let mut frame = 0;
        render_mix(project, format, |samples| {
            for &sample in samples {
                packet.push(pcm(sample, 16) as i16);
            }
            if packet.len() == FRAMES * usize::from(format.channels) {
                write_packet(&writer, stream, format, frame, &packet)?;
                frame += FRAMES as u64;
                packet.clear();
            }
            Ok(())
        })?;
        if !packet.is_empty() {
            write_packet(&writer, stream, format, frame, &packet)?;
        }
        writer.Finalize()?;
    }
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Track;

    #[test]
    fn mp3_bitrate_changes_size_and_output_is_decodable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("mix.mp3");
        let format = Format {
            channels: 2,
            ..Format::default()
        };
        let frames = (0..48000)
            .map(|i| [(i as f32 * 0.1).sin() * 0.5, 0.])
            .collect();
        let project = Project {
            tracks: vec![Track::new("tone".into(), frames)?],
            format,
        };
        for kbps in [96, 320] {
            write(&path, &project, format, kbps)?;
            let size = path.metadata()?.len();
            let expected = u64::from(kbps) * 125;
            assert!(size.abs_diff(expected) < expected / 5);
            let (track, decoded) = crate::import::read(&path, None)?;
            assert_eq!(decoded.channels, format.channels);
            assert_eq!(decoded.rate, format.rate);
            assert!(track.end().abs_diff(48000) < 4800);
        }
        Ok(())
    }
}
