use super::{Clip, Format, Piece, Project, Track, TrackWriter};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
    sync::Arc,
};

// Version 2 adds a fade-in range after each fade-out range.
// Keep writing version 1 for projects without fade-ins.
const MAGIC: &[u8; 8] = b"SONOVEK\0";

pub fn save(path: &Path, project: &Project) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("Укажите папку")?)?;
    let mut w = BufWriter::with_capacity(128 * 1024, tmp.as_file_mut());
    w.write_all(MAGIC)?;
    let version = if project
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .any(|c| c.fade_in_len() > 0)
    {
        2u32
    } else {
        1
    };
    w.write_all(&version.to_le_bytes())?;
    w.write_all(&project.format.rate.to_le_bytes())?;
    w.write_all(&project.format.channels.to_le_bytes())?;
    w.write_all(&project.format.bits.to_le_bytes())?;
    w.write_all(&u32::try_from(project.tracks.len())?.to_le_bytes())?;
    for track in &project.tracks {
        w.write_all(&u32::try_from(track.name.len())?.to_le_bytes())?;
        w.write_all(track.name.as_bytes())?;
        w.write_all(&track.gain_db.to_le_bytes())?;
        w.write_all(&[track.muted as u8, track.solo as u8])?;
        w.write_all(&u32::try_from(track.clips.len())?.to_le_bytes())?;
        for clip in &track.clips {
            let fade = clip.fade.clone().unwrap_or(0..0);
            for n in [clip.start, clip.offset, clip.len, fade.start, fade.end] {
                w.write_all(&(n as u64).to_le_bytes())?;
            }
            if version == 2 {
                let fade_in = clip.fade_in.clone().unwrap_or(0..0);
                for n in [fade_in.start, fade_in.end] {
                    w.write_all(&(n as u64).to_le_bytes())?;
                }
            }
            for i in 0..clip.len {
                for sample in clip.sample(i) {
                    w.write_all(&sample.to_le_bytes())?;
                }
            }
        }
    }
    w.flush()?;
    drop(w);
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn bytes<const N: usize>(r: &mut impl Read) -> Result<[u8; N]> {
    let mut b = [0; N];
    r.read_exact(&mut b)?;
    Ok(b)
}

fn position(r: &mut impl Read) -> Result<usize> {
    Ok(usize::try_from(u64::from_le_bytes(bytes(r)?))?)
}

