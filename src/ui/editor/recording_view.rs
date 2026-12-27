use super::*;
use crate::ui::recorder::LiveWave;

struct Wave {
    track: Track,
    live: LiveWave,
    start: usize,
    selection: Option<std::ops::Range<usize>>,
    view: View,
    overview: Option<View>,
}

impl Wave {
    fn draw(self) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let mut b = art::Brush { window, bounds };
                let w = bounds.size.width.as_f32();
                let h = bounds.size.height.as_f32();
                let view = self.view;
                let x = |frame| view.fraction(frame) * w;
                let cursor = self.start + self.live.frames;
                let compact = self.overview.is_some();
                let gain = 10f32.powf(self.track.gain_db as f32 / 20.);
                if !compact {
                    for i in 0..24 {
                        b.rect(
                            w * i as f32 / 24.,
                            0.,
                            1.,
                            h,
                            0.,
                            rgba(if i % 4 == 0 { 0xffffff18 } else { 0xffffff08 }),
                        );
                    }
                    for i in 1..8 {
                        b.rect(0., h * i as f32 / 8., w, 1., 0., rgba(0xffffff0e));
                    }
                }
                b.rect(0., h / 2., w, 1., 0., rgb(MINT).opacity(0.35));
                // Paint one peak per logical pixel. While recording, hide the old
                // signal only inside the live take, keeping both neighbours visible.
                for clip in &self.track.clips {
                    let left = clip.start.max(view.start);
                    let right = clip.end().min(view.start + view.span);
                    if right <= left {
                        continue;
                    }
                    if !compact && clip.start >= view.start {
                        b.rect(x(clip.start), 0., 1., h, 0., rgb(MINT).opacity(0.22));
                    }
                    for i in x(left).floor() as usize..x(right).ceil() as usize {
                        let first =
                            (view.start + frame_at(i as f32, w, view.span)).clamp(left, right - 1);
                        let last = (view.start + frame_at((i + 1) as f32, w, view.span))
                            .clamp(first + 1, right);
                        if (self.start..cursor).contains(&first) {
                            continue;
                        }
                        let local = first - clip.start;
                        let level =
                            clip.peak(local, last - clip.start) * clip.fade_gain(local) * gain;
                        draw_bar(&mut b, i as f32, 1., h, level);
                    }
                    if !compact && self.live.frames == 0 {
                        draw_fades(&mut b, clip, view, rgb(MINT));
                    }
                }
                if self.live.frames > 0 {
                    let left = x(self.start);
                    let width = x(cursor) - left;
                    b.rect(left, 0., width, h, 0., rgb(ROSE).opacity(0.06));
                    let step = width / self.live.peaks.len() as f32;
                    for (i, &peak) in self.live.peaks.iter().enumerate() {
                        let at = left + i as f32 * step;
                        if at < w && at + step >= 0. {
                            draw_bar(&mut b, at, step.max(1.), h, peak * gain);
                        }
                    }
                }
                if let Some(range) = &self.selection {
                    let left = x(range.start);
                    let right = x(range.end);
                    b.rect(
                        left,
                        0.,
                        (right - left).max(1.),
                        h,
                        0.,
                        rgb(MINT).opacity(0.2),
                    );
                    for edge in [left, right] {
                        b.rect(edge, 0., 1.5, h, 0., rgb(MINT));
                    }
                }
                if let Some(visible) = self.overview
                    && visible.span < view.span
                {
                    let left = x(visible.start);
                    let right = x(visible.start + visible.span);
                    b.rect(0., 0., left, h, 0., rgb(BG).opacity(0.6));
                    b.rect(right, 0., w - right, h, 0., rgb(BG).opacity(0.6));
                    b.rect(left, 0., right - left, h, 0., rgb(TEXT).opacity(0.1));
                    for edge in [left, right] {
                        b.rect(edge, 0., 1., h, 0., rgb(TEXT));
                    }
                }
                if (view.start..=view.start + view.span).contains(&cursor) {
                    b.rect(x(cursor).min(w - 2.), 0., 1.5, h, 0., rgb(ROSE));
                }
            },
        )
        .size_full()
    }
}

