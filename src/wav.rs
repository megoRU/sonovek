use crate::audio::{Format, Project, Track, TrackWriter, render_mix, resampled_len};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::NamedTempFile;

fn word(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}
fn dword(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

pub(crate) fn float_sample(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-32., 32.)
    } else {
        0.
    }
}

pub fn decode(bytes: &[u8], float: bool) -> f32 {
    match bytes {
        [a, b] => i16::from_le_bytes([*a, *b]) as f32 / 32768.,
        [a, b, c] => i32::from_le_bytes([0, *a, *b, *c]) as f32 / 2147483648.,
        [a, b, c, d] if float => float_sample(f32::from_le_bytes([*a, *b, *c, *d])),
        [a, b, c, d] => i32::from_le_bytes([*a, *b, *c, *d]) as f32 / 2147483648.,
        _ => unreachable!(),
    }
}

// On success the reader is positioned at the first audio frame.
fn read_header(r: &mut (impl Read + Seek), size: u64) -> Result<(Format, bool, u64)> {
    let mut header = [0; 12];
    r.read_exact(&mut header)?;
    let rf64 = &header[..4] == b"RF64";
    ensure!(
        (rf64 || &header[..4] == b"RIFF") && &header[8..] == b"WAVE",
        "Выберите файл WAV"
    );
    let (limit, data64) = if rf64 {
        // RF64 places ds64 immediately after WAVE. Skip any optional table.
        let mut ds = [0; 36];
        r.read_exact(&mut ds)?;
        let len = u64::from(dword(&ds[4..]));
        ensure!(&ds[..4] == b"ds64" && len >= 28, "Повреждён заголовок RF64");
        let riff = u64::from_le_bytes(ds[8..16].try_into().unwrap());
        let data = u64::from_le_bytes(ds[16..24].try_into().unwrap());
        let limit = riff.checked_add(8).context("Неверный размер RF64")?;
        let next = 20 + len + len % 2;
        ensure!(next <= limit, "Повреждён блок ds64");
        r.seek(SeekFrom::Start(next))?;
        (limit, Some(data))
    } else {
        (8 + u64::from(dword(&header[4..])), None)
    };
    ensure!(limit <= size, "Неполный WAV");
    let mut fmt = None;
    let mut data = None;
    while limit.saturating_sub(r.stream_position()?) >= 8 {
        let mut chunk = [0; 8];
        r.read_exact(&mut chunk)?;
        let len = dword(&chunk[4..]);
        let n = if &chunk[..4] == b"data" && len == u32::MAX {
            data64.context("Нет размера блока данных RF64")?
        } else {
            u64::from(len)
        };
        let start = r.stream_position()?;
        ensure!(n <= limit - start, "Повреждён блок WAV");
        match &chunk[..4] {
            b"fmt " => {
                ensure!(n >= 16, "Повреждён заголовок WAV");
                let mut b = [0; 40];
                r.read_exact(&mut b[..n.min(40) as usize])?;
                let mut tag = word(&b);
                if tag == 0xfffe {
                    ensure!(
                        n >= 40
                            && word(&b[16..]) >= 22
                            && b[26..] == [0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113],
                        "Неизвестный тип WAV"
                    );
                    tag = word(&b[24..]);
                }
                let format = Format {
                    channels: word(&b[2..]),
                    rate: dword(&b[4..]),
                    bits: word(&b[14..]),
                };
                ensure!(
                    matches!((tag, format.bits), (1, 16 | 24 | 32) | (3, 32)),
                    "Поддерживается WAV PCM 16/24/32 или float 32"
                );
                ensure!(
                    (1..=2).contains(&format.channels) && (8000..=192000).contains(&format.rate),
                    "Нужен моно или стерео WAV от 8 до 192 кГц"
                );
                ensure!(
                    word(&b[12..]) == format.channels * format.bits / 8,
                    "Неверная ширина кадра WAV"
                );
                fmt = Some((format, tag == 3));
            }
            b"data" => data = Some((start, n)),
            _ => {}
        }
        if fmt.is_some() && data.is_some() {
            break;
        }
        ensure!(n + n % 2 <= limit - start, "Неполный блок WAV");
        r.seek(SeekFrom::Start(start + n + n % 2))?;
    }
    let (format, float) = fmt.context("Нет формата WAV")?;
    let (start, n) = data.context("Нет аудиоданных WAV")?;
    let stride = u64::from(format.bits / 8 * format.channels);
    ensure!(n.is_multiple_of(stride), "Неполный кадр WAV");
    r.seek(SeekFrom::Start(start))?;
    Ok((format, float, n / stride))
}

