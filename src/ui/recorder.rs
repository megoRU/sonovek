use super::*;

#[derive(Default)]
pub(super) enum AfterTake {
    #[default]
    Pause,
    Export,
    Finish,
}

// A recording has its own one-track project and history. Audio buffers are
// shared with the editor until the user commits or discards the whole session.
pub(super) struct Recorder {
    original: HistoryEntry,
    target: Option<usize>,
    undo: VecDeque<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    dirty: bool,
    pub history_truncated: bool,
    selection: Option<std::ops::Range<usize>>,
    zoom: Option<editor::View>,
    after_take: AfterTake,
    // A pointer gesture can move the edit cursor before the audio worker
    // finishes. Keep the original destination and undo position until then.
    pub pending_take: Option<(usize, usize)>,
    pub live: Rc<LiveWave>,
}

// Each level covers eight times as much time as the preceding one.
// Keep recent samples exact and retain older transients at overview resolution.
const HISTORY: usize = 65_536;
const GROUP: usize = 8;

#[derive(Default, Clone)]
pub(super) struct LiveWave {
    pub frames: usize,
    samples: usize,
    input_per_frame: f64,
    levels: Vec<VecDeque<f32>>,
}

impl LiveWave {
    fn push(&mut self, peaks: &[f32], input_rate: u32, project_rate: u32) {
        self.input_per_frame = f64::from(input_rate) / f64::from(project_rate);
        for &peak in peaks {
            let mut step = 1;
            let mut level = 0;
            loop {
                if level == self.levels.len() {
                    // When a level is first needed, its first bin is already complete.
                    let mut bins = VecDeque::new();
                    if let Some(previous) = self.levels.last() {
                        bins.push_back(previous.iter().take(GROUP).copied().fold(0., f32::max));
                    }
                    self.levels.push(bins);
                }
                let bins = &mut self.levels[level];
                if self.samples.is_multiple_of(step) {
                    if bins.len() == HISTORY {
                        bins.pop_front();
                    }
                    bins.push_back(peak);
                } else {
                    let current = bins.back_mut().unwrap();
                    *current = current.max(peak);
                }
                if self.samples / step < GROUP {
                    break;
                }
                step *= GROUP;
                level += 1;
            }
            self.samples += 1;
        }
        self.frames = (self.samples as f64 / self.input_per_frame).round() as usize;
    }

    pub fn peak(&self, first: usize, last: usize) -> f32 {
        let start = (first as f64 * self.input_per_frame).round() as usize;
        let end = (last as f64 * self.input_per_frame).round() as usize;
        let mut step = 1;
        for (i, bins) in self.levels.iter().enumerate() {
            let offset = self.samples.div_ceil(step) - bins.len();
            if i + 1 < self.levels.len() && (start / step < offset || (end - start) / step >= 32) {
                step *= GROUP;
                continue;
            }
            let first = (start / step).saturating_sub(offset).min(bins.len() - 1);
            let last = (end.div_ceil(step).saturating_sub(offset)).clamp(first + 1, bins.len());
            return bins.range(first..last).copied().fold(0., f32::max);
        }
        0.
    }
}

impl Studio {
    pub(super) fn open_recorder(&mut self, existing: bool) {
        let target = if existing {
            Some(self.selected)
        } else {
            self.empty_target(self.return_to)
        };
        let mut track = target
            .map(|i| self.project.tracks[i].clone())
            .unwrap_or_default();
        if !existing {
            track.name = format!(
                "Запись {:02}",
                target.unwrap_or(self.project.tracks.len()) + 1
            );
        }
        let draft = Project {
            tracks: vec![track],
            format: if existing {
                self.project.format
            } else {
                self.format
            },
        };
        let original = HistoryEntry {
            action: "Запись с микрофона",
            project: std::mem::replace(&mut self.project, draft),
            selected: self.selected,
            clip: self.clip,
            cursor: self.cursor,
        };
        self.recorder = Some(Recorder {
            original,
            target,
            undo: std::mem::take(&mut self.undo),
            redo: std::mem::take(&mut self.redo),
            dirty: self.dirty,
            history_truncated: false,
            selection: self.effects.selection.take(),
            zoom: self.zoom.take(),
            after_take: AfterTake::Pause,
            pending_take: None,
            live: Rc::default(),
        });
        self.page = Page::Recording;
        self.selected = 0;
        if !existing {
            self.clip = 0;
            self.start_take();
        }
    }

    pub(super) fn start_take(&mut self) {
        self.player = None;
        self.effects.selection = None;
        self.lock_recording_scale();
        self.session = Some(Session::start(
            self.inputs[self.input].clone(),
            self.format,
            self.raw,
            self.project.tracks[0].name.clone(),
        ));
    }

    pub(super) fn end_take(&mut self, after_take: AfterTake) {
        if let (Some(rec), Some(session)) = (&mut self.recorder, &self.session) {
            rec.after_take = after_take;
            session.control.stop.store(true, Relaxed);
            self.busy = Some("Подготовка записи…");
        }
    }

    pub(super) fn pause_for_edit(&mut self) {
        if self.session.is_some()
            && let Some(rec) = &mut self.recorder
        {
            rec.pending_take = Some((self.cursor, self.clip));
            self.end_take(AfterTake::Pause);
        }
    }

