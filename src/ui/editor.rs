mod recording_view;
use super::*;
const LABEL: f32 = 246.;
const SNAP_DISTANCE: f64 = 6.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    start: usize,
    span: usize,
}

impl View {
    // Keep a constant time scale while the microphone advances. Move only
    // the visible window once the cursor reaches the final tenth.
    fn following(self, head: usize, full: usize) -> Self {
        let margin = self.span / 10;
        let start = if head < self.start {
            head.saturating_sub(margin)
        } else {
            self.start.max(head.saturating_sub(self.span - margin))
        };
        Self {
            start: start.min(full - self.span),
            ..self
        }
    }

    fn fraction(self, frame: usize) -> f32 {
        ((frame as f64 - self.start as f64) / self.span as f64) as f32
    }

    fn zoom(self, full: usize, anchor: f64, steps: f64) -> Self {
        let scaled = self.span as f64 * 1.25_f64.powf(-steps);
        let span = if steps < 0. {
            scaled.ceil()
        } else {
            scaled.floor()
        } as usize;
        let span = span.clamp(full.div_ceil(1024), full);
        let start = self.start as f64 + anchor * (self.span as f64 - span as f64);
        Self {
            start: (start.round() as usize).min(full - span),
            span,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Drag {
    Track {
        moved: bool,
    },
    Range {
        anchor: usize,
    },
    Seek {
        resume: bool,
    },
    Fade {
        incoming: bool,
        down: f32,
        initial: usize,
        moved: bool,
        resume: bool,
    },
    Clip {
        down: f32,
        start: usize,
        view: View,
        moved: bool,
        resume: bool,
    },
}

fn draw_fades(b: &mut art::Brush, clip: &crate::audio::Clip, view: View, color: Rgba) {
    let w = b.bounds.size.width.as_f32();
    let h = b.bounds.size.height.as_f32();
    let left = w * view.fraction(clip.start);
    let distance = |frames: usize| w * frames as f32 / view.span as f32;
    let width = (distance(clip.len) - 1.).max(1.);
    for (offset, fade) in [
        (0, clip.fade_in_len()),
        (clip.len - clip.fade_len(), clip.fade_len()),
    ] {
        if fade == 0 {
            continue;
        }
        let start = left + distance(offset).min(width);
        let right = left + distance(offset + fade).min(width);
        let from = clip.fade_gain(offset);
        let to = clip.fade_gain(offset + fade - 1);
        // Power follows gain squared. Use the actual endpoints for split clips.
        let y = |power: f32| px(17. + (1. - power) * (h - 30.));
        for (stroke, ink) in [(4., rgb(BG).opacity(0.75)), (2., color)] {
            let mut line = PathBuilder::stroke(px(stroke));
            line.move_to(point(px(start), y(from * from)));
            line.curve_to(
                point(px(right), y(to * to)),
                point(px((start + right) / 2.), y(from * to)),
            );
            b.path(line, ink);
        }
    }
}

fn waveform(
    track: Track,
    color: Rgba,
    view: View,
    cursor: usize,
    selected: AnimationPhase,
    active_clip: usize,
    selection: Option<std::ops::Range<usize>>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut b = art::Brush { window, bounds };
            let w = bounds.size.width.as_f32();
            let h = bounds.size.height.as_f32();
            let x = |frame: usize| w * view.fraction(frame);
            let distance = |frames: usize| w * frames as f32 / view.span as f32;
            for i in 0..24 {
                let shade = if i % 4 == 0 { 0xffffff16 } else { 0xffffff08 };
                b.rect(i as f32 * w / 24., 0., 1., h, 0., rgba(shade));
            }
            let gain = 10f32.powf(track.gain_db as f32 / 20.);
            for (index, clip) in track.clips.iter().enumerate() {
                if clip.end() <= view.start {
                    continue;
                }
                let left = x(clip.start);
                if left >= w {
                    break;
                }
                let width = (distance(clip.len) - 1.).max(1.);
                let active = if index == active_clip { selected.0 } else { 0. };
                b.rect(
                    left,
                    9.,
                    width,
                    h - 18.,
                    7.,
                    color.opacity(0.12 + active * 0.12),
                );
                b.rect(left, 9., width.min(2.8), h - 18., 1.4, color);
                b.rect(left, h / 2., width, 1., 0., color.opacity(0.44));
                let bars = (width / 2.5).max(1.) as usize;
                let first_bar = (-left * bars as f32 / width).floor() as usize;
                let end_bar = ((w - left) * bars as f32 / width).ceil() as usize;
                for i in first_bar..end_bar.min(bars) {
                    let first = i * clip.len / bars;
                    let last = (i + 1) * clip.len / bars;
                    let level =
                        clip.peak(first, last) * clip.fade_gain(first + (last - first) / 2) * gain;
                    let height = 1. + level.min(1.) * (h - 33.);
                    b.rect(
                        left + i as f32 * width / bars as f32,
                        (h - height) / 2.,
                        1.6,
                        height,
                        0.8,
                        if level > 1. { rgb(ROSE) } else { color },
                    );
                }
                draw_fades(&mut b, clip, view, color);
            }
            if let Some(range) = &selection {
                let left = x(range.start);
                let right = x(range.end);
                b.rect(
                    left,
                    0.,
                    (right - left).max(1.),
                    h,
                    0.,
                    rgb(MINT).opacity(0.20),
                );
                for edge in [left, right] {
                    b.rect(edge, 0., 1.5, h, 0., rgb(MINT));
                }
            }
            if (view.start..=view.start + view.span).contains(&cursor) {
                b.rect(x(cursor).min(w - 2.), 0., 1.5, h, 0., rgb(TEXT));
            }
        },
    )
    .size_full()
}

fn frame_at(x: f32, width: f32, span: usize) -> usize {
    ((x / width.max(1.)).clamp(0., 1.) * span as f32).round() as usize
}

// A cursor can sit past the final sample, but edits and previews must
// only cover the existing audio timeline.
fn selection_range(anchor: usize, cursor: usize, end: usize) -> Option<std::ops::Range<usize>> {
    let range = anchor.min(cursor)..anchor.max(cursor).min(end);
    (!range.is_empty()).then_some(range)
}

impl Studio {
    fn playhead(&self) -> usize {
        self.recorder.as_ref().map_or(self.cursor, |rec| {
            rec.pending_take.map_or(self.cursor, |(start, _)| start) + rec.live.frames
        })
    }

