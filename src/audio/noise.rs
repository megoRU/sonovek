use super::{Clip, Frame, Track, intersection};
use anyhow::{Result, ensure};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    f32::consts::{LN_10, TAU},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

// Audacity Noise Reduction, default Hann/Hann and second-greatest method.
// https://doxy.audacityteam.org/_noise_reduction_base_8cpp_source.html
const SIZE: usize = 2048;
const HOP: usize = SIZE / 4;
const BANDS: usize = SIZE / 2 + 1;
const LOOKAHEAD: usize = SIZE / (2 * HOP);

#[derive(Clone, Copy)]
pub struct NoiseSettings {
    pub depth_db: u8,
    pub sensitivity: f32,
    pub smoothing: u8,
}

impl Default for NoiseSettings {
    fn default() -> Self {
        Self {
            depth_db: 6,
            sensitivity: 6.,
            smoothing: 6,
        }
    }
}

struct Spectrum {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    scratch: Vec<Complex32>,
}

type Channels = [Vec<Complex32>; 2];

fn empty_spectrum() -> Channels {
    std::array::from_fn(|_| vec![Complex32::default(); SIZE])
}

impl Spectrum {
    fn new() -> Self {
        let mut planner = FftPlanner::new();
        let forward = planner.plan_fft_forward(SIZE);
        let inverse = planner.plan_fft_inverse(SIZE);
        let scratch_len = forward
            .get_inplace_scratch_len()
            .max(inverse.get_inplace_scratch_len());
        Self {
            forward,
            inverse,
            window: (0..SIZE)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / SIZE as f32).cos())
                .collect(),
            scratch: vec![Complex32::default(); scratch_len],
        }
    }

    // end is relative to the selection. Only reduction pads partial windows.
    fn analyze(&mut self, clips: &[Clip], range: &Range<usize>, end: usize, bins: &mut Channels) {
        for channel in bins.iter_mut() {
            channel.fill(Complex32::default());
        }
        let start = range.start + end.saturating_sub(SIZE);
        let stop = range.start + end.min(range.len());
        let first = clips.partition_point(|clip| clip.end() <= start);
        for clip in clips[first..].iter().take_while(|c| c.start < stop) {
            for at in start.max(clip.start)..stop.min(clip.end()) {
                let i = SIZE + (at - range.start) - end;
                for (channel, sample) in bins.iter_mut().zip(clip.sample(at - clip.start)) {
                    channel[i].re = sample * self.window[i];
                }
            }
        }
        for channel in bins {
            self.forward
                .process_with_scratch(channel, &mut self.scratch);
        }
    }

    fn synthesize(&mut self, frame: &mut Window, radius: usize, overlap: &mut [Frame]) {
        for (ch, bins) in frame.bins.iter_mut().enumerate() {
            // An arithmetic mean in dB gives the geometric mean of linear gains.
            let mut sum = 0f64;
            for value in &frame.attenuation[..radius] {
                sum += f64::from(value[ch]);
            }
            for i in 0..BANDS {
                if i + radius < BANDS {
                    sum += f64::from(frame.attenuation[i + radius][ch]);
                }
                let count = (i + radius + 1).min(BANDS) - i.saturating_sub(radius);
                let gain = 10f32.powf(-sum as f32 / (20. * count as f32));
                bins[i] *= gain;
                if i > 0 && i < SIZE / 2 {
                    bins[SIZE - i] *= gain;
                }
                if i >= radius {
                    sum -= f64::from(frame.attenuation[i - radius][ch]);
                }
            }
            self.inverse.process_with_scratch(bins, &mut self.scratch);
            // Four overlapping squared Hann windows sum to 3/2.
            for (i, sample) in overlap.iter_mut().enumerate() {
                sample[ch] += bins[i].re * self.window[i] * (2. / (3. * SIZE as f32));
            }
        }
    }
}

struct Window {
    bins: Channels,
    above: Vec<[bool; 2]>,
    attenuation: Vec<Frame>,
}

