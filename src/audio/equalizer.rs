use super::Track;
use anyhow::{Result, ensure};
use std::{
    f64::consts::TAU,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, PartialEq)]
pub struct Band {
    pub hz: u16,
    pub db: i8,
    pub q10: u8,
    pub enabled: bool,
    pub steep: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Equalizer {
    pub bands: [Band; 9],
    pub master: i8,
}

impl Default for Equalizer {
    fn default() -> Self {
        Self {
            bands: [38, 60, 100, 300, 1000, 3000, 10000, 14000, 18000].map(|hz| Band {
                hz,
                db: 0,
                q10: 10,
                enabled: hz != 38 && hz != 18000,
                steep: true,
            }),
            master: 0,
        }
    }
}

impl Equalizer {
    pub fn max_hz(rate: u32) -> u16 {
        (rate.saturating_sub(1) / 2).clamp(20, 20000) as u16
    }

    fn filters(&self, rate: u32) -> Vec<Biquad> {
        let mut filters = Vec::with_capacity(11);
        for (i, b) in self.bands.iter().enumerate() {
            if !b.enabled || (!matches!(i, 0 | 8) && b.db == 0) {
                continue;
            }
            let hz = b.hz.min(Self::max_hz(rate));
            if u32::from(hz) * 2 >= rate {
                continue;
            }
            let (s, c) = (TAU * f64::from(hz) / f64::from(rate)).sin_cos();
            let a = 10f64.powf(f64::from(b.db) / 40.);
            // RBJ biquads, with Butterworth sections for the two cut filters.
            match i {
                0 | 8 => {
                    let sign = if i == 0 { -1. } else { 1. };
                    let k = (1. - sign * c) / 2.;
                    let order = if b.steep { 4 } else { 2 };
                    for j in 0..order / 2 {
                        let alpha =
                            s * (TAU * f64::from(2 * j + 1) / (4. * f64::from(order))).sin();
                        filters.push(Biquad::new(
                            [k, 2. * sign * k, k],
                            [1. + alpha, -2. * c, 1. - alpha],
                        ));
                    }
                }
                1 | 7 => {
                    let sign = if i == 1 { 1. } else { -1. };
                    let p = a + 1.;
                    let m = sign * (a - 1.);
                    let t = (2. * a).sqrt() * s;
                    filters.push(Biquad::new(
                        [
                            a * (p - m * c + t),
                            2. * a * (m - p * c),
                            a * (p - m * c - t),
                        ],
                        [p + m * c + t, -2. * (m + p * c), p + m * c - t],
                    ));
                }
                _ => {
                    let alpha = s * 5. / f64::from(b.q10);
                    filters.push(Biquad::new(
                        [1. + alpha * a, -2. * c, 1. - alpha * a],
                        [1. + alpha / a, -2. * c, 1. - alpha / a],
                    ));
                }
            }
        }
        filters
    }

    pub fn active(&self, rate: u32) -> bool {
        self.master != 0 || !self.filters(rate).is_empty()
    }

    pub fn response(&self, rate: u32) -> impl Fn(f32) -> f32 + use<> {
        let filters = self.filters(rate);
        let master = f64::from(self.master);
        move |hz| {
            let (s, c) = (TAU * f64::from(hz) / f64::from(rate)).sin_cos();
            // Evaluate each polynomial after rotating it by one sample.
            let power = |[x, y, z]: [f64; 3]| ((x + z) * c + y).powi(2) + ((x - z) * s).powi(2);
            filters.iter().fold(master, |db, f| {
                db + 10. * (power(f.b) / power(f.a)).max(1e-24).log10()
            }) as f32
        }
    }
    pub fn apply(
        self,
        track: Track,
        range: Range<usize>,
        rate: u32,
        cancel: &AtomicBool,
    ) -> Result<Track> {
        let filters = self.filters(rate);
        if filters.is_empty() && self.master == 0 {
            return Ok(track);
        }
        let gain = 10f64.powf(f64::from(self.master) / 20.);
        track.process_selection(range, rate, |selection, writer| {
            let mut filters = filters.clone();
            for (at, dry) in selection.range.clone().zip(selection.frames()) {
                ensure!(!cancel.load(Ordering::Relaxed), "Обработка отменена");
                let mut wet = dry.map(|v| f64::from(v) * gain);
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
struct Biquad {
    b: [f64; 3],
    a: [f64; 3],
    state: [[f64; 2]; 2],
}
impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self {
            b: b.map(|v| v / a[0]),
            a: a.map(|v| v / a[0]),
            state: [[0.; 2]; 2],
        }
    }
    fn process(&mut self, frame: &mut [f64; 2]) {
        for (sample, state) in frame.iter_mut().zip(&mut self.state) {
            let input = *sample;
            *sample = self.b[0] * input + state[0];
            state[0] = self.b[1] * input - self.a[1] * *sample + state[1];
            state[1] = self.b[2] * input - self.a[2] * *sample;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelves_reach_their_gain_on_opposite_ends() {
        let mut eq = Equalizer::default();
        assert!(!eq.active(48000));
        eq.bands[1].db = 8;
        eq.bands[7].db = -6;
        eq.master = -2;
        let response = eq.response(48000);
        assert!((response(0.) - 6.).abs() < 0.001);
        assert!((response(24000.) + 8.).abs() < 0.001);
        eq.bands[1].enabled = false;
        assert!((eq.response(48000)(0.) + 2.).abs() < 0.001);
    }

    #[test]
    fn cut_filters_have_butterworth_corner_and_selectable_slope() {
        for (i, stop) in [(0, 250.), (8, 4000.)] {
            let mut eq = Equalizer::default();
            eq.bands[i].hz = 1000;
            eq.bands[i].enabled = true;
            for steep in [false, true] {
                eq.bands[i].steep = steep;
                let response = eq.response(48000);
                assert!((response(1000.) + 3.0103).abs() < 0.001);
                assert!((response(stop) + if steep { 48. } else { 24. }).abs() < 1.5);
            }
        }
    }

    #[test]
    fn plotted_response_matches_cascaded_filters() {
        let mut eq = Equalizer::default();
        for (i, b) in eq.bands.iter_mut().enumerate() {
            b.enabled = true;
            b.db = if i % 2 == 0 { 6 } else { -4 };
            b.q10 = 23;
        }
        let response = eq.response(48000);
        for hz in [100, 1200, 15000] {
            let mut filters = eq.filters(48000);
            let mut power = 0.;
            for n in 0..9600 {
                let mut frame = [(TAU * f64::from(hz * n) / 48000.).sin(), 0.];
                for f in &mut filters {
                    f.process(&mut frame);
                }
                if n >= 4800 {
                    power += frame[0].powi(2);
                }
            }
            let measured = 10. * (power / 2400.).log10();
            assert!((measured - f64::from(response(hz as f32))).abs() < 0.01);
        }
    }
    #[test]
    fn selected_band_changes_tone_by_requested_gain_across_a_cut() -> Result<()> {
        let rate = 48000;
        let tone = |i| (TAU * 1000. * i as f64 / f64::from(rate)).sin() as f32 * 0.1;
        let mut track = Track::new("tone".into(), (0..4800).map(|i| [tone(i), 0.]).collect())?;
        track.split(2400);
        for gain in [-12, 12] {
            let mut eq = Equalizer::default();
            eq.bands[4].db = gain;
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