pub fn read(path: &Path, rate: Option<u32>) -> Result<(Track, Format)> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut r = BufReader::with_capacity(128 * 1024, file);
    let (mut format, float, count) = read_header(&mut r, size)?;
    let width = format.bits as usize / 8;
    let stride = width * format.channels as usize;
    let target = rate.unwrap_or(format.rate);
    // Keep imported samples at float precision, even when resampling PCM.
    let mut writer = TrackWriter::new(format.rate, target, 32)?;
    let mut buf = [0; 8];
    for _ in 0..count {
        r.read_exact(&mut buf[..stride])?;
        writer.push([
            decode(&buf[..width], float),
            decode(&buf[stride - width..stride], float),
        ])?;
    }
    format.rate = target;
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok((writer.finish(name)?, format))
}

pub fn pcm(value: f32, bits: u16) -> i32 {
    let scale = 1 << (bits - 1);
    ((value * scale as f32).round() as i32).clamp(-scale, scale - 1)
}

fn write_header(w: &mut impl Write, format: Format, frames: u64) -> Result<bool> {
    let Format {
        rate,
        channels,
        bits,
    } = format;
    let stride = channels * bits / 8;
    let bytes = frames
        .checked_mul(u64::from(stride))
        .context("Переполнение размера WAV")?;
    let float = bits == 32;
    let pad = bytes % 2;
    let overhead = if float { 50 } else { 36 };
    let size = bytes
        .checked_add(overhead + pad)
        .context("Переполнение размера WAV")?;
    let rf64 = size > u64::from(u32::MAX);
    if rf64 {
        let size64 = size.checked_add(36).context("Переполнение размера RF64")?;
        w.write_all(b"RF64")?;
        w.write_all(&u32::MAX.to_le_bytes())?;
        w.write_all(b"WAVEds64")?;
        w.write_all(&28u32.to_le_bytes())?;
        w.write_all(&size64.to_le_bytes())?;
        w.write_all(&bytes.to_le_bytes())?;
        w.write_all(&frames.to_le_bytes())?;
        w.write_all(&0u32.to_le_bytes())?;
    } else {
        w.write_all(b"RIFF")?;
        w.write_all(&(size as u32).to_le_bytes())?;
        w.write_all(b"WAVE")?;
    }
    w.write_all(b"fmt ")?;
    w.write_all(&(if float { 18u32 } else { 16u32 }).to_le_bytes())?;
    w.write_all(&(if float { 3u16 } else { 1u16 }).to_le_bytes())?;
    w.write_all(&channels.to_le_bytes())?;
    w.write_all(&rate.to_le_bytes())?;
    w.write_all(&(rate * stride as u32).to_le_bytes())?;
    w.write_all(&stride.to_le_bytes())?;
    w.write_all(&bits.to_le_bytes())?;
    if float {
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(b"fact")?;
        w.write_all(&4u32.to_le_bytes())?;
        let count = if rf64 { u32::MAX } else { frames as u32 };
        w.write_all(&count.to_le_bytes())?;
    }
    w.write_all(b"data")?;
    let data_size = if rf64 { u32::MAX } else { bytes as u32 };
    w.write_all(&data_size.to_le_bytes())?;
    Ok(pad != 0)
}

