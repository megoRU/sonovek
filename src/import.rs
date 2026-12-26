use crate::audio::{Format, Track};
use anyhow::Result;
use std::path::Path;

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(windows, path = "import/media_foundation.rs")]
#[cfg_attr(target_os = "macos", path = "import/audio_toolbox.rs")]
mod platform;

pub fn read(path: &Path, rate: Option<u32>) -> Result<(Track, Format)> {
    #[cfg(any(windows, target_os = "macos"))]
    if !path.extension().is_some_and(|ext| {
        ["wav", "wave", "rf64", "bwf"]
            .iter()
            .any(|suffix| ext.eq_ignore_ascii_case(suffix))
    }) {
        let (writer, format) = platform::decode(path, rate)?;
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        return Ok((writer.finish(name)?, format));
    }
    crate::wav::read(path, rate)
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::*;
    use crate::audio::Project;

    #[test]
    fn mp3_and_m4a_import_as_stereo_tracks() -> Result<()> {
        // Both files contain the same 250 ms, 44.1 kHz tone in the left channel.
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for file in ["left-tone.mp3", "left-tone.m4a"] {
            let path = fixtures.join(file);
            let (track, format) = read(&path, None)?;
            assert_eq!(track.name, "left-tone");
            assert_eq!(format.channels, 2);
            assert_eq!(format.rate, 44100);
            let seconds = track.end() as f64 / f64::from(format.rate);
            if cfg!(target_os = "macos") && file.ends_with(".m4a") {
                // This fixture has 11 AAC packets of 1024 frames and no edit list.
                // Core Audio can discard the default 2112 priming frames.
                assert!((9152..=11264).contains(&track.end()), "{file}: {seconds} s");
            } else {
                assert!((0.23..0.36).contains(&seconds), "{file}: {seconds} s");
            }
            let (resampled, converted) = read(&path, Some(48000))?;
            assert_eq!(converted.rate, 48000);
            assert_eq!(resampled.end(), (track.end() * 48000 + 22050) / 44100);
            let mut project = Project::default();
            project.add(track, format, None);
            let mix = project.mix();
            let mut peak = [0.0_f32; 2];
            for i in 0..project.len() {
                let [left, right] = mix.frame(i);
                peak = [peak[0].max(left.abs()), peak[1].max(right.abs())];
            }
            assert!(peak[0] > 0.1 && peak[1] < 0.03, "{file}: {peak:?}");
        }
        Ok(())
    }
}