    fn audio_end(&self) -> usize {
        if self
            .recorder
            .as_ref()
            .is_some_and(|rec| rec.live.frames > 0)
        {
            self.project.len().max(self.playhead())
        } else {
            self.project.len()
        }
    }

    pub(super) fn lock_recording_scale(&mut self) {
        self.zoom = Some(self.view_range());
    }

    pub(super) fn follow_recording(&mut self) {
        if self.recorder.is_none() || self.dragging.is_some() || self.zoom.is_none() {
            return;
        }
        let head = self.playhead();
        let view = self.view_range();
        self.zoom = Some(view.following(head, self.full_span()));
    }

    fn full_span(&self) -> usize {
        if self.recorder.is_some() {
            // The overview fits the whole take, independently of the zoom
            // used by the main waveform.
            let minimum = 6 * self.project.format.rate as usize;
            let end = self.audio_end();
            return (end + end.div_ceil(9)).max(self.playhead()).max(minimum);
        }
        (self.project.len() * 11 / 10).max(1)
    }

    fn view_range(&self) -> View {
        if let Some(Drag::Clip { view, .. }) = self.dragging {
            return view;
        }
        let full = self.full_span();
        if let Some(view) = self.zoom
            && view.span < full
        {
            return View {
                start: view.start.min(full - view.span),
                ..view
            };
        }
        View {
            start: 0,
            span: full,
        }
    }

    fn scroll_timeline(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.timeline.get();
        if e.position.x < bounds.left()
            || e.position.x > bounds.right()
            || self.dialog.is_some()
            || self.session.is_some()
            || self.dragging.is_some()
        {
            return;
        }
        let delta = e.delta.pixel_delta(px(16.));
        let full = self.full_span();
        let mut view = self.view_range();
        if e.modifiers.control || e.modifiers.platform {
            let anchor =
                (e.position.x - bounds.left()).as_f32() / bounds.size.width.as_f32().max(1.);
            view = view.zoom(
                full,
                anchor as f64,
                (delta.y.as_f32() as f64 / 48.).clamp(-4., 4.),
            );
        } else if self.recorder.is_none()
            && view.span < full
            && (e.modifiers.shift || delta.x != px(0.))
        {
            let dx = if delta.x != px(0.) { delta.x } else { delta.y };
            let shift =
                -dx.as_f32() as f64 * view.span as f64 / bounds.size.width.as_f32().max(1.) as f64;
            view.start = view
                .start
                .saturating_add_signed(shift.round() as isize)
                .min(full - view.span);
        } else {
            return;
        }
        self.zoom = (view.span < full).then_some(view);
        cx.stop_propagation();
        cx.notify();
    }

