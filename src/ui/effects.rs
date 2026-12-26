use super::*;
use crate::audio::{Compressor, Equalizer, Limiter, NoiseProfile, NoiseSettings};
use std::{
    ops::{Range, RangeInclusive},
    sync::{Arc, atomic::AtomicBool},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Preview {
    Original,
    Reduced,
    Residue,
}

#[derive(Clone, Copy)]
pub(super) enum Effect {
    Noise(NoiseSettings),
    Equalizer(Equalizer),
    Compressor(Compressor),
    Limiter(Limiter),
}

impl Effect {
    fn title(self) -> &'static str {
        match self {
            Self::Noise(_) => "Шумоподавление",
            Self::Equalizer(_) => "Эквалайзер",
            Self::Compressor(_) => "Компрессор",
            Self::Limiter(_) => "Лимитер",
        }
    }
}

#[derive(Default)]
pub(super) struct EffectState {
    pub selection: Option<Range<usize>>,
    pub select_mode: bool,
    pub menu: Option<Point<Pixels>>,
    pub preview: Option<Preview>,
    profile: Option<NoiseProfile>,
    noise: NoiseSettings,
    equalizer: Equalizer,
    // Keep the original band active when the pointer crosses into another band.
    eq_drag: Option<(usize, Bounds<Pixels>)>,
    compressor: Compressor,
    limiter: Limiter,
    rendered: Option<Track>,
    cancel: Option<Arc<AtomicBool>>,
}

impl Studio {
    fn has_noise_profile(&self) -> bool {
        self.effects
            .profile
            .as_ref()
            .is_some_and(|p| p.rate == self.project.format.rate)
    }