struct Reducer {
    settings: NoiseSettings,
    thresholds: Vec<f32>,
    attack_db: f32,
    release_db: f32,
    history: Vec<Window>,
}

impl Reducer {
    fn new(profile: &NoiseProfile, settings: NoiseSettings) -> Self {
        let steps = |ms| 1 + ms * profile.rate as usize / (1000 * HOP);
        let attack = steps(20);
        let depth = f32::from(settings.depth_db);
        let history_len = LOOKAHEAD + attack.max(LOOKAHEAD + 1);
        Self {
            settings,
            thresholds: profile
                .power
                .iter()
                .map(|p| p * settings.sensitivity * LN_10)
                .collect(),
            attack_db: depth / attack as f32,
            release_db: depth / steps(100) as f32,
            history: (0..history_len)
                .map(|_| Window {
                    bins: empty_spectrum(),
                    above: vec![[false; 2]; BANDS],
                    attenuation: vec![[depth; 2]; BANDS],
                })
                .collect(),
        }
    }

    fn advance(
        &mut self,
        spectrum: &mut Spectrum,
        clips: &[Clip],
        range: &Range<usize>,
        end: usize,
    ) {
        self.history.rotate_left(1);
        let newest = self.history.last_mut().unwrap();
        newest.attenuation.fill([self.settings.depth_db as f32; 2]);
        if end.saturating_sub(SIZE) < range.len() {
            spectrum.analyze(clips, range, end, &mut newest.bins);
            for (i, above) in newest.above.iter_mut().enumerate() {
                *above =
                    std::array::from_fn(|ch| newest.bins[ch][i].norm_sqr() > self.thresholds[i]);
            }
        } else {
            newest.above.fill([false; 2]);
        }

        self.update_attenuation();
    }

