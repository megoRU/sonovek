use super::*;
const LABEL: f32 = 246.;

#[derive(Clone, Copy)]
pub(super) enum Drag {
    Seek {
        resume: bool,
    },
    Clip {
        down: f32,
        start: usize,
        span: usize,
        moved: bool,
        resume: bool,
    },
}

fn waveform(
    track: Track,
    color: Rgba,
    span: usize,
    cursor: usize,
    selected: AnimationPhase,
    active_clip: usize,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut b = art::Brush { window, bounds };
            let w = bounds.size.width.as_f32();
            let h = bounds.size.height.as_f32();
            let x = |frame: usize| w * frame as f32 / span as f32;
            for i in 0..24 {
                let shade = if i % 4 == 0 { 0xffffff16 } else { 0xffffff08 };
                b.rect(i as f32 * w / 24., 0., 1., h, 0., rgba(shade));
            }
            let gain = 10f32.powf(track.gain_db as f32 / 20.);
            for (index, clip) in track.clips.iter().enumerate() {
                let left = x(clip.start);
                if left >= w {
                    break;
                }
                let width = (x(clip.len) - 1.).max(1.);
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
                for i in 0..bars {
                    let level = clip.peak(i * clip.len / bars, (i + 1) * clip.len / bars) * gain;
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
            }
            b.rect(x(cursor).min(w - 2.), 0., 1.5, h, 0., rgb(TEXT));
        },
    )
    .size_full()
}

fn frame_at(x: f32, width: f32, span: usize) -> usize {
    ((x / width.max(1.)).clamp(0., 1.) * span as f32).round() as usize
}

impl Studio {
    fn span(&self) -> usize {
        match self.dragging {
            Some(Drag::Clip { span, .. }) => span,
            _ => (self.project.len() * 11 / 10).max(1),
        }
    }

    fn seek(&mut self, position: Pixels) {
        let bounds = self.timeline.get();
        let x = (position - bounds.origin.x).as_f32();
        self.cursor = frame_at(x, bounds.size.width.as_f32(), self.span()).min(self.project.len());
        if let Some(i) = self.project.tracks[self.selected].clip_at(self.cursor) {
            self.clip = i;
        }
    }

    fn begin_drag(&mut self, position: Pixels, lane: Option<usize>, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.dialog.is_some() {
            return;
        }
        let bounds = self.timeline.get();
        let width = bounds.size.width.as_f32();
        let span = self.span();
        let x = (position - bounds.origin.x).as_f32();
        let on_cursor = (x - self.cursor as f32 * width / span as f32).abs() <= 6.;
        let resume = self.player.take().is_some();
        if let Some(i) = lane {
            self.select_track(i);
        }
        self.seek(position);
        self.dragging = Some(
            if lane.is_some()
                && !on_cursor
                && let Some(i) = self.project.tracks[self.selected].clip_at(self.cursor)
            {
                Drag::Clip {
                    down: position.as_f32(),
                    start: self.project.tracks[self.selected].clips[i].start,
                    span,
                    moved: false,
                    resume,
                }
            } else {
                Drag::Seek { resume }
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
            Drag::Seek { .. } => self.seek(e.position.x),
            Drag::Clip {
                down,
                start,
                span,
                moved,
                ..
            } => {
                let delta = e.position.x.as_f32() - down;
                let offset = delta * span as f32 / self.timeline.get().size.width.as_f32().max(1.);
                let target = start
                    .saturating_add_signed(offset.round() as isize)
                    .min(span - 1);
                if !moved {
                    let (min, max) = self.project.tracks[self.selected].move_bounds(self.clip);
                    if delta.abs() < 3. || target.clamp(min, max) == start {
                        return;
                    }
                    self.checkpoint();
                    self.dragging = Some(Drag::Clip {
                        down,
                        start,
                        span,
                        moved: true,
                        resume: false,
                    });
                }
                self.project.tracks[self.selected].move_clip(self.clip, target);
                self.cursor = self.cursor.min(self.project.len());
            }
        }
        cx.notify();
    }

    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.dragging.take() else {
            return;
        };
        let resume = match drag {
            Drag::Seek { resume } | Drag::Clip { resume, .. } => resume,
        };
        if resume && self.cursor < self.project.len() {
            self.play();
        }
        cx.notify();
    }