    fn clamp_recording_selection(&mut self) {
        let len = self.project.len();
        self.clip = self.project.tracks[0]
            .clip_at(self.cursor)
            .unwrap_or_else(|| self.project.tracks[0].clips.len().saturating_sub(1));
        if let Some(range) = &mut self.effects.selection {
            range.end = range.end.min(len);
            if range.start >= range.end {
                self.effects.selection = None;
            }
        }
    }

    pub(super) fn leave_recorder(&mut self, commit: bool) {
        let Some(rec) = self.recorder.take() else {
            return;
        };
        self.player = None;
        self.dragging = None;
        let changed = rec.history_truncated || !self.undo.is_empty();
        let cursor = self.cursor;
        let clip = self.clip;
        let draft = std::mem::replace(&mut self.project, rec.original.project);
        self.selected = rec.original.selected;
        self.clip = rec.original.clip;
        self.cursor = rec.original.cursor;
        self.undo = rec.undo;
        self.redo = rec.redo;
        self.dirty = rec.dirty;
        self.zoom = rec.zoom;
        self.effects.selection = rec.selection;
        self.page = if commit { Page::Editor } else { self.return_to };
        if !commit || !changed {
            return;
        }
        let track = draft.tracks.into_iter().next().unwrap();
        let replacing = rec
            .target
            .filter(|&i| !self.project.tracks[i].clips.is_empty());
        if track.clips.is_empty() && replacing.is_none() {
            return;
        }
        self.checkpoint(rec.original.action);
        self.selected = if let Some(i) = replacing {
            self.project.tracks[i] = track;
            self.project.include_format(draft.format);
            i
        } else {
            let gain = track.gain_db;
            let i = self.project.add(track, draft.format, rec.target);
            self.project.tracks[i].gain_db = gain;
            i
        };
        self.cursor = cursor.min(self.project.len());
        self.clip = clip;
        self.zoom = None;
        self.scroll.scroll_to_item(self.selected);
    }

    pub(super) fn poll_recording(&mut self) {
        while let Some(event) = self.session.as_ref().and_then(Session::next_event) {
            let Some(rec) = &mut self.recorder else { break };
            match event {
                recording::Event::Waveform { rate, peaks } => {
                    Rc::make_mut(&mut rec.live).push(&peaks, rate, self.format.rate);
                }
                recording::Event::Finished(result) => {
                    self.session = None;
                    self.busy = None;
                    rec.live = Rc::default();
                    let after_take = std::mem::take(&mut rec.after_take);
                    let pending = rec.pending_take.take();
                    match result {
                        Err(e) => {
                            self.clamp_recording_selection();
                            if self.project.len() == 0
                                && self.undo.is_empty()
                                && self.redo.is_empty()
                            {
                                self.leave_recorder(false);
                                self.page = Page::Setup;
                            }
                            self.error(dialog::message(&e));
                        }
                        Ok((mut track, warning)) => {
                            let take = track.clips.remove(0);
                            let edit = pending.map(|(start, clip)| {
                                let cursor = std::mem::replace(&mut self.cursor, start);
                                self.clip = clip;
                                (cursor, self.effects.selection.take())
                            });
                            let end = self.cursor + take.len;
                            self.checkpoint(if self.cursor < self.project.len() {
                                "Перезапись"
                            } else {
                                "Запись"
                            });
                            self.project.include_format(self.format);
                            self.clip = self.project.tracks[0].overwrite(self.cursor, take);
                            self.cursor = end;
                            if let Some((cursor, selection)) = edit {
                                self.cursor = cursor;
                                self.effects.selection = selection;
                                self.clamp_recording_selection();
                            }
                            match after_take {
                                AfterTake::Finish => self.leave_recorder(true),
                                AfterTake::Export if warning.is_none() => self.open_export(),
                                _ => {}
                            }
                            if let Some(warning) = warning {
                                self.error(warning);
                            }
                        }
                    }
                }
                recording::Event::Cancelled => {
                    self.session = None;
                    self.busy = None;
                    self.leave_recorder(false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HISTORY, LiveWave};

    #[test]
    fn long_live_preview_keeps_transients_and_exact_duration() {
        let mut live = LiveWave::default();
        let mut peaks = [0.1; 256];
        peaks[1] = 1.;
        live.push(&peaks, 48_000, 48_000);
        peaks[1] = 0.1;
        for _ in 1..4096 {
            live.push(&peaks, 48_000, 48_000);
        }
        assert_eq!(live.frames, 4096 * 256);
        assert!(live.levels.iter().all(|bins| bins.len() <= HISTORY));
        assert_eq!(live.peak(0, 256), 1.);
        assert_eq!(live.peak(256, 512), 0.1);
        assert_eq!(live.peak(live.frames - 1, live.frames), 0.1);
    }

    #[test]
    fn preview_keeps_detail_between_updates_at_a_different_project_rate() {
        let mut live = LiveWave::default();
        let mut peaks = [0.; 256];
        peaks[80] = 0.8;
        live.push(&peaks, 48_000, 96_000);
        assert_eq!(live.frames, 512);
        assert_eq!(live.peak(158, 160), 0.);
        assert_eq!(live.peak(160, 162), 0.8);
        live.push(&[0.; 256], 48_000, 96_000);
        assert_eq!(live.peak(160, 162), 0.8);
        assert_eq!(live.peak(162, 164), 0.);
    }
}