fn draw_bar(b: &mut art::Brush, x: f32, width: f32, h: f32, level: f32) {
    let height = (level.min(1.) * h).max(1.);
    b.rect(
        x,
        (h - height) / 2.,
        width,
        height,
        0.,
        rgb(if level >= 1. { ROSE } else { MINT }),
    );
}

impl Studio {
    fn recording_wave(&self, overview: bool) -> Wave {
        let view = self.view_range();
        Wave {
            track: self.project.tracks[0].clone(),
            live: self.recorder.as_ref().unwrap().live.clone(),
            start: self
                .recorder
                .as_ref()
                .unwrap()
                .pending_take
                .map_or(self.cursor, |(start, _)| start),
            selection: self.effects.selection.clone(),
            view: if overview {
                View {
                    start: 0,
                    span: self.full_span(),
                }
            } else {
                view
            },
            overview: overview.then_some(view),
        }
    }

    fn recording_transport(&self, cx: &Context<Self>) -> Div {
        let active = self.session.is_some();
        let playing = self.player.is_some();
        let live = &self.recorder.as_ref().unwrap().live;
        let level = live.level;
        let (state, color) = if active && live.frames == 0 {
            ("Подключение…", DIM)
        } else if active && self.playhead() < self.project.len() {
            ("Перезапись", ROSE)
        } else if active {
            ("Идёт запись", ROSE)
        } else if playing {
            ("Воспроизведение", MINT)
        } else if self.cursor < self.project.len() {
            ("Запись поверх", ROSE)
        } else {
            ("Пауза", DIM)
        };
        let meter = row().gap(px(2.)).children((0..32).map(|i| {
            let db = -60. + 60. * (i + 1) as f32 / 32.;
            let color = if level < 10f32.powf(db / 20.) {
                LINE
            } else if db > -3. {
                ROSE
            } else if db > -12. {
                0xf6ca7c
            } else {
                MINT
            };
            div().w(px(4.)).h(px(16.)).rounded(px(1.)).bg(rgb(color))
        }));
        row()
            .h(px(70.))
            .flex_none()
            .px_5()
            .gap_3()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .child(div().size(px(9.)).rounded_full().bg(rgb(color)))
            .child(bold(state, 14., color).w(px(130.)))
            .child(meter)
            .child(
                label(
                    if level > 0. {
                        format!("{:.1} дБ", 20. * level.log10())
                    } else {
                        "−∞ дБ".into()
                    },
                    12.,
                    DIM,
                )
                .font_family(MONO_FONT),
            )
            .child(gap())
            .child(button(
                cx,
                "discard",
                Cmd::CancelRecording,
                "x",
                "Отменить",
                PANEL,
                true,
            ))
            .child(
                button(
                    cx,
                    "capture",
                    Cmd::Pause,
                    if active { "pause" } else { "mic" },
                    if active {
                        "Пауза"
                    } else {
                        "Записать"
                    },
                    ROSE,
                    true,
                )
                .w(px(132.))
                .h(px(40.)),
            )
            .child(button(cx, "finish", Cmd::Stop, "square", "Завершить", MINT, true).h(px(40.)))
    }

