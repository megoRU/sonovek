use super::{Input, Sink};
use crate::wav;
use anyhow::{Context, Result, ensure};
use std::{ptr, slice, thread, time::Duration};
use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Media::{
            Audio::*, KernelStreaming::KSDATAFORMAT_SUBTYPE_PCM,
            Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        },
        Storage::EnhancedStorage::PKEY_Devices_AudioDevice_RawProcessingSupported,
        System::Com::{
            StructuredStorage::{PropVariantClear, PropVariantToBoolean},
            *,
        },
    },
    core::HSTRING,
};

struct Apartment(bool);
impl Apartment {
    fn new() -> Result<Self> {
        // CPAL or GPUI may have already initialized this worker's apartment.
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result == RPC_E_CHANGED_MODE {
            return Ok(Self(false));
        }
        result.ok()?;
        Ok(Self(true))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}

fn endpoint(id: &str) -> Result<IMMDevice> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        Ok(enumerator.GetDevice(&HSTRING::from(id))?)
    }
}
fn supports_raw(device: &IMMDevice) -> Result<bool> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        let mut value = store.GetValue(&PKEY_Devices_AudioDevice_RawProcessingSupported)?;
        let supported = PropVariantToBoolean(&value);
        PropVariantClear(&mut value)?;
        Ok(supported?.as_bool())
    }
}
pub(super) fn has_raw(id: &str) -> Result<bool> {
    let _com = Apartment::new()?;
    let device = endpoint(id)?;
    supports_raw(&device)
}

struct MixFormat(*mut WAVEFORMATEX);
impl Drop for MixFormat {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())) }
    }
}

pub(super) fn capture(input: &Input, raw: bool, sink: &mut Sink) -> Result<()> {
    let _com = Apartment::new()?;
    let device = endpoint(input.id.id()).context("Микрофон отключён")?;
    // The device, client and all buffers stay on the same COM thread.
    unsafe {
        let client: IAudioClient2 = device.Activate(CLSCTX_ALL, None)?;
        if raw {
            ensure!(
                supports_raw(&device).unwrap_or(false),
                "Этот микрофон не поддерживает WASAPI RAW"
            );
            client
                .SetClientProperties(&AudioClientProperties {
                    cbSize: size_of::<AudioClientProperties>() as u32,
                    eCategory: AudioCategory_Other,
                    Options: AUDCLNT_STREAMOPTIONS_RAW,
                    ..Default::default()
                })
                .context("Не удалось включить WASAPI RAW")?;
        }
        let mix = MixFormat(client.GetMixFormat()?);
        ensure!(!mix.0.is_null(), "Нет формата микрофона");
        let f = *mix.0;
        let tag = match f.wFormatTag {
            0xfffe if f.cbSize >= 22 => {
                let sub = (*mix.0.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat;
                if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    3
                } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
                    1
                } else {
                    0
                }
            }
            t => t,
        };
        let width = f.wBitsPerSample as usize / 8;
        let stride = f.nBlockAlign as usize;
        let channels = f.nChannels as usize;
        ensure!(
            matches!((tag, f.wBitsPerSample), (1, 16 | 24 | 32) | (3, 32))
                && channels > 0
                && stride == channels * width
                && (8000..=384000).contains(&{ f.nSamplesPerSec }),
            "Формат микрофона не поддерживается"
        );
        ensure!(
            sink.format.channels as usize <= channels,
            "Доступен только моно-вход"
        );
        sink.rate = f.nSamplesPerSec;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, mix.0, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        while sink.active() {
            if capture.GetNextPacketSize()? == 0 {
                thread::sleep(Duration::from_millis(3));
                continue;
            }
            let mut data = ptr::null_mut();
            let (mut frames, mut flags) = (0, 0);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0
                && !sink.frames.is_empty()
            {
                sink.warning = Some("Windows сообщила о пропуске аудиоданных".into());
            }
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                for _ in 0..frames {
                    sink.push([0.; 2]);
                }
            } else {
                // WASAPI guarantees frames * nBlockAlign bytes until ReleaseBuffer.
                for s in slice::from_raw_parts(data, frames as usize * stride).chunks_exact(stride)
                {
                    let l = wav::decode(&s[..width], tag == 3);
                    let r = if channels == 1 {
                        l
                    } else {
                        wav::decode(&s[width..2 * width], tag == 3)
                    };
                    sink.push([l, r]);
                }
            }
            capture.ReleaseBuffer(frames)?;
        }
        client.Stop()?;
    }
    Ok(())
}