    fn seek(&mut self, position: Pixels) {
        let bounds = self.timeline.get();
        let x = (position - bounds.origin.x).as_f32();
        let view = self.view_range();
        let frame = view.start + frame_at(x, bounds.size.width.as_f32(), view.span);
        self.cursor = if self.recorder.is_some() {
            frame
        } else {
            frame.min(self.project.len())
        };
        if let Some(i) = self.project.tracks[self.selected].clip_at(self.cursor) {
            self.clip = i;
        }
    }

    fn begin_drag(&mut self, event: &MouseDownEvent, lane: Option<usize>, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.dialog.is_some() {
            return;
        }
        self.pause_for_edit();
        let position = event.position.x;
        let bounds = self.timeline.get();
        let width = bounds.size.width.as_f32();
        let view = self.view_range();
        let x = (position - bounds.origin.x).as_f32();
        let resume = self.player.take().is_some();
        if let Some(i) = lane {
            self.select_track(i);
        }
        let hit = view.start + frame_at(x, width, view.span);
        self.note = None;
        if let Some(i) = lane
            && event.click_count == 2
            && self.session.is_none()
        {
            self.seek(position);
            self.effects.selection = self.project.tracks[i].contiguous_range_at(hit);
            if self.recorder.is_some()
                && let Some(range) = &self.effects.selection
            {
                self.cursor = range.start;
            }
            self.dragging = None;
            cx.notify();
            return;
        }
        self.effects.selection = None;
        self.dragging = Some(
            if lane.is_some()
                && (self.recorder.is_some() || event.modifiers.shift || self.effects.select_mode)
            {
                self.seek(position);
                Drag::Range {
                    anchor: self.cursor,
                }
            } else if lane.is_some()
                && let Some(i) = self.project.tracks[self.selected].clip_at(hit)
            {
                self.clip = i;
                Drag::Clip {
                    down: position.as_f32(),
                    start: self.project.tracks[self.selected].clips[i].start,
                    view,
                    moved: false,
                    resume,
                }
            } else {
                self.seek(position);
                Drag::Seek {
                    resume: resume && self.recorder.is_none(),
                }
            },
        );
        cx.notify();
    }

