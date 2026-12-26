use super::{Frame, Track};
use anyhow::{Result, ensure};
use std::{
    collections::VecDeque,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

fn peak([left, right]: Frame) -> f64 {
    f64::from(left.abs().max(right.abs()))
}

fn linear(db: f64) -> f64 {
    10f64.powf(db / 20.)
}

fn coefficient(rate: u32, ms: i32) -> f64 {
    1. - (-1000. / (f64::from(rate) * f64::from(ms))).exp()
}

#[derive(Clone, Copy)]
pub struct Compressor {
    pub threshold_db: i32,
    pub ratio: f32,
    pub attack_ms: i32,
    pub release_ms: i32,
    pub makeup_db: i32,
}

impl Default for Compressor {
    fn default() -> Self {
        Self {
            threshold_db: -18,
            ratio: 3.,
            attack_ms: 10,
            release_ms: 100,
            makeup_db: 0,
        }
    }
}

impl Compressor {
    pub fn apply(
        self,
        track: Track,
        range: Range<usize>,
        rate: u32,
        cancel: &AtomicBool,
    ) -> Result<Track> {
        let attack = coefficient(rate, self.attack_ms);
        let release = coefficient(rate, self.release_ms);
        let slope = 1. - f64::from(self.ratio).recip();
        // A 6 dB soft knee joins the uncompressed and compressed curves.
        let threshold = f64::from(self.threshold_db);
        let knee_start = linear(threshold - 3.);
        track.process_selection(range, rate, |selection, writer| {
            let mut reduction = 0.;
            for (at, frame) in selection.range.clone().zip(selection.frames()) {
                ensure!(!cancel.load(Ordering::Relaxed), "Обработка отменена");
                let level = peak(frame);
                let target = if level <= knee_start {
                    0.
                } else {
                    let over = 20. * level.log10() - threshold;
                    if over < 3. {
                        slope * (over + 3.).powi(2) / 12.
                    } else {
                        slope * over
                    }
                };
                let speed = if target > reduction { attack } else { release };
                reduction += speed * (target - reduction);
                let wet = linear(f64::from(self.makeup_db) - reduction);
                let gain = 1. + f64::from(selection.blend(at)) * (wet - 1.);
                writer.push(frame.map(|sample| (f64::from(sample) * gain) as f32))?;
            }
            Ok(())
        })
    }
}

#[derive(Clone, Copy)]
pub struct Limiter {
    pub input_db: i32,
    pub ceiling_db: f32,
    pub lookahead_ms: i32,
    pub release_ms: i32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self {
            input_db: 0,
            ceiling_db: -1.,
            lookahead_ms: 5,
            release_ms: 50,
        }
    }
}