    fn update_attenuation(&mut self) {
        let center = self.history.len() - 1 - LOOKAHEAD;
        for band in 0..BANDS {
            for ch in 0..2 {
                // The second highest power exceeds the threshold iff at least
                // two windows exceed it. An isolated spike cannot open the gate.
                let signal = self.history[center - LOOKAHEAD..]
                    .iter()
                    .filter(|w| w.above[band][ch])
                    .nth(1)
                    .is_some();
                let mut db = self.history[center].attenuation[band][ch];
                if signal {
                    db = 0.;
                    self.history[center].attenuation[band][ch] = db;
                }
                let next = &mut self.history[center + 1].attenuation[band][ch];
                *next = next.min(db + self.release_db);
                for earlier in self.history[..center].iter_mut().rev() {
                    db += self.attack_db;
                    let old = &mut earlier.attenuation[band][ch];
                    if *old <= db {
                        break;
                    }
                    *old = db;
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct NoiseProfile {
    pub rate: u32,
    power: Arc<[f32]>,
}

impl NoiseProfile {
    pub fn capture(track: &Track, range: Range<usize>, rate: u32) -> Result<Self> {
        let mut spectrum = Spectrum::new();
        let mut bins = empty_spectrum();
        ensure!(rate > 0, "Некорректная частота дискретизации");
        let mut sum = vec![0f64; BANDS];
        let mut count = 0usize;
        for clips in track.clips.chunk_by(|a, b| a.end() == b.start) {
            let Some(selected) = intersection(clips, &range) else {
                continue;
            };
            for end in (SIZE..=selected.len()).step_by(HOP) {
                spectrum.analyze(clips, &selected, end, &mut bins);
                for channel in &bins {
                    for (total, bin) in sum.iter_mut().zip(channel) {
                        *total += f64::from(bin.norm_sqr());
                    }
                    count += 1;
                }
            }
        }
        ensure!(
            count > 0,
            "Выделите непрерывный участок шума длиной хотя бы {} мс.",
            (SIZE * 1000).div_ceil(rate as usize)
        );
        ensure!(
            sum.iter().any(|&v| v > 0.),
            "В образце тишина. Выделите участок, где слышен только шум."
        );
        Ok(Self {
            rate,
            power: sum.into_iter().map(|p| (p / count as f64) as f32).collect(),
        })
    }

    pub fn reduce(
        &self,
        track: Track,
        range: Range<usize>,
        settings: NoiseSettings,
        cancel: &AtomicBool,
    ) -> Result<Track> {
        if settings.depth_db == 0 || settings.sensitivity == 0. {
            return Ok(track);
        }
        let mut spectrum = Spectrum::new();
        track.process_selection(range, self.rate, |selection, writer| {
            let clips = selection.clips;
            let selected = &selection.range;
            let mut overlap = vec![[0.; 2]; SIZE];
            let mut reducer = Reducer::new(self, settings);
            let delay = (reducer.history.len() - 1) * HOP;
            for end in (HOP..SIZE + selected.len() + delay).step_by(HOP) {
                ensure!(!cancel.load(Ordering::Relaxed), "Обработка отменена");
                reducer.advance(&mut spectrum, clips, selected, end);
                if end <= delay {
                    continue;
                }
                spectrum.synthesize(
                    &mut reducer.history[0],
                    settings.smoothing as usize,
                    &mut overlap,
                );
                if end >= delay + SIZE {
                    let start = selected.start + end - delay - SIZE;
                    for (i, &wet) in overlap[..HOP.min(selected.end - start)].iter().enumerate() {
                        let at = start + i;
                        let blend = selection.blend(at);
                        if blend < 1. {
                            let clip = &clips[clips.partition_point(|c| c.end() <= at)];
                            let dry = clip.sample(at - clip.start);
                            writer.push(std::array::from_fn(|ch| {
                                dry[ch] + (wet[ch] - dry[ch]) * blend
                            }))?;
                        } else {
                            writer.push(wet)?;
                        }
                    }
                }
                overlap.copy_within(HOP.., 0);
                overlap[SIZE - HOP..].fill([0.; 2]);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(depth_db: u8) -> NoiseSettings {
        NoiseSettings {
            depth_db,
            smoothing: 0,
            ..NoiseSettings::default()
        }
    }

    #[test]
    fn two_hits_open_only_their_channel_with_attack_and_release() {
        let profile = NoiseProfile {
            rate: 48000,
            power: vec![1.; BANDS].into(),
        };
        let mut reducer = Reducer::new(&profile, settings(12));
        reducer.history[1].above[8] = [true, true];
        reducer.history[4].above[8] = [true, false];
        reducer.update_attenuation();
        assert_eq!(reducer.history[0].attenuation[8], [12., 12.]);
        assert_eq!(reducer.history[1].attenuation[8], [6., 12.]);
        assert_eq!(reducer.history[2].attenuation[8], [0., 12.]);
        assert_eq!(reducer.history[3].attenuation[8], [1.2, 12.]);
        assert_eq!(reducer.history[2].attenuation[9], [12., 12.]);
    }

    #[test]
    fn profile_uses_complete_windows_across_cuts_but_never_across_gaps() -> Result<()> {
        let mut track = Track::new("source".into(), vec![[0.25, 0.]; SIZE])?;
        assert!(NoiseProfile::capture(&track, 0..SIZE - 1, 48000).is_err());
        track.split(HOP);
        let profile = NoiseProfile::capture(&track, 0..SIZE, 48000)?;
        let dc = (SIZE as f32 * 0.25 / 2.).powi(2) / 2.;
        assert!((profile.power[0] - dc).abs() < 0.1);
        track.move_clip(1, HOP + 1);
        assert!(NoiseProfile::capture(&track, 0..SIZE + 1, 48000).is_err());
        Ok(())
    }

    #[test]
    fn attenuation_matches_depth_across_cuts_and_partial_last_hop() -> Result<()> {
        let n = 3 * SIZE + 27;
        let mut track = Track::new("source".into(), (0..n).map(tones).collect())?;
        track.split(SIZE + 33);
        let profile = NoiseProfile {
            rate: 96000,
            power: vec![1e6; BANDS].into(),
        };
        let cancel = AtomicBool::new(false);
        let reduced = profile.reduce(track.clone(), 0..n, NoiseSettings::default(), &cancel)?;
        let gain = 10f32.powf(-6. / 20.);
        for clip in &reduced.clips {
            for i in 0..clip.len {
                for (wet, dry) in clip.sample(i).into_iter().zip(tones(clip.start + i)) {
                    assert!((wet - dry * gain).abs() < 1e-5);
                }
            }
        }
        cancel.store(true, Ordering::Relaxed);
        assert!(profile.reduce(track, 0..n, settings(12), &cancel).is_err());
        Ok(())
    }

    fn tones(i: usize) -> [f32; 2] {
        let phase = TAU * (i % SIZE) as f32 / SIZE as f32;
        let hum = 0.18 * (phase * 8.).sin();
        let voice = 0.32 * (phase * 78.).sin();
        [hum + voice, hum - voice]
    }

    #[test]
    fn learned_hum_is_attenuated_and_unrelated_stereo_signal_survives() -> Result<()> {
        let n = 16 * SIZE;
        let input = Track::new("source".into(), (0..n).map(tones).collect())?;
        let reference = Track::new(
            "hum".into(),
            (0..n)
                .map(|i| {
                    let [l, r] = tones(i);
                    [(l + r) * 0.5; 2]
                })
                .collect(),
        )?;
        let profile = NoiseProfile::capture(&reference, 0..n, 48000)?;
        let range = SIZE..n - SIZE;
        let cancel = AtomicBool::new(false);
        let mild = profile.reduce(input.clone(), range.clone(), settings(6), &cancel)?;
        let strong = profile.reduce(input.clone(), range.clone(), settings(30), &cancel)?;
        let mut hum = [0f64; 3];
        let mut voice_error = 0f64;
        for i in 0..n {
            let dry = input.clips[0].sample(i);
            let wet = strong.clips[0].sample(i);
            if !range.contains(&i) {
                assert_eq!(dry, wet);
            }
            if (2 * SIZE..n - 2 * SIZE).contains(&i) {
                for (energy, [l, r]) in hum.iter_mut().zip([dry, mild.clips[0].sample(i), wet]) {
                    *energy += f64::from(l + r).powi(2);
                }
                voice_error += f64::from((dry[0] - dry[1]) - (wet[0] - wet[1])).powi(2);
            }
        }
        assert!(hum[1] < hum[0] * 0.4 && hum[2] < hum[1] * 0.1);
        assert!(voice_error < n as f64 * 1e-5);
        Ok(())
    }

    #[test]
    fn overlapping_edits_preserve_trims_gaps_fades_and_undo_audio() -> Result<()> {
        let n = 6 * SIZE + 7;
        let mut track = Track::new("source".into(), vec![[0.25, -0.5]; n])?;
        track.clips[0].set_fade_len(4 * SIZE);
        track.clips[0].trim_start(100);
        track.split(3 * SIZE);
        track.move_clip(1, 4 * SIZE);
        let profile = NoiseProfile::capture(&track, 150..2 * SIZE, 48000)?;
        let cancel = AtomicBool::new(false);
        let first = profile.reduce(track.clone(), 200..2 * SIZE + 11, settings(12), &cancel)?;
        let second = profile.reduce(first.clone(), SIZE..5 * SIZE + 3, settings(24), &cancel)?;
        assert_eq!(second.clips.len(), 2);
        assert!(second.clip_at(3 * SIZE).is_none());
        for (i, clip) in second.clips.iter().enumerate() {
            let original = &track.clips[i];
            assert_eq!(
                (clip.start, clip.len, &clip.fade),
                (original.start, original.len, &original.fade)
            );
            for j in 0..clip.len {
                assert_eq!(original.sample(j), [0.25, -0.5]);
                if !(SIZE..5 * SIZE + 3).contains(&(clip.start + j)) {
                    assert_eq!(clip.sample(j), first.clips[i].sample(j));
                }
            }
            assert!(clip.peak(0, clip.len).is_finite());
        }
        assert!(NoiseProfile::capture(&track, 3 * SIZE..4 * SIZE, 48000).is_err());
        Ok(())
    }
}