pub fn open(path: &Path) -> Result<Project> {
    let mut r = BufReader::with_capacity(128 * 1024, File::open(path)?);
    ensure!(&bytes(&mut r)? == MAGIC, "Выберите файл проекта Sonovek");
    let version = u32::from_le_bytes(bytes(&mut r)?);
    ensure!(
        matches!(version, 1 | 2),
        "Неизвестная версия проекта Sonovek"
    );
    let format = Format {
        rate: u32::from_le_bytes(bytes(&mut r)?),
        channels: u16::from_le_bytes(bytes(&mut r)?),
        bits: u16::from_le_bytes(bytes(&mut r)?),
    };
    ensure!(
        (8000..=192000).contains(&format.rate)
            && matches!(format.channels, 1 | 2)
            && matches!(format.bits, 16 | 24 | 32),
        "Некорректный формат звука в проекте"
    );
    let mut project = Project {
        format,
        tracks: Vec::new(),
    };
    let tracks = u32::from_le_bytes(bytes(&mut r)?);
    for _ in 0..tracks {
        let name_len = u32::from_le_bytes(bytes(&mut r)?) as usize;
        ensure!(name_len <= 1024 * 1024, "Слишком длинное название дорожки");
        let mut name = vec![0; name_len];
        r.read_exact(&mut name)?;
        let gain_db = i32::from_le_bytes(bytes(&mut r)?);
        let [mute, solo] = bytes(&mut r)?;
        ensure!(
            (-60..=12).contains(&gain_db) && mute <= 1 && solo <= 1,
            "Повреждены настройки дорожки"
        );
        let mut track = Track {
            name: String::from_utf8(name).context("Повреждено название дорожки")?,
            gain_db,
            muted: mute == 1,
            solo: solo == 1,
            clips: Vec::new(),
        };
        let clips = u32::from_le_bytes(bytes(&mut r)?);
        for _ in 0..clips {
            let start = position(&mut r)?;
            let offset = position(&mut r)?;
            let len = position(&mut r)?;
            let fade = position(&mut r)?..position(&mut r)?;
            let fade_in = if version == 2 {
                position(&mut r)?..position(&mut r)?
            } else {
                0..0
            };
            ensure!(
                len > 0
                    && start >= track.end()
                    && start
                        .checked_add(len)
                        .is_some_and(|end| end <= usize::MAX / 16)
                    && offset.checked_add(len).is_some(),
                "Повреждены границы клипа"
            );
            ensure!(
                fade == (0..0) || fade.start < fade.end,
                "Повреждено затухание"
            );
            ensure!(
                fade_in == (0..0)
                    || (fade_in.start <= offset
                        && fade_in.start < fade_in.end
                        && (fade.end == 0 || fade_in.end <= fade.start.max(offset))),
                "Повреждено нарастание громкости"
            );
            let mut writer = TrackWriter::new(format.rate, format.rate, 32)?;
            for _ in 0..len {
                let frame = [
                    f32::from_le_bytes(bytes(&mut r)?),
                    f32::from_le_bytes(bytes(&mut r)?),
                ];
                ensure!(
                    frame.iter().all(|s| s.is_finite()),
                    "Повреждены аудиоданные проекта"
                );
                writer.push(frame)?;
            }
            track.clips.push(Clip {
                pieces: Arc::new(vec![Piece {
                    start: offset,
                    offset: 0,
                    data: Arc::new(writer.finish_audio()?),
                }]),
                start,
                offset,
                len,
                fade_in: (fade_in.end != 0).then_some(fade_in),
                fade: (fade.end != 0).then_some(fade),
            });
        }
        project.tracks.push(track);
    }
    ensure!(r.read(&mut [0])? == 0, "Лишние данные в конце проекта");
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopen_keeps_editable_clips_partial_fades_and_mixer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Монтаж.sonovek");
        let format = Format {
            rate: 44100,
            channels: 2,
            bits: 24,
        };
        let mut track = Track::new("Голос".into(), vec![[0.25, -0.5]; 20])?;
        track.clips[0].set_fade_len(16);
        track.clips[0].set_fade_in_len(4);
        track.split(10);
        track.clips[1].trim_start(12);
        track.move_clip(1, 23);
        track.gain_db = -4;
        track.solo = true;
        let mut muted = Track::new("Фон".into(), vec![[0.125; 2]; 5])?;
        muted.muted = true;
        let project = Project {
            format,
            tracks: vec![track, muted, Track::default()],
        };
        save(&path, &project)?;
        let mut restored = open(&path)?;
        assert_eq!(restored.format, format);
        assert_eq!(restored.tracks.len(), 3);
        assert_eq!(restored.tracks[0].name, "Голос");
        assert_eq!(restored.tracks[0].clips[0].fade_in_len(), 4);
        assert_eq!(restored.tracks[0].gain_db, -4);
        assert!(restored.tracks[0].solo && restored.tracks[1].muted);
        assert!(restored.tracks[2].clips.is_empty());
        assert_eq!(restored.tracks[1].clips[0].sample(2), [0.125; 2]);
        let before = project.mix();
        let after = restored.mix();
        assert_eq!(restored.len(), project.len());
        for at in 0..project.len() {
            assert_eq!(before.frame(at), after.frame(at));
        }
        assert_eq!(restored.tracks[0].split(25), Some(2));
        restored.tracks[0].clips[2].set_fade_len(2);
        save(&path, &restored)?;
        assert_eq!(open(&path)?.tracks[0].clips[2].fade_len(), 2);
        Ok(())
    }

    #[test]
    fn truncated_audio_is_rejected() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("partial.sonovek");
        let mut project = Project::default();
        project.add(
            Track::new("voice".into(), vec![[0.; 2]])?,
            Format::default(),
            None,
        );
        save(&path, &project)?;
        let file = File::options().write(true).open(&path)?;
        file.set_len(file.metadata()?.len() - 1)?;
        assert!(open(&path).is_err());
        Ok(())
    }
}