    pub(super) fn effect_menu(&self, position: Point<Pixels>, cx: &Context<Self>) -> Div {
        let close = || {
            cx.listener(|s, _: &MouseDownEvent, _, cx| {
                s.effects.menu = None;
                cx.stop_propagation();
                cx.notify();
            })
        };
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, close())
                    .on_mouse_down(MouseButton::Right, close()),
            )
            .child(
                col()
                    .absolute()
                    .left(position.x)
                    .top(position.y)
                    .w(px(248.))
                    .p_2()
                    .gap_1()
                    .occlude()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(LINE))
                    .rounded_lg()
                    .child(button(
                        cx,
                        "capture-noise",
                        Cmd::CaptureNoise,
                        "",
                        "Сохранить образец шума",
                        PANEL,
                        true,
                    ))
                    .child(button(
                        cx,
                        "reduce-noise",
                        Cmd::OpenEffect(Effect::Noise(self.effects.noise)),
                        "",
                        "Шумоподавление…",
                        PANEL,
                        self.has_noise_profile(),
                    ))
                    .child(button(
                        cx,
                        "equalizer",
                        Cmd::OpenEffect(Effect::Equalizer(self.effects.equalizer)),
                        "",
                        "Эквалайзер…",
                        PANEL,
                        true,
                    ))
                    .child(button(
                        cx,
                        "compressor",
                        Cmd::OpenEffect(Effect::Compressor(self.effects.compressor)),
                        "",
                        "Компрессор…",
                        PANEL,
                        true,
                    ))
                    .child(button(
                        cx,
                        "limiter",
                        Cmd::OpenEffect(Effect::Limiter(self.effects.limiter)),
                        "",
                        "Лимитер…",
                        PANEL,
                        true,
                    )),
            )
    }

    pub(super) fn capture_noise(&mut self, cx: &mut Context<Self>) {
        let Some(range) = self.effects.selection.clone() else {
            return;
        };
        let track = self.project.tracks[self.selected].clone();
        let rate = self.project.format.rate;
        self.player = None;
        self.busy = Some("Анализ образца шума…");
        let task = cx
            .background_executor()
            .spawn(async move { NoiseProfile::capture(&track, range, rate) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                match result {
                    Ok(profile) => {
                        s.effects.profile = Some(profile);
                        s.note = Some((
                            "Образец шума сохранён. Выделите участок для обработки.".into(),
                            false,
                        ));
                    }
                    Err(e) => s.error(dialog::message(&e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close_effect(&mut self) {
        self.effects.eq_drag = None;
        if let Some(cancel) = self.effects.cancel.take() {
            cancel.store(true, Relaxed);
        }
        self.player = None;
        self.effects.preview = None;
        self.effects.rendered = None;
        self.dialog = None;
        self.note = None;
    }

    pub(super) fn handle_effect(&mut self, effect: Effect, cmd: Cmd, cx: &mut Context<Self>) {
        if matches!(cmd, Cmd::Dismiss) {
            self.close_effect();
            cx.notify();
            return;
        }
        if self.busy.is_some() {
            return;
        }
        let Some(range) = self.effects.selection.clone() else {
            return;
        };
        self.note = None;
        match cmd {
            Cmd::SetEffect(updated) => {
                match updated {
                    Effect::Noise(settings) => self.effects.noise = settings,
                    Effect::Equalizer(settings) => self.effects.equalizer = settings,
                    Effect::Compressor(settings) => self.effects.compressor = settings,
                    Effect::Limiter(settings) => self.effects.limiter = settings,
                }
                self.dialog = Some(Dialog::Effect(updated));
                self.player = None;
                self.effects.preview = None;
                self.effects.rendered = None;
            }
            Cmd::PreviewEffect(mode) if self.effects.preview == Some(mode) => {
                self.player = None;
                self.effects.preview = None;
            }
            Cmd::PreviewEffect(Preview::Original) => self.audition(Preview::Original, range),
            Cmd::PreviewEffect(_) | Cmd::Confirm => {
                self.player = None;
                self.effects.preview = None;
                if self.effects.rendered.is_some() {
                    self.use_rendered(effect, cmd, range);
                } else {
                    let profile = self.effects.profile.clone();
                    let rate = self.project.format.rate;
                    let track = self.project.tracks[self.selected].clone();
                    let target = range.clone();
                    let cancel = Arc::new(AtomicBool::new(false));
                    self.effects.cancel = Some(cancel.clone());
                    self.busy = Some("Обработка выделенного участка…");
                    let task = cx.background_executor().spawn(async move {
                        match effect {
                            Effect::Noise(settings) => {
                                let profile =
                                    profile.filter(|p| p.rate == rate).ok_or_else(|| {
                                        anyhow::anyhow!("Сначала сохраните образец шума")
                                    })?;
                                profile.reduce(track, target, settings, &cancel)
                            }
                            Effect::Compressor(settings) => {
                                settings.apply(track, target, rate, &cancel)
                            }
                            Effect::Equalizer(settings) => {
                                settings.apply(track, target, rate, &cancel)
                            }
                            Effect::Limiter(settings) => {
                                settings.apply(track, target, rate, &cancel)
                            }
                        }
                    });
                    cx.spawn(async move |this, cx| {
                        let result = task.await;
                        let _ = this.update(cx, |s, cx| {
                            s.busy = None;
                            if s.effects.cancel.take().is_some() {
                                match result {
                                    Ok(track) => {
                                        s.effects.rendered = Some(track);
                                        s.use_rendered(effect, cmd, range);
                                    }
                                    Err(e) => s.error(dialog::message(&e)),
                                }
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn audition(&mut self, mode: Preview, range: Range<usize>) {
        self.player = None;
        self.effects.preview = None;
        let original = &self.project.tracks[self.selected];
        let (track, subtract) = match (mode, self.effects.rendered.as_ref()) {
            (Preview::Original, _) => (original, None),
            (Preview::Reduced, Some(wet)) => (wet, None),
            (Preview::Residue, Some(wet)) => (wet, Some(original)),
            _ => return,
        };
        match Playback::preview(track, subtract, self.project.format.rate, range) {
            Ok(player) => {
                self.player = Some(player);
                self.effects.preview = Some(mode);
            }
            Err(e) => self.error(dialog::message(&e)),
        }
    }

    fn use_rendered(&mut self, effect: Effect, cmd: Cmd, range: Range<usize>) {
        if matches!(cmd, Cmd::Confirm) {
            if let Some(track) = self.effects.rendered.take() {
                self.remember_edit(effect.title());
                self.project.tracks[self.selected] = track;
                self.close_effect();
                self.note = Some((
                    format!("К выделению применён эффект «{}»", effect.title()),
                    false,
                ));
            }
        } else if let Cmd::PreviewEffect(mode) = cmd {
            self.audition(mode, range);
        }
    }

    fn parameter(
        &self,
        cx: &Context<Self>,
        name: &'static str,
        value: String,
        current: i32,
        bounds: RangeInclusive<i32>,
        change: impl Fn(i32) -> Effect,
    ) -> Div {
        let step = |icon: &'static str, next: i32| {
            let enabled = self.busy.is_none() && bounds.contains(&next);
            button(
                cx,
                SharedString::from(format!("{name}-{icon}")),
                Cmd::SetEffect(change(if enabled { next } else { current })),
                icon,
                "",
                PANEL,
                enabled,
            )
        };
        row()
            .gap_2()
            .child(label(name, 14., TEXT))
            .child(gap())
            .child(step("minus", current - 1))
            .child(bold(value, 15., TEXT).w(px(84.)).text_center())
            .child(step("plus", current + 1))
    }

    fn move_eq_slider(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let Some((band, bounds)) = self.effects.eq_drag else {
            return;
        };
        let Some(Dialog::Effect(Effect::Equalizer(mut eq))) = self.dialog else {
            return;
        };
        let height = (bounds.size.height.as_f32() - 12.).max(1.);
        let position = (((y - bounds.origin.y).as_f32() - 6.) / height).clamp(0., 1.);
        let gain = ((1. - 2. * position) * f32::from(Equalizer::LIMIT_DB)).round() as i8;
        if eq.gains_db[band] != gain {
            eq.gains_db[band] = gain;
            let effect = Effect::Equalizer(eq);
            self.handle_effect(effect, Cmd::SetEffect(effect), cx);
        }
    }

    fn equalizer_controls(&self, eq: Equalizer, cx: &Context<Self>) -> Div {
        let mut controls = row().gap_2();
        for (band, hz) in Equalizer::FREQUENCIES.into_iter().enumerate() {
            let gain = eq.gains_db[band];
            let available = hz * 2 < self.project.format.rate;
            let bounds = Rc::new(Cell::new(Bounds::default()));
            let layout = bounds.clone();
            let rail = div()
                .id(("eq-band", band))
                .w_full()
                .h(px(144.))
                .when(available && self.busy.is_none(), |el| {
                    el.cursor_row_resize().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                            s.effects.eq_drag = Some((band, bounds.get()));
                            s.move_eq_slider(e.position.y, cx);
                        }),
                    )
                })
                .child(
                    canvas(
                        move |b, _, _| layout.set(b),
                        move |bounds, _, window, _| {
                            let mut brush = art::Brush { window, bounds };
                            let x = bounds.size.width.as_f32() / 2.;
                            let height = bounds.size.height.as_f32() - 12.;
                            let center = 6. + height / 2.;
                            let y = center
                                - height * 0.5 * f32::from(gain) / f32::from(Equalizer::LIMIT_DB);
                            brush.rect(x - 2., 6., 4., height, 2., rgb(LINE));
                            brush.rect(x - 12., center - 0.5, 24., 1., 0., rgb(DIM));
                            brush.rect(
                                x - 2.,
                                y.min(center),
                                4.,
                                (y - center).abs(),
                                2.,
                                rgb(MINT),
                            );
                            brush.rect(
                                x - 10.,
                                y - 5.,
                                20.,
                                10.,
                                5.,
                                rgb(if available { MINT } else { DIM }),
                            );
                        },
                    )
                    .size_full(),
                );
            let frequency = if hz < 1000 {
                format!("{hz} Гц")
            } else {
                format!("{} кГц", hz / 1000)
            };
            controls = controls.child(
                col()
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .child(label(frequency, 14., DIM))
                    .child(rail)
                    .child(bold(
                        if available {
                            format!("{gain:+} дБ")
                        } else {
                            "—".into()
                        },
                        14.,
                        TEXT,
                    )),
            );
        }
        controls
    }

    fn effect_controls(&self, effect: Effect, cx: &Context<Self>) -> Div {
        let controls = col().gap_3();
        match effect {
            Effect::Equalizer(eq) => self.equalizer_controls(eq, cx),
            Effect::Noise(s) => controls
                .child(self.parameter(
                    cx,
                    "Сила подавления",
                    format!("{} дБ", s.depth_db),
                    s.depth_db.into(),
                    0..=48,
                    |v| {
                        Effect::Noise(NoiseSettings {
                            depth_db: v as u8,
                            ..s
                        })
                    },
                ))
                .child(self.parameter(
                    cx,
                    "Чувствительность",
                    format!("{:.1}", s.sensitivity),
                    (s.sensitivity * 2.) as i32,
                    0..=48,
                    |v| {
                        Effect::Noise(NoiseSettings {
                            sensitivity: v as f32 / 2.,
                            ..s
                        })
                    },
                ))
                .child(self.parameter(
                    cx,
                    "Сглаживание по частоте, полос",
                    s.smoothing.to_string(),
                    s.smoothing.into(),
                    0..=12,
                    |v| {
                        Effect::Noise(NoiseSettings {
                            smoothing: v as u8,
                            ..s
                        })
                    },
                )),
            Effect::Compressor(s) => controls
                .child(self.parameter(
                    cx,
                    "Порог",
                    format!("{} дБ", s.threshold_db),
                    s.threshold_db,
                    -60..=0,
                    |v| {
                        Effect::Compressor(Compressor {
                            threshold_db: v,
                            ..s
                        })
                    },
                ))
                .child(self.parameter(
                    cx,
                    "Степень сжатия",
                    format!("{:.1} : 1", s.ratio),
                    (s.ratio * 2.) as i32,
                    2..=40,
                    |v| {
                        Effect::Compressor(Compressor {
                            ratio: v as f32 / 2.,
                            ..s
                        })
                    },
                ))
                .child(self.parameter(
                    cx,
                    "Атака",
                    format!("{} мс", s.attack_ms),
                    s.attack_ms,
                    1..=100,
                    |v| Effect::Compressor(Compressor { attack_ms: v, ..s }),
                ))
                .child(self.parameter(
                    cx,
                    "Восстановление",
                    format!("{} мс", s.release_ms),
                    s.release_ms / 10,
                    1..=100,
                    |v| {
                        Effect::Compressor(Compressor {
                            release_ms: v * 10,
                            ..s
                        })
                    },
                ))
                .child(self.parameter(
                    cx,
                    "Выходное усиление",
                    format!("{:+} дБ", s.makeup_db),
                    s.makeup_db,
                    -12..=24,
                    |v| Effect::Compressor(Compressor { makeup_db: v, ..s }),
                )),
            Effect::Limiter(s) => controls
                .child(self.parameter(
                    cx,
                    "Входное усиление",
                    format!("{:+} дБ", s.input_db),
                    s.input_db,
                    -12..=24,
                    |v| Effect::Limiter(Limiter { input_db: v, ..s }),
                ))
                .child(self.parameter(
                    cx,
                    "Предел пиков",
                    format!("{:.1} дБ", s.ceiling_db),
                    (s.ceiling_db * 2.) as i32,
                    -48..=0,
                    |v| {
                        Effect::Limiter(Limiter {
                            ceiling_db: v as f32 / 2.,
                            ..s
                        })
                    },
                ))
                .child(self.parameter(
                    cx,
                    "Упреждение",
                    format!("{} мс", s.lookahead_ms),
                    s.lookahead_ms,
                    1..=20,
                    |v| {
                        Effect::Limiter(Limiter {
                            lookahead_ms: v,
                            ..s
                        })
                    },
                ))
                .child(self.parameter(
                    cx,
                    "Восстановление",
                    format!("{} мс", s.release_ms),
                    s.release_ms / 10,
                    1..=100,
                    |v| {
                        Effect::Limiter(Limiter {
                            release_ms: v * 10,
                            ..s
                        })
                    },
                )),
        }
    }

    pub(super) fn effect_dialog(&self, effect: Effect, cx: &Context<Self>) -> Div {
        let ready = self.busy.is_none();
        let enabled = match effect {
            Effect::Equalizer(eq) => Equalizer::FREQUENCIES
                .into_iter()
                .zip(eq.gains_db)
                .any(|(hz, db)| hz * 2 < self.project.format.rate && db != 0),
            Effect::Noise(s) => s.depth_db > 0 && s.sensitivity > 0.,
            Effect::Compressor(s) => s.ratio > 1. || s.makeup_db != 0,
            Effect::Limiter(_) => true,
        };
        let rate = self.project.format.rate as f64;
        let mut panel = col()
            .w(px(512.))
            .p_6()
            .gap_4()
            .rounded(px(18.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(LINE))
            .child(bold(effect.title(), 20., TEXT));
        if let Some(range) = &self.effects.selection {
            panel = panel.child(label(
                format!(
                    "{}   ·   {} — {}",
                    self.project.tracks[self.selected].name,
                    clock(range.start as f64 / rate),
                    clock(range.end as f64 / rate)
                ),
                13.,
                DIM,
            ));
        }
        let preview = |mode, id: &'static str, caption| {
            let active = self.effects.preview == Some(mode);
            button(
                cx,
                id,
                Cmd::PreviewEffect(mode),
                if active { "pause" } else { "play" },
                if active {
                    "Остановить"
                } else {
                    caption
                },
                if active { MINT } else { PANEL },
                ready,
            )
        };
        panel = panel
            .child(self.effect_controls(effect, cx))
            .child(
                row()
                    .gap_2()
                    .child(preview(Preview::Original, "dry", "Оригинал"))
                    .child(preview(Preview::Reduced, "wet", "С обработкой"))
                    .when(matches!(effect, Effect::Noise(_)), |el| {
                        el.child(preview(Preview::Residue, "residue", "Только шум"))
                    }),
            )
            .when_some(self.busy, |el, msg| el.child(label(msg, 13., DIM)))
            .when_some(self.note.as_ref(), |el, (msg, _)| {
                el.child(label(msg.clone(), 13., ROSE))
            })
            .child(
                row()
                    .justify_end()
                    .gap_2()
                    .child(button(
                        cx,
                        "cancel-effect",
                        Cmd::Dismiss,
                        "",
                        "Отмена",
                        PANEL,
                        true,
                    ))
                    .child(button(
                        cx,
                        "apply-effect",
                        Cmd::Confirm,
                        "",
                        "Применить",
                        MINT,
                        ready && enabled,
                    )),
            );
        row()
            .absolute()
            .inset_0()
            .occlude()
            .justify_center()
            .bg(rgba(0x05060bb8))
            .when(matches!(effect, Effect::Equalizer(_)), |el| {
                el.on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                    if e.pressed_button == Some(MouseButton::Left) {
                        s.move_eq_slider(e.position.y, cx);
                    } else {
                        s.effects.eq_drag = None;
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|s, _, _, _| s.effects.eq_drag = None),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|s, _, _, _| s.effects.eq_drag = None),
                )
            })
            .child(panel)
    }
}