impl Limiter {
    pub fn apply(
        self,
        track: Track,
        range: Range<usize>,
        rate: u32,
        cancel: &AtomicBool,
    ) -> Result<Track> {
        let input = linear(f64::from(self.input_db));
        let ceiling = linear(f64::from(self.ceiling_db));
        let release = coefficient(rate, self.release_ms);
        let delay = (rate as usize * self.lookahead_ms as usize).div_ceil(1000);
        track.process_selection(range, rate, |selection, writer| {
            let mut peaks = VecDeque::<(usize, f64)>::new();
            let mut pending = VecDeque::with_capacity(delay + 1);
            let mut gain = input;
            let mut sum = 0.;
            let padding = std::iter::repeat_n([0.; 2], delay);
            for (i, frame) in selection.frames().chain(padding).enumerate() {
                ensure!(!cancel.load(Ordering::Relaxed), "Обработка отменена");
                // Keep the loudest stereo peak in the last delay + 1 frames
                // at the front. Each peak enters and leaves the queue once.
                let level = peak(frame);
                if peaks.front().is_some_and(|&(at, _)| i - at > delay) {
                    peaks.pop_front();
                }
                while peaks.back().is_some_and(|&(_, value)| value <= level) {
                    peaks.pop_back();
                }
                peaks.push_back((i, level));
                let target = input.min(ceiling / peaks[0].1.max(f64::MIN_POSITIVE));
                gain = target.min(gain + release * (target - gain));
                pending.push_back((frame, gain));
                sum += gain;
                if i < delay {
                    continue;
                }

                // All gains in this average account for the delayed sample.
                // This gives a gradual attack without shifting the audio.
                let wet = sum / pending.len() as f64;
                let (dry, first_gain) = pending.pop_front().unwrap();
                sum -= first_gain;
                let at = selection.range.start + (i - delay);
                let blended = 1. + f64::from(selection.blend(at)) * (wet - 1.);
                // The ceiling also applies in the crossfade at a selection edge.
                let applied = blended.min(ceiling / peak(dry).max(f64::MIN_POSITIVE));
                writer.push(dry.map(|sample| (f64::from(sample) * applied) as f32))?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressor_links_channels_and_recovers_after_a_loud_section() -> Result<()> {
        let quiet = [0.02, -0.01];
        let mut frames = vec![quiet; 60000];
        frames[1000..11000].fill([0.25, -1.]);
        let mut source = Track::new("source".into(), frames)?;
        source.split(10000);
        let result = Compressor::default().apply(
            source.clone(),
            0..60000,
            48000,
            &AtomicBool::new(false),
        )?;
        assert_eq!(result.clips[0].sample(999), quiet);
        assert!(result.clips[0].sample(1000)[1] < -0.9);
        // 18 dB above threshold at 3:1 gives 12 dB of attenuation.
        let [left, right] = result.clips[1].sample(0);
        assert!((right + linear(-12.) as f32).abs() < 1e-5);
        assert_eq!(left, -right / 4.);
        assert!(result.clips[1].sample(1000)[0] < 0.01);
        assert!((result.clips[1].sample(49999)[0] - quiet[0]).abs() < 1e-5);
        assert_eq!(source.clips[1].sample(0), [0.25, -1.]);
        Ok(())
    }

    #[test]
    fn limiter_anticipates_peaks_across_cuts_and_preserves_alignment() -> Result<()> {
        let mut frames = vec![[0.1, -0.05]; 1024];
        frames[512] = [-1., 0.5];
        frames[1023] = [0.5, 1.];
        let mut source = Track::new("source".into(), frames)?;
        source.split(512);
        let limiter = Limiter {
            ceiling_db: -6.,
            ..Limiter::default()
        };
        let result = limiter.apply(source, 0..1024, 48000, &AtomicBool::new(false))?;
        let ceiling = linear(-6.) as f32;
        assert_eq!(result.end(), 1024);
        let first = &result.clips[0];
        assert_eq!(first.sample(270), [0.1, -0.05]);
        assert!(first.sample(400)[0] < 0.1);
        assert!(first.sample(511)[0] < first.sample(400)[0]);
        assert_eq!(result.clips[1].sample(0), [-ceiling, ceiling / 2.]);
        assert_eq!(result.clips[1].sample(511), [ceiling / 2., ceiling]);
        Ok(())
    }

    #[test]
    fn limiter_bounds_short_selections_and_resets_at_gaps() -> Result<()> {
        let mut source = Track::new("source".into(), vec![[1., -0.25], [1., -0.25], [0.1; 2]])?;
        source.split(2);
        source.move_clip(1, 5);
        let cancel = AtomicBool::new(false);
        let limiter = Limiter {
            input_db: 6,
            ..Limiter::default()
        };
        let result = limiter.apply(source.clone(), 1..6, 44100, &cancel)?;
        assert_eq!(result.clips[0].sample(0), [1., -0.25]);
        assert_eq!(result.clips[0].sample(1)[0], linear(-1.) as f32);
        assert!(result.clip_at(3).is_none());
        assert!((result.clips[1].sample(0)[0] - 0.1 * linear(6.) as f32).abs() < 1e-6);
        cancel.store(true, Ordering::Relaxed);
        assert!(limiter.apply(source.clone(), 0..6, 44100, &cancel).is_err());
        assert!(
            Compressor::default()
                .apply(source, 0..6, 44100, &cancel)
                .is_err()
        );
        Ok(())
    }
}