    fn release(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.dragging, Some(Drag::Seek { .. })) {
            self.seek(e.position.x);
        }
        self.finish_drag(cx);
    }
    fn ruler(&self, cx: &Context<Self>) -> Div {
        let span = self.span();
        let length = span as f64 / self.project.format.rate as f64;
        let timeline = self.timeline.clone();
        let cursor = self.cursor as f32 / span as f32;
        row()
            .h(px(38.))
            .flex_none()
            .bg(rgb(0x17181f))
            .child(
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
                                b.rect(cursor * w - 4., 29., 9., 8., 2., rgb(TEXT));
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children((0..6).map(|i| {
                        let time = clock(length * i as f64 / 6.);
                        label(
                            time[..if length < 60. { 8 } else { 5 }].to_owned(),
                            11.,
                            DIM,
                        )
                        .font_family("Consolas")
                        .flex_1()
                        .pl_1()
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, cx| {
                            s.begin_drag(e.position.x, None, cx);
                        }),
                    ),
                true,
                false,
                |el, hover, _| el.bg(hover.interpolate(rgb(0x17181f), rgb(PANEL))),
            ))
    }
    fn lane(&self, i: usize, t: &Track, solo: bool, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.selected == i;
        let color = COLORS[i % COLORS.len()];
        let muted = t.muted || (solo && !t.solo);
        let track = t.clone();
        let active_clip = self.clip;
        let cursor = self.cursor;
        let span = self.span();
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
                        cx.listener(move |s, _, w, cx| s.act(Cmd::Select(i), w, cx)),
                    ),
                true,
                false,
                |el, hover, _| el.bg(rgb(TEXT).opacity(0.055 * hover.0)).rounded_md(),
            ))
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
                    .child(
                        button(
                            cx,
                            ("less", i),
                            Cmd::Gain(i, -1),
                            "minus",
                            "",
                            PANEL,
                            t.gain_db > -60,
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
                            t.gain_db < 12,
                        )
                        .size(px(28.))
                        .px_0(),
                    ),
            );
        let lane = row()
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
                        s.begin_drag(e.position.x, Some(i), cx);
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
                            el.child(waveform(track, wave, span, cursor, active, active_clip))
                        },
                    ))
            },
        );
        let content =
            row()
                .relative()
                .flex_1()
                .h_full()
                .child(wave)
                .when(t.clips.is_empty(), |el| {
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
                                "Добавить WAV",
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
                });
        enter(("track-in", i), lane.child(content), 0)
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
                "Каждый выбранный WAV откроется на отдельной дорожке",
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
                        "Выбрать WAV",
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
    pub(super) fn editor(&self, cx: &Context<Self>) -> Div {
        let p = &self.project;
        let has = !p.tracks.is_empty();
        let playing = self.player.is_some();
        let selected = p.tracks.get(self.selected);
        let cut = selected.is_some_and(|t| t.cut_at(self.cursor).is_some());
        let clip = selected.and_then(|t| t.clips.get(self.clip));
        let bounds = selected
            .filter(|t| !t.clips.is_empty())
            .map(|t| t.move_bounds(self.clip));
        let solo = p.tracks.iter().any(|t| t.solo && !t.clips.is_empty());
        let rate = p.format.rate as f64;
        let tools = row()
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
                p.len() > 0,
            ))
            .child(button(
                cx,
                "play",
                Cmd::Play,
                if playing { "pause" } else { "play" },
                "",
                MINT,
                p.len() > 0,
            ))
            .child(
                label(clock(self.cursor as f64 / rate), 20., TEXT)
                    .font_family("Consolas")
                    .ml_2(),
            )
            .child(
                label(format!("/ {}", clock(p.len() as f64 / rate)), 13., DIM)
                    .font_family("Consolas"),
            )
            .child(gap())
            .child(button(
                cx,
                "undo",
                Cmd::Undo,
                "undo-2",
                "",
                PANEL,
                !self.undo.is_empty(),
            ))
            .child(button(
                cx,
                "redo",
                Cmd::Redo,
                "redo-2",
                "",
                PANEL,
                !self.redo.is_empty(),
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
                "Разделить",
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
            .child(button(cx, "delete", Cmd::Remove, "trash", "", PANEL, has));
        let footer = row()
            .px_5()
            .gap_2()
            .h(px(64.))
            .flex_none()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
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
        let hint = "Тяните курсор по шкале или за линию   ·   Тяните волну для сдвига   ·   S — разделить   ·   Пробел — воспроизведение";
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
    use super::frame_at;

    #[test]
    fn seeking_clamps_to_the_ruler_and_rounds_to_frames() {
        assert_eq!(frame_at(-5., 100., 1100), 0);
        assert_eq!(frame_at(50., 100., 1100), 550);
        assert_eq!(frame_at(50.5, 100., 1100), 556);
        assert_eq!(frame_at(105., 100., 1100), 1100);
    }
}