pub fn write(path: &Path, project: &Project, format: Format) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav")),
        "Укажите расширение .wav"
    );
    let bits = format.bits;
    let frames = resampled_len(project.len(), project.format.rate, format.rate)?;
    let mut tmp = NamedTempFile::new_in(path.parent().context("Укажите папку")?)?;
    let mut w = BufWriter::with_capacity(128 * 1024, tmp.as_file_mut());
    let pad = write_header(&mut w, format, frames as u64)?;
    render_mix(project, format, |samples| {
        for &s in samples {
            match bits {
                16 | 24 => w.write_all(&pcm(s, bits).to_le_bytes()[..bits as usize / 8])?,
                32 => w.write_all(&s.to_le_bytes())?,
                _ => bail!("Неизвестная разрядность"),
            }
        }
        Ok(())
    })?;
    if pad {
        w.write_all(&[0])?;
    }
    w.flush()?;
    drop(w);
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn export_resamples_and_downmixes_without_modifying_project() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("mono.wav");
        let mut project = Project::default();
        let source = Format {
            channels: 2,
            ..Format::default()
        };
        project.add(
            Track::new("voice".into(), vec![[0.5, 0.]; 48001])?,
            source,
            None,
        );
        let target = Format {
            rate: 44100,
            channels: 1,
            bits: 16,
        };
        write(&path, &project, target)?;
        let (track, decoded) = read(&path, None)?;
        assert_eq!(decoded, target);
        assert_eq!(track.end(), 44101);
        let mix = Project {
            tracks: vec![track],
            format: decoded,
        }
        .mix();
        assert!((mix.frame(20000)[0] - 0.25).abs() < 0.001);
        assert_eq!(project.format, source);
        assert_eq!(project.mix().frame(20000), [0.5, 0.]);
        Ok(())
    }

    #[test]
    #[cfg_attr(
        debug_assertions,
        ignore = "uses about 660 MiB of temporary disk space"
    )]
    fn wav_round_trip_beyond_previous_track_limit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("long.wav");
        let format = Format {
            bits: 16,
            ..Format::default()
        };
        let last = 24 * 60 * format.rate as usize;
        // A single marker after 24 minutes also checks that silence is preserved.
        let mut marker = Track::new("marker".into(), vec![[0.5; 2]])?;
        marker.clips[0].start = last;
        let mut project = Project::default();
        project.add(marker, format, None);
        write(&path, &project, project.format)?;
        let (track, decoded) = read(&path, None)?;
        assert_eq!(decoded, format);
        assert_eq!(track.end(), last + 1);
        project.tracks[0] = track;
        let mix = project.mix();
        assert_eq!(mix.frame(last - 1), [0.; 2]);
        assert_eq!(mix.frame(last), [0.5; 2]);
        Ok(())
    }

    #[test]
    fn long_wav_headers_use_64_bit_sizes_only_when_needed() -> Result<()> {
        for bits in [16, 24, 32] {
            let format = Format {
                bits,
                ..Format::default()
            };
            let stride = u64::from(bits / 8);
            let overhead = if bits == 32 { 50 } else { 36 };
            let max_riff_frames = (u64::from(u32::MAX) - 1 - overhead) / stride;
            for frames in [
                67_108_865,
                max_riff_frames,
                max_riff_frames + 1,
                (1 << 32) + 1,
            ] {
                let mut header = Vec::new();
                let pad = write_header(&mut header, format, frames)?;
                let bytes = frames * stride;
                let size = header.len() as u64 + bytes + u64::from(pad);
                assert_eq!(pad, bytes % 2 == 1);
                if frames > max_riff_frames {
                    assert_eq!(&header[..4], b"RF64");
                    assert_eq!(dword(&header[4..]), u32::MAX);
                    assert_eq!(&header[12..16], b"ds64");
                    assert_eq!(&header[20..28], &(size - 8).to_le_bytes());
                    assert_eq!(&header[28..36], &bytes.to_le_bytes());
                    assert_eq!(&header[36..44], &frames.to_le_bytes());
                    assert_eq!(dword(&header[header.len() - 4..]), u32::MAX);
                } else {
                    assert_eq!(&header[..4], b"RIFF");
                }
                let mut reader = Cursor::new(&header);
                assert_eq!(
                    read_header(&mut reader, size)?,
                    (format, bits == 32, frames)
                );
                assert_eq!(reader.position(), header.len() as u64);
                assert!(read_header(&mut Cursor::new(&header), size - 1).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn invalid_rf64_sizes_are_rejected_before_decoding() -> Result<()> {
        let mut header = Vec::new();
        write_header(&mut header, Format::default(), 1 << 32)?;
        for start in [20, 28] {
            let mut bad = header.clone();
            bad[start..start + 8].copy_from_slice(&u64::MAX.to_le_bytes());
            assert!(read_header(&mut Cursor::new(bad), u64::MAX).is_err());
        }
        assert!(write_header(&mut Vec::new(), Format::default(), u64::MAX).is_err());
        Ok(())
    }

    #[test]
    fn wav_round_trip_including_odd_data_chunk() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("mix.wav");
        for bits in [16, 24, 32] {
            for channels in [1, 2] {
                let f = Format {
                    rate: 44100,
                    bits,
                    channels,
                };
                let mut project = Project::default();
                project.add(Track::new("test".into(), vec![[-0.5, 0.25]; 3])?, f, None);
                write(&path, &project, project.format)?;
                let (t, format) = read(&path, None)?;
                assert_eq!(format, f);
                assert_eq!(t.end(), 3);
                let mut p = Project::default();
                p.add(t, format, None);
                assert_eq!(
                    p.mix().frame(2),
                    if channels == 1 {
                        [-0.125; 2]
                    } else {
                        [-0.5, 0.25]
                    }
                );
            }
        }
        Ok(())
    }
    #[test]
    fn bitrate_and_limits() {
        assert_eq!(Format::default().bitrate(), 1152.);
        assert_eq!(pcm(1., 16), 32767);
        assert_eq!(pcm(-2., 24), -8388608);
    }
}