    pub(in crate::ui) fn recording(&self, cx: &Context<Self>) -> Div {
        let active = self.session.is_some();
        let track = &self.project.tracks[0];
        let rate = self.format.rate as f64;
        let hint = if active {
            "Щелчок по волне — пауза и монтаж   ·   Пробел — пауза   ·   Enter — завершить"
                .to_string()
        } else if let Some(range) = &self.effects.selection {
            format!(
                "{} — {}   ·   {}   ·   Delete — удалить   ·   ПКМ — эффекты",
                clock(range.start as f64 / rate),
                clock(range.end as f64 / rate),
                clock(range.len() as f64 / rate)
            )
        } else {
            "Щелчок — начало записи   ·   Протяните для выделения   ·   Ctrl + колесо — масштаб"
                .into()
        };
        let wave = div()
            .id("recording-wave")
            .relative()
            .flex_1()
            .h_full()
            .bg(rgb(0x14171e))
            .overflow_hidden()
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e, _, cx| s.begin_drag(e, Some(0), cx)),
            )
            .child(self.recording_wave(false).draw());
        let overview = div()
            .id("overview")
            .h(px(40.))
            .flex_none()
            .w_full()
            .bg(rgb(BG))
            .overflow_hidden()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &MouseDownEvent, _, cx| {
                    if s.dialog.is_some() || s.busy.is_some() {
                        return;
                    }
                    s.pause_for_edit();
                    let bounds = s.timeline.get();
                    let full = s.full_span();
                    let frame = frame_at(
                        (e.position.x - bounds.left()).as_f32(),
                        bounds.size.width.as_f32(),
                        full,
                    );
                    s.player = None;
                    s.effects.selection = None;
                    s.cursor = frame.min(s.seek_limit());
                    s.clip = s.project.tracks[0].clip_at(s.cursor).unwrap_or(0);
                    if let Some(view) = &mut s.zoom {
                        view.start = s
                            .cursor
                            .saturating_sub(view.span / 2)
                            .min(full.saturating_sub(view.span));
                    }
                    cx.notify();
                }),
            )
            .child(self.recording_wave(true).draw());
        let scale = col()
            .w(px(42.))
            .flex_none()
            .h_full()
            .bg(rgb(SURFACE))
            .children(
                ["0", "−2.5", "−6", "−12", "−∞", "−12", "−6", "−2.5", "0"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, db)| {
                        label(db, 10., DIM)
                            .font_family(MONO_FONT)
                            .absolute()
                            .left_2()
                            .top(relative(i as f32 / 8.))
                            .mt(px(if i == 0 {
                                0.
                            } else if i == 8 {
                                -16.
                            } else {
                                -8.
                            }))
                    }),
            )
            .relative();
        col()
            .size_full()
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .child(self.edit_tools(cx))
            .child(
                row()
                    .h(px(46.))
                    .flex_none()
                    .px_5()
                    .gap_3()
                    .child(icon("mic", 16., ROSE))
                    .child(
                        bold(track.name.clone(), 14., TEXT)
                            .max_w(px(220.))
                            .truncate(),
                    )
                    .child(
                        label(self.inputs[self.input].name.clone(), 13., DIM)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .when(self.raw, |el| el.child(bold("RAW", 12., MINT)))
                    .child(label(self.format.description(), 12., MINT))
                    .child(div().w_px().h(px(20.)).bg(rgb(LINE)))
                    .child(self.gain_controls(0, cx)),
            )
            .child(
                col()
                    .mx_5()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(12.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(SURFACE))
                    .child(col().mr(px(42.)).child(overview).child(self.ruler(cx)))
                    .child(
                        row()
                            .flex_1()
                            .min_h_0()
                            .on_scroll(cx.listener(Self::scroll_timeline))
                            .child(self.wave_content(0, wave, cx))
                            .child(scale),
                    ),
            )
            .child(
                row()
                    .h(px(50.))
                    .flex_none()
                    .px_5()
                    .gap_2()
                    .child(label(hint, 12., DIM))
                    .child(gap())
                    .child(
                        button(
                            cx,
                            "all",
                            Cmd::SelectAll,
                            "",
                            "Выделить всё",
                            PANEL,
                            !active && !track.clips.is_empty(),
                        )
                        .h(px(30.)),
                    )
                    .child(
                        button(
                            cx,
                            "effects",
                            Cmd::Effects,
                            "audio-lines",
                            "Эффекты",
                            PANEL,
                            !active && self.effects.selection.is_some(),
                        )
                        .h(px(30.)),
                    ),
            )
            .child(self.recording_transport(cx))
    }
}
