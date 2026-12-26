use crate::audio::{Format, Frame, MAX_FRAMES, Project, Track, resample};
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

pub fn decode(bytes: &[u8], float: bool) -> f32 {
    match bytes {
        [a, b] => i16::from_le_bytes([*a, *b]) as f32 / 32768.,
        [a, b, c] => i32::from_le_bytes([0, *a, *b, *c]) as f32 / 2147483648.,
        [a, b, c, d] if float => {
            let f = f32::from_le_bytes([*a, *b, *c, *d]);
            if f.is_finite() {
                f.clamp(-32., 32.)
            } else {
                0.
            }
        }
        [a, b, c, d] => i32::from_le_bytes([*a, *b, *c, *d]) as f32 / 2147483648.,
        _ => unreachable!(),
    }
}

pub fn read(path: &Path, rate: Option<u32>) -> Result<(Track, Format)> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut r = BufReader::new(file);
    let mut header = [0; 12];
    r.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"RIFF" && &header[8..] == b"WAVE",
        "Выберите файл WAV"
    );
    let limit = 8 + u64::from(dword(&header[4..]));
    ensure!(limit <= size, "Неполный WAV");
    let mut fmt = None;
    let mut data = None;
    while r.stream_position()? + 8 <= limit {
        let mut chunk = [0; 8];
        r.read_exact(&mut chunk)?;
        let n = u64::from(dword(&chunk[4..]));
        let start = r.stream_position()?;
        ensure!(start + n <= limit, "Повреждён блок WAV");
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
        r.seek(SeekFrom::Start(start + n + n % 2))?;
    }
    let (mut format, float) = fmt.context("Нет формата WAV")?;
    let (start, n) = data.context("Нет аудиоданных WAV")?;
    let width = format.bits as usize / 8;
    let stride = width * format.channels as usize;
    let count = n as usize / stride;
    ensure!(
        count <= MAX_FRAMES && count * stride == n as usize,
        "Слишком длинная или повреждённая дорожка"
    );
    let mut samples = Vec::with_capacity(count);
    let mut buf = [0; 8];
    r.seek(SeekFrom::Start(start))?;
    for _ in 0..count {
        r.read_exact(&mut buf[..stride])?;
        samples.push([
            decode(&buf[..width], float),
            decode(&buf[stride - width..stride], float),
        ]);
    }
    let target = rate.unwrap_or(format.rate);
    let samples = resample(samples, format.rate, target)?;
    format.rate = target;
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok((Track::new(name, samples)?, format))
}

pub fn pcm(value: f32, bits: u16) -> i32 {
    let scale = 1 << (bits - 1);
    ((value * scale as f32).round() as i32).clamp(-scale, scale - 1)
}

pub fn write(path: &Path, project: &Project) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav")),
        "Укажите расширение .wav"
    );
    let Format {
        rate,
        channels,
        bits,
    } = project.format;
    let stride = channels * bits / 8;
    let frames = project.len();
    let bytes = u32::try_from(frames as u64 * stride as u64).context("Файл превышает 4 ГБ")?;
    let float = bits == 32;
    let pad = bytes % 2;
    let overhead = if float { 50 } else { 36 };
    let size = bytes
        .checked_add(overhead + pad)
        .context("Файл превышает 4 ГБ")?;
    let mut tmp = NamedTempFile::new_in(path.parent().context("Укажите папку")?)?;
    let mut w = BufWriter::new(tmp.as_file_mut());
    w.write_all(b"RIFF")?;
    w.write_all(&size.to_le_bytes())?;
    w.write_all(b"WAVEfmt ")?;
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
        w.write_all(&(frames as u32).to_le_bytes())?;
    }
    w.write_all(b"data")?;
    w.write_all(&bytes.to_le_bytes())?;
    let mix = project.mix();
    for at in 0..frames {
        let [l, r]: Frame = mix.frame(at);
        let samples = if channels == 1 {
            [(l + r) * 0.5, 0.]
        } else {
            [l, r]
        };
        for &s in &samples[..channels as usize] {
            match bits {
                16 | 24 => w.write_all(&pcm(s, bits).to_le_bytes()[..bits as usize / 8])?,
                32 => w.write_all(&s.to_le_bytes())?,
                _ => bail!("Неизвестная разрядность"),
            }
        }
    }
    if pad != 0 {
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
                write(&path, &project)?;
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