    fn drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.dragging else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            self.finish_drag(cx);
            return;
        }
        match drag {
            Drag::Track { .. } => self.drag_track(e.position),
            Drag::Range { anchor } => self.extend_selection(anchor, e.position.x),
            Drag::Seek { .. } => self.seek(e.position.x),
            Drag::Fade {
                incoming,
                down,
                initial,
                moved,
                resume,
            } => {
                let width = self.timeline.get().size.width.as_f32().max(1.);
                let delta = (down - e.position.x.as_f32()) * self.view_range().span as f32 / width;
                let delta = if incoming { -delta } else { delta };
                let clip = &self.project.tracks[self.selected].clips[self.clip];
                let (current, opposite) = if incoming {
                    (clip.fade_in_len(), clip.fade_len())
                } else {
                    (clip.fade_len(), clip.fade_in_len())
                };
                let length = initial
                    .saturating_add_signed(delta.round() as isize)
                    .min(clip.len - opposite);
                if length != current {
                    if !moved {
                        self.checkpoint(if incoming {
                            "Нарастание громкости"
                        } else {
                            "Затухание клипа"
                        });
                        self.dragging = Some(Drag::Fade {
                            incoming,
                            down,
                            initial,
                            moved: true,
                            resume,
                        });
                    }
                    let clip = &mut self.project.tracks[self.selected].clips[self.clip];
                    if incoming {
                        clip.set_fade_in_len(length);
                    } else {
                        clip.set_fade_len(length);
                    }
                }
            }
            Drag::Clip { .. } => self.drag_clip(e.position),
        }
        cx.notify();
    }

    fn lane_at(&self, position: Point<Pixels>) -> Option<usize> {
        if !self.scroll.bounds().contains(&position) {
            return None;
        }
        let y = position.y - self.scroll.offset().y;
        (self.scroll.top_item()..=self.scroll.bottom_item()).find(|&i| {
            i < self.project.tracks.len()
                && self
                    .scroll
                    .bounds_for_item(i)
                    .is_some_and(|b| y >= b.top() && y < b.bottom())
        })
    }

    fn drag_track(&mut self, position: Point<Pixels>) {
        let Some(destination) = self.lane_at(position) else {
            return;
        };
        if destination == self.selected {
            return;
        }
        if matches!(self.dragging, Some(Drag::Track { moved: false })) {
            self.remember_edit("Перемещение дорожки");
            self.dragging = Some(Drag::Track { moved: true });
        }
        let track = self.project.tracks.remove(self.selected);
        self.project.tracks.insert(destination, track);
        self.selected = destination;
    }

    fn drag_clip(&mut self, position: Point<Pixels>) {
        let Some(Drag::Clip {
            down,
            start,
            view,
            moved,
            ..
        }) = self.dragging
        else {
            return;
        };
        let timeline = self.timeline.get();
        let destination = if position.x >= timeline.left() && position.x <= timeline.right() {
            self.lane_at(position).unwrap_or(self.selected)
        } else {
            self.selected
        };
        let delta = position.x.as_f32() - down;
        if !moved && destination == self.selected && delta.abs() < 3. {
            return;
        }
        let scale = view.span as f64 / f64::from(timeline.size.width.as_f32().max(1.));
        let desired = start
            .saturating_add_signed((f64::from(delta) * scale).round() as isize)
            .min(view.start + view.span - 1);
        let Some((target, slot)) = self.project.drag_placement(
            self.selected,
            self.clip,
            destination,
            desired,
            (SNAP_DISTANCE * scale).floor() as usize,
        ) else {
            return;
        };
        if destination == self.selected
            && target == self.project.tracks[self.selected].clips[self.clip].start
        {
            return;
        }
        if !moved {
            self.checkpoint("Перемещение клипа");
            self.dragging = Some(Drag::Clip {
                down,
                start,
                view,
                moved: true,
                resume: false,
            });
        }
        if destination != self.selected {
            let mut clip = self.project.tracks[self.selected].clips.remove(self.clip);
            clip.start = target;
            self.project.tracks[destination].clips.insert(slot, clip);
            self.selected = destination;
            self.clip = slot;
        } else {
            self.project.tracks[destination].clips[slot].start = target;
        }
        self.cursor = self.cursor.min(self.project.len());
    }

    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.dragging.take() else {
            return;
        };
        let resume = match drag {
            Drag::Track { .. } | Drag::Range { .. } => false,
            Drag::Seek { resume } | Drag::Clip { resume, .. } | Drag::Fade { resume, .. } => resume,
        };
        if resume && self.cursor < self.project.len() {
            self.play();
        }
        cx.notify();
    }

    fn release(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.dragging, Some(Drag::Track { .. })) {
            self.drag_track(e.position);
        }
        if matches!(self.dragging, Some(Drag::Clip { .. })) {
            self.drag_clip(e.position);
        }
        if let Some(Drag::Range { anchor }) = self.dragging {
            self.extend_selection(anchor, e.position.x);
        }
        if matches!(
            self.dragging,
            Some(Drag::Seek { .. } | Drag::Clip { moved: false, .. })
        ) {
            self.seek(e.position.x);
        }
        self.finish_drag(cx);
    }

    fn extend_selection(&mut self, anchor: usize, position: Pixels) {
        self.seek(position);
        let range = selection_range(anchor, self.cursor, self.audio_end());
        self.effects.selection = range;
        if self.recorder.is_some() {
            if let Some(range) = &self.effects.selection {
                self.cursor = range.start;
            }
            self.clip = self.project.tracks[0]
                .clip_at(self.cursor)
                .unwrap_or(self.clip);
        }
    }
    fn ruler(&self, cx: &Context<Self>) -> Div {
        let view = self.view_range();
        let length = view.span as f64 / self.project.format.rate as f64;
        let origin = view.start as f64 / self.project.format.rate as f64;
        let timeline = self.timeline.clone();
        let cursor = view.fraction(self.playhead());
        let recording = self.recorder.is_some();
        row()
            .on_scroll(cx.listener(Self::scroll_timeline))
            .h(px(38.))
            .flex_none()
            .bg(rgb(0x17181f))
            .when(!recording, |el| {
                el.child(
                    row()
                        .w(px(LABEL))
                        .flex_none()
                        .px_4()
                        .child(label(
                            format!("Дорожки  ·  {}", self.project.tracks.len()),
                            13.,
                            DIM,
                        ))
                        .child(gap())
                        .child(
                            button(
                                cx,
                                "add-track",
                                Cmd::AddTrack,
                                "plus",
                                "Дорожка",
                                PANEL,
                                true,
                            )
                            .h(px(28.))
                            .px_2(),
                        ),
                )
            })
            .child(control(
                row()
                    .id("ruler")
                    .relative()
                    .flex_1()
                    .h_full()
                    .cursor_col_resize()
                    .child(
                        canvas(
                            move |b, _, _| timeline.set(b),
                            move |bounds, _, window, _| {
                                let mut b = art::Brush { window, bounds };
                                let w = bounds.size.width.as_f32();
                                for i in 0..24 {
                                    let height = if i % 4 == 0 { 12. } else { 5. };
                                    b.rect(
                                        i as f32 * w / 24.,
                                        38. - height,
                                        1.,
                                        height,
                                        0.,
                                        rgb(0x545763),
                                    );
                                }
                                if (0.0..=1.0).contains(&cursor) {
                                    b.rect(
                                        cursor * w - 4.,
                                        29.,
                                        9.,
                                        8.,
                                        2.,
                                        rgb(if recording { ROSE } else { TEXT }),
                                    );
                                }
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children((0..6).map(|i| {
                        let mut time = clock(origin + length * i as f64 / 6.);
                        if !recording && length >= 1. {
                            time.truncate(time.len() - if length < 60. { 1 } else { 4 });
                        }
                        label(time, 11., DIM).font_family(MONO_FONT).flex_1().pl_1()
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, cx| {
                            s.begin_drag(e, None, cx);
                        }),
                    ),
                true,
                false,
                |el, hover, _| el.bg(hover.interpolate(rgb(0x17181f), rgb(PANEL))),
            ))
    }
    fn gain_controls(&self, i: usize, cx: &Context<Self>) -> Div {
        let t = &self.project.tracks[i];
        let ready = self.recorder.is_none() || (self.session.is_none() && !t.clips.is_empty());
        row()
            .gap(px(5.))
            .flex_none()
            .child(
                button(
                    cx,
                    ("less", i),
                    Cmd::Gain(i, -1),
                    "minus",
                    "",
                    PANEL,
                    ready && t.gain_db > -60,
                )
                .size(px(28.))
                .px_0(),
            )
            .child(enter(
                ("gain", (t.gain_db + 60) as usize),
                label(format!("{:+} дБ", t.gain_db), 12., TEXT)
                    .w(px(48.))
                    .text_center(),
                0,
            ))
            .child(
                button(
                    cx,
                    ("more", i),
                    Cmd::Gain(i, 1),
                    "plus",
                    "",
                    PANEL,
                    ready && t.gain_db < 12,
                )
                .size(px(28.))
                .px_0(),
            )
    }

    fn lane(&self, i: usize, t: &Track, solo: bool, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.selected == i;
        let color = COLORS[i % COLORS.len()];
        let muted = t.muted || (solo && !t.solo);
        let track = t.clone();
        let active_clip = self.clip;
        let selection = if selected {
            self.effects.selection.clone()
        } else {
            None
        };
        let cursor = self.cursor;
        let view = self.view_range();
        let controls = col()
            .justify_center()
            .gap_3()
            .w(px(LABEL))
            .h_full()
            .px_4()
            .flex_none()
            .border_l(px(3.))
            .child(control(
                row()
                    .id(("track-name", i))
                    .gap_2()
                    .cursor_pointer()
                    .child(bold(format!("{:02}", i + 1), 12., color))
                    .child(
                        bold(t.name.clone(), 14., TEXT)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, w, cx| {
                            if s.busy.is_none() && s.dialog.is_none() {
                                s.act(Cmd::Select(i), w, cx);
                                s.dragging = Some(Drag::Track { moved: false });
                            }
                        }),
                    ),
                true,
                false,
                |el, hover, _| el.bg(rgb(TEXT).opacity(0.055 * hover.0)).rounded_md(),
            ))
            .child(
                button(
                    cx,
                    ("delete-track", i),
                    Cmd::DeleteTrack(i),
                    "trash",
                    "Удалить дорожку",
                    PANEL,
                    true,
                )
                .h(px(23.)),
            )
            .child(
                row()
                    .gap(px(5.))
                    .child(
                        button(
                            cx,
                            ("mute", i),
                            Cmd::Mute(i),
                            if t.muted { "volume-x" } else { "volume-2" },
                            "",
                            if t.muted { ROSE } else { PANEL },
                            true,
                        )
                        .size(px(30.))
                        .px_0(),
                    )
                    .child(
                        button(
                            cx,
                            ("solo", i),
                            Cmd::Solo(i),
                            "",
                            "S",
                            if t.solo { MINT } else { PANEL },
                            true,
                        )
                        .size(px(30.))
                        .px_0(),
                    )
                    .child(gap())
                    .child(self.gain_controls(i, cx)),
            );
        let lane = row()
            .on_scroll(cx.listener(Self::scroll_timeline))
            .w_full()
            .h(px(110.))
            .flex_none()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(controls.with_spring(
                ("track-selection", i),
                spring(selected),
                move |el, active| {
                    el.bg(active.interpolate(rgb(SURFACE), rgb(0x252731)))
                        .border_color(active.interpolate(rgb(SURFACE), rgb(color)))
                },
            ));
        let wave = control(
            div()
                .id(("wave", i))
                .h_full()
                .flex_1()
                .overflow_hidden()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                        s.begin_drag(e, Some(i), cx);
                    }),
                ),
            true,
            selected,
            move |el, hover, active| {
                let base = active.interpolate(rgb(0x14151b), rgb(0x191b23));
                el.bg(hover.interpolate(base, rgb(0x20232b)))
                    .child(div().size_full().with_spring(
                        "mute",
                        spring(muted),
                        move |el, quiet| {
                            let wave = quiet.interpolate(rgb(color), rgb(0x626677));
                            el.child(waveform(
                                track,
                                wave,
                                view,
                                cursor,
                                active,
                                active_clip,
                                selection,
                            ))
                        },
                    ))
            },
        );
        let content = self.wave_content(i, wave, cx);
        enter(("track-in", i), lane.child(content), 0)
    }

    fn wave_content(&self, i: usize, wave: impl IntoElement, cx: &Context<Self>) -> Div {
        let t = &self.project.tracks[i];
        let view = self.view_range();
        row()
            .relative()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    if s.busy.is_some()
                        || s.dialog.is_some()
                        || s.session.is_some()
                        || s.selected != i
                    {
                        return;
                    }
                    let bounds = s.timeline.get();
                    let view = s.view_range();
                    let hit = view.start
                        + frame_at(
                            (e.position.x - bounds.origin.x).as_f32(),
                            bounds.size.width.as_f32(),
                            view.span,
                        );
                    if let Some(range) = &s.effects.selection
                        && (range.start..=range.end).contains(&hit)
                        && s.project.tracks[i]
                            .clips
                            .iter()
                            .any(|clip| clip.start < range.end && clip.end() > range.start)
                    {
                        let size = w.viewport_size();
                        s.effects.menu = Some(point(
                            e.position.x.min((size.width - px(252.)).max(px(0.))),
                            e.position.y.min((size.height - px(224.)).max(px(0.))),
                        ));
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .flex_1()
            .h_full()
            .child(wave)
            .children(
                t.clips
                    .iter()
                    .enumerate()
                    .filter(|(_, clip)| {
                        self.recorder.is_none()
                            && clip.end() > view.start
                            && clip.start < view.start + view.span
                    })
                    .map(|(index, clip)| {
                        let handle = |incoming: bool| {
                            div()
                                .id((if incoming { "fade-in" } else { "fade-out" }, index))
                                .w(px(20.))
                                .max_w(relative(0.5))
                                .flex_none()
                                .h(px(18.))
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .bg(rgb(PANEL))
                                .cursor_col_resize()
                                .child(icon(
                                    if incoming {
                                        "arrow-right"
                                    } else {
                                        "arrow-left"
                                    },
                                    14.,
                                    TEXT,
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                                        if s.busy.is_some() || s.dialog.is_some() {
                                            return;
                                        }
                                        if e.click_count == 2
                                            || e.modifiers.shift
                                            || (s.recorder.is_none() && s.effects.select_mode)
                                        {
                                            s.begin_drag(e, Some(i), cx);
                                            cx.stop_propagation();
                                            return;
                                        }
                                        s.select_track(i);
                                        s.effects.selection = None;
                                        s.clip = index;
                                        let clip = &s.project.tracks[i].clips[index];
                                        s.dragging = Some(Drag::Fade {
                                            incoming,
                                            down: e.position.x.as_f32(),
                                            initial: if incoming {
                                                clip.fade_in_len()
                                            } else {
                                                clip.fade_len()
                                            },
                                            moved: false,
                                            resume: s.player.take().is_some(),
                                        });
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                        };
                        row()
                            .absolute()
                            .top(px(9.))
                            .left(relative(view.fraction(clip.start)))
                            .w(relative(clip.len as f32 / view.span as f32))
                            .child(
                                div().min_w_0().w(relative(
                                    clip.fade_in_len() as f32 / clip.len.max(1) as f32,
                                )),
                            )
                            .child(handle(true))
                            .child(div().flex_1().min_w_0())
                            .child(handle(false))
                            .child(
                                div()
                                    .min_w_0()
                                    .w(relative(clip.fade_len() as f32 / clip.len.max(1) as f32)),
                            )
                    }),
            )
            .when(self.recorder.is_none() && t.clips.is_empty(), |el| {
                el.child(
                    row()
                        .absolute()
                        .right_4()
                        .gap_2()
                        .occlude()
                        .child(button(
                            cx,
                            ("import-track", i),
                            Cmd::ImportInto(i),
                            "folder-open",
                            "Добавить аудио",
                            PANEL,
                            true,
                        ))
                        .child(button(
                            cx,
                            ("record-track", i),
                            Cmd::RecordInto(i),
                            "mic",
                            "Записать",
                            ROSE,
                            true,
                        )),
                )
            })
    }
    fn empty(&self, cx: &Context<Self>) -> Div {
        col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_4()
            .child(
                row()
                    .size(px(64.))
                    .justify_center()
                    .rounded(px(18.))
                    .bg(rgb(0x1a3333))
                    .child(icon("audio-lines", 34., MINT)),
            )
            .child(bold("Добавьте первую дорожку", 23., TEXT))
            .child(label(
                "Каждый выбранный аудиофайл откроется на отдельной дорожке",
                14.,
                DIM,
            ))
            .child(
                row()
                    .gap_3()
                    .mt_2()
                    .child(button(
                        cx,
                        "import",
                        Cmd::Open,
                        "folder-open",
                        "Выбрать аудио",
                        MINT,
                        true,
                    ))
                    .child(button(
                        cx,
                        "capture",
                        Cmd::Setup,
                        "mic",
                        "Записать звук",
                        PANEL,
                        true,
                    ))
                    .child(button(
                        cx,
                        "empty-track",
                        Cmd::AddTrack,
                        "plus",
                        "Пустая дорожка",
                        PANEL,
                        true,
                    )),
            )
    }
    fn edit_tools(&self, cx: &Context<Self>) -> Div {
        let recording = self.recorder.is_some();
        let ready = self.session.is_none();
        let p = &self.project;
        let rate = p.format.rate as f64;
        let cut = ready
            && p.tracks
                .get(self.selected)
                .is_some_and(|t| t.cut_at(self.cursor).is_some());
        let playing = self.player.is_some();
        row()
            .flex_none()
            .w_full()
            .h(px(60.))
            .bg(rgb(SURFACE))
            .border_y_1()
            .border_color(rgb(LINE))
            .px_5()
            .gap_2()
            .child(button(
                cx,
                "rewind",
                Cmd::Rewind,
                "skip-back",
                "",
                PANEL,
                ready && p.len() > 0,
            ))
            .child(button(
                cx,
                "play",
                Cmd::Play,
                if playing { "pause" } else { "play" },
                "",
                MINT,
                ready && p.len() > 0,
            ))
            .child(
                label(clock(self.playhead() as f64 / rate), 20., TEXT)
                    .font_family(MONO_FONT)
                    .ml_2(),
            )
            .child(
                label(
                    format!("/ {}", clock(self.audio_end() as f64 / rate)),
                    13.,
                    DIM,
                )
                .font_family(MONO_FONT),
            )
            .child(gap())
            .child(button(
                cx,
                "history",
                Cmd::History,
                "",
                "История",
                PANEL,
                ready,
            ))
            .child(button(
                cx,
                "undo",
                Cmd::Undo,
                "undo-2",
                "",
                PANEL,
                ready && !self.undo.is_empty(),
            ))
            .child(button(
                cx,
                "redo",
                Cmd::Redo,
                "redo-2",
                "",
                PANEL,
                ready && !self.redo.is_empty(),
            ))
            .child(div().mx_1().w_px().h(px(22.)).bg(rgb(LINE)))
            .child(button(
                cx,
                "left",
                Cmd::TrimLeft,
                "",
                "Срезать слева",
                PANEL,
                cut,
            ))
            .child(button(
                cx,
                "split",
                Cmd::Split,
                "scissors",
                if recording { "" } else { "Разделить" },
                PANEL,
                cut,
            ))
            .child(button(
                cx,
                "right",
                Cmd::TrimRight,
                "",
                "Срезать справа",
                PANEL,
                cut,
            ))
            .child(button(
                cx,
                "delete",
                Cmd::Remove,
                "trash",
                "",
                PANEL,
                if recording {
                    ready && self.effects.selection.is_some()
                } else {
                    !p.tracks.is_empty()
                },
            ))
    }
    pub(super) fn editor(&self, cx: &Context<Self>) -> Div {
        let p = &self.project;
        let has = !p.tracks.is_empty();
        let selected = p.tracks.get(self.selected);
        let clip = selected.and_then(|t| t.clips.get(self.clip));
        let bounds = selected
            .filter(|t| !t.clips.is_empty())
            .map(|t| t.move_bounds(self.clip));
        let solo = p.tracks.iter().any(|t| t.solo && !t.clips.is_empty());
        let rate = p.format.rate as f64;
        let tools = self.edit_tools(cx);
        let footer = row()
            .px_5()
            .gap_2()
            .h(px(64.))
            .flex_none()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .child(button(
                cx,
                "range-tool",
                Cmd::SelectRange,
                "",
                "Выделение",
                if self.effects.select_mode {
                    MINT
                } else {
                    PANEL
                },
                has,
            ))
            .child(label("Сдвиг", 13., DIM))
            .child(button(
                cx,
                "earlier",
                Cmd::Nudge(-1),
                "",
                "−0,1 с",
                PANEL,
                clip.zip(bounds).is_some_and(|(c, (min, _))| c.start > min),
            ))
            .child(button(
                cx,
                "later",
                Cmd::Nudge(1),
                "",
                "+0,1 с",
                PANEL,
                clip.zip(bounds).is_some_and(|(c, (_, max))| c.start < max),
            ))
            .child(
                label(
                    format!(
                        "Начало  {}",
                        clock(clip.map_or(0, |t| t.start) as f64 / rate)
                    ),
                    13.,
                    DIM,
                )
                .ml_2(),
            )
            .child(gap())
            .when(p.len() > 0, |e| {
                e.child(label(p.format.description(), 13., MINT))
            });
        let hint = if let Some(range) = &self.effects.selection {
            format!(
                "{} — {}   ·   Правая кнопка по выделению — звуковые эффекты",
                clock(range.start as f64 / rate),
                clock(range.end as f64 / rate)
            )
        } else if self.effects.select_mode {
            "Протяните по волне для выделения   ·   Двойной щелчок — выделить до разрывов".into()
        } else {
            "Ctrl + колесо — масштаб   ·   Shift + колесо — прокрутка   ·   Тяните за название для переноса дорожки"
                .into()
        };
        col()
            .size_full()
            .child(tools)
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .when(!has, |el| el.child(enter("empty-in", self.empty(cx), 50)))
            .when(has, |el| {
                el.child(self.ruler(cx))
                    .child(
                        col()
                            .id("tracks")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(
                                p.tracks
                                    .iter()
                                    .enumerate()
                                    .map(|(i, t)| self.lane(i, t, solo, cx)),
                            ),
                    )
                    .child(
                        row()
                            .gap_2()
                            .px_5()
                            .h(px(38.))
                            .flex_none()
                            .child(icon("move-horizontal", 15., DIM))
                            .child(label(hint, 12., DIM)),
                    )
            })
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::{View, frame_at, selection_range};

    #[test]
    fn recording_follows_without_changing_scale_or_paging() {
        let mut view = View {
            start: 0,
            span: 6000,
        };
        for head in 0..30_000 {
            let next = view.following(head, (head + head.div_ceil(9)).max(6000));
            assert_eq!(next.span, 6000);
            assert_eq!(next.start, head.saturating_sub(5400));
            assert!(next.start - view.start <= 1);
            view = next;
        }
    }

    #[test]
    fn empty_tail_is_seekable_but_not_part_of_an_edit() {
        let cursor = frame_at(500., 600., 288_000);
        assert_eq!(cursor, 240_000);
        let end = 192_000;
        assert_eq!(selection_range(cursor, cursor, end), None);
        assert_eq!(selection_range(cursor, cursor + 10, end), None);
        assert_eq!(selection_range(cursor, 96_000, end), Some(96_000..end));
        assert_eq!(selection_range(96_000, cursor, end), Some(96_000..end));
    }

    #[test]
    fn zoom_preserves_pointer_time_and_returns_to_full_view() {
        let full = View {
            start: 0,
            span: 1000,
        };
        let closer = full.zoom(1000, 0.75, 1.);
        assert_eq!(
            closer,
            View {
                start: 150,
                span: 800
            }
        );
        assert_eq!(closer.fraction(750), 0.75);
        assert_eq!(closer.zoom(1000, 0.75, -1.), full);
        assert_eq!(full.zoom(1000, 0., -1.), full);
        let tiny = View { start: 5, span: 1 };
        assert_eq!(tiny.zoom(10, 0.5, -1.).span, 2);
    }

    #[test]
    fn seeking_clamps_to_the_ruler_and_rounds_to_frames() {
        assert_eq!(frame_at(-5., 100., 1100), 0);
        assert_eq!(frame_at(50., 100., 1100), 550);
        assert_eq!(frame_at(50.5, 100., 1100), 556);
        assert_eq!(frame_at(105., 100., 1100), 1100);
    }
}
