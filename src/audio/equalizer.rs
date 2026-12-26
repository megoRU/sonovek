use super::Track;
use anyhow::{Result, ensure};
use std::{
    f64::consts::TAU,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Default)]
pub struct Equalizer {
    pub gains_db: [i8; 5],
}

impl Equalizer {
    pub const FREQUENCIES: [u32; 5] = [100, 300, 1000, 3000, 10000];
    pub const LIMIT_DB: i8 = 12;

    pub fn apply(
        self,
        track: Track,
        range: Range<usize>,
        rate: u32,
        cancel: &AtomicBool,
    ) -> Result<Track> {
        let filters: Vec<_> = Self::FREQUENCIES
            .into_iter()
            .zip(self.gains_db)
            .filter(|&(hz, db)| hz * 2 < rate && db != 0)
            .map(|(hz, db)| PeakFilter::new(hz, db, rate))
            .collect();
        if filters.is_empty() {
            return Ok(track);
        }
        track.process_selection(range, rate, |selection, writer| {
            let mut filters = filters.clone();
            for (at, dry) in selection.range.clone().zip(selection.frames()) {
                ensure!(!cancel.load(Ordering::Relaxed), "Обработка отменена");
                let mut wet = dry.map(f64::from);
                for filter in &mut filters {
                    filter.process(&mut wet);
                }
                let mix = f64::from(selection.blend(at));
                writer.push(std::array::from_fn(|ch| {
                    let input = f64::from(dry[ch]);
                    (input + mix * (wet[ch] - input)) as f32
                }))?;
            }
            Ok(())
        })
    }
}

#[derive(Clone)]
struct PeakFilter {
    b0: f64,
    b1: f64,
    b2: f64,
    a2: f64,
    state: [[f64; 2]; 2],
}

impl PeakFilter {
    fn new(hz: u32, db: i8, rate: u32) -> Self {
        // Peaking biquad with Q = 1. Its normalized a1 and b1 are equal.
        let angle = TAU * f64::from(hz) / f64::from(rate);
        let alpha = angle.sin() / 2.;
        let a = 10f64.powf(f64::from(db) / 40.);
        let a0 = 1. + alpha / a;
        Self {
            b0: (1. + alpha * a) / a0,
            b1: -2. * angle.cos() / a0,
            b2: (1. - alpha * a) / a0,
            a2: (1. - alpha / a) / a0,
            state: [[0.; 2]; 2],
        }
    }

    fn process(&mut self, frame: &mut [f64; 2]) {
        for (sample, state) in frame.iter_mut().zip(&mut self.state) {
            let input = *sample;
            *sample = self.b0 * input + state[0];
            state[0] = self.b1 * (input - *sample) + state[1];
            state[1] = self.b2 * input - self.a2 * *sample;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_band_changes_tone_by_requested_gain_across_a_cut() -> Result<()> {
        let rate = 48000;
        let tone = |i| (TAU * 1000. * i as f64 / f64::from(rate)).sin() as f32 * 0.1;
        let mut track = Track::new("tone".into(), (0..4800).map(|i| [tone(i), 0.]).collect())?;
        track.split(2400);
        for gain in [-12, 12] {
            let eq = Equalizer {
                gains_db: [0, 0, gain, 0, 0],
            };
            let wet = eq.apply(track.clone(), 480..4320, rate, &AtomicBool::new(false))?;
            let scale = 10f32.powf(f32::from(gain) / 20.);
            for i in 2000..2800 {
                let [left, right] = wet.clips[i / 2400].sample(i % 2400);
                assert!((left - tone(i) * scale).abs() < 1e-5);
                assert_eq!(right, 0.);
            }
            for i in [479, 480, 4319, 4320] {
                assert_eq!(wet.clips[i / 2400].sample(i % 2400), [tone(i), 0.]);
            }
        }
        Ok(())
    }
}
