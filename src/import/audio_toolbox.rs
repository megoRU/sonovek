use crate::audio::{Format, TrackWriter};
use crate::wav::float_sample;
use anyhow::{Context, Result, ensure};
use objc2_audio_toolbox::{
    ExtAudioFileDispose, ExtAudioFileGetProperty, ExtAudioFileOpenURL, ExtAudioFileRead,
    ExtAudioFileRef, ExtAudioFileSetProperty, kExtAudioFileProperty_ClientDataFormat,
    kExtAudioFileProperty_FileDataFormat,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, kAudioFormatFlagsNativeFloatPacked,
    kAudioFormatLinearPCM,
};
use objc2_core_foundation::CFURL;
use std::{
    path::Path,
    ptr::{self, NonNull},
};

struct AudioFile(ExtAudioFileRef);

impl Drop for AudioFile {
    fn drop(&mut self) {
        unsafe {
            ExtAudioFileDispose(self.0);
        }
    }
}

impl AudioFile {
    fn open(path: &Path) -> Result<Self> {
        let url = CFURL::from_file_path(path).context("Недопустимый путь к аудиофайлу")?;
        let mut file = ptr::null_mut();
        let status = unsafe { ExtAudioFileOpenURL(&url, NonNull::from(&mut file)) };
        ensure!(
            status == 0 && !file.is_null(),
            "Не удалось открыть аудиофайл. Формат не поддерживается или файл повреждён."
        );
        Ok(Self(file))
    }

    fn configure(&self) -> Result<Format> {
        const SIZE: u32 = size_of::<AudioStreamBasicDescription>() as u32;
        // The description contains only numeric fields. Core Audio fills it on success.
        let mut source: AudioStreamBasicDescription = unsafe { std::mem::zeroed() };
        let mut size = SIZE;
        let status = unsafe {
            ExtAudioFileGetProperty(
                self.0,
                kExtAudioFileProperty_FileDataFormat,
                NonNull::from(&mut size),
                NonNull::from(&mut source).cast(),
            )
        };
        ensure!(
            status == 0 && size == SIZE,
            "Не удалось определить формат аудио"
        );
        let channels = source.mChannelsPerFrame;
        let rate = source.mSampleRate;
        ensure!(
            (1..=2).contains(&channels)
                && (8000.0..=192000.0).contains(&rate)
                && rate.fract() == 0.0,
            "Нужен моно- или стереофайл от 8 до 192 кГц"
        );

        // Request interleaved floats at the original rate. TrackWriter resamples once.
        let stride = channels * size_of::<f32>() as u32;
        let client = AudioStreamBasicDescription {
            mSampleRate: rate,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagsNativeFloatPacked,
            mBytesPerPacket: stride,
            mFramesPerPacket: 1,
            mBytesPerFrame: stride,
            mChannelsPerFrame: channels,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let status = unsafe {
            ExtAudioFileSetProperty(
                self.0,
                kExtAudioFileProperty_ClientDataFormat,
                SIZE,
                NonNull::from(&client).cast(),
            )
        };
        ensure!(status == 0, "macOS не удалось декодировать аудиодорожку");
        Ok(Format {
            rate: rate as u32,
            channels: channels as u16,
            bits: match source.mBitsPerChannel {
                16 | 24 => source.mBitsPerChannel as u16,
                _ => 32,
            },
        })
    }
}

pub(super) fn decode(path: &Path, rate: Option<u32>) -> Result<(TrackWriter, Format)> {
    let file = AudioFile::open(path)?;
    let mut format = file.configure()?;
    let target = rate.unwrap_or(format.rate);
    let mut writer = TrackWriter::new(format.rate, target, 32)?;
    let channels = usize::from(format.channels);
    const FRAMES: usize = 4096;
    let mut samples = vec![0.0_f32; FRAMES * channels];
    loop {
        let mut count = FRAMES as u32;
        let mut buffers = AudioBufferList {
            mNumberBuffers: 1,
            mBuffers: [AudioBuffer {
                mNumberChannels: u32::from(format.channels),
                mDataByteSize: size_of_val(samples.as_slice()) as u32,
                mData: samples.as_mut_ptr().cast(),
            }],
        };
        // The synchronous read borrows the entire buffer, including on short reads.
        let status = unsafe {
            ExtAudioFileRead(
                file.0,
                NonNull::from(&mut count),
                NonNull::from(&mut buffers),
            )
        };
        ensure!(
            status == 0 && count <= FRAMES as u32,
            "Не удалось прочитать аудиодорожку"
        );
        if count == 0 {
            break;
        }
        for frame in samples[..count as usize * channels].chunks_exact(channels) {
            writer.push([float_sample(frame[0]), float_sample(frame[channels - 1])])?;
        }
    }
    format.rate = target;
    Ok((writer, format))
}
