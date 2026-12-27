use super::*;

const W: f32 = 696.;
const H: f32 = 180.;
const NAMES: [&str; 9] = ["HP", "L", "1", "2", "3", "4", "5", "H", "LP"];

#[derive(Clone, Copy)]
enum Target {
    Master,
    Point(usize),
    Frequency(usize),
    Gain(usize),
    Q(usize),
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    target: Target,
    start: Point<Pixels>,
    initial: Equalizer,
}

#[derive(Clone, Copy)]
struct Plot {
    max: f32,
    limit: f32,
}

impl Plot {
    fn x(self, hz: u16) -> f32 {
        W * (f32::from(hz).min(self.max) / 20.).ln() / (self.max / 20.).ln()
    }
    fn y(self, db: f32) -> f32 {
        H * 0.5 * (1. - (db / self.limit).clamp(-1., 1.))
    }
    fn node(self, eq: &Equalizer, i: usize) -> (f32, f32) {
        let b = eq.bands[i];
        (
            self.x(b.hz),
            self.y(if matches!(i, 0 | 8) {
                0.
            } else {
                f32::from(b.db)
            }),
        )
    }
}

impl Studio {
    fn eq_plot(&self) -> Plot {
        Plot {
            max: f32::from(Equalizer::max_hz(self.project.format.rate)).max(21.),
            limit: if self.effects.eq_wide { 48. } else { 15. },
        }
    }

    fn set_eq(&mut self, eq: Equalizer, cx: &mut Context<Self>) {
        if matches!(self.dialog,Some(Dialog::Effect(Effect::Equalizer(old))) if old!=eq) {
            let effect = Effect::Equalizer(eq);
            self.handle_effect(effect, Cmd::SetEffect(effect), cx);
        }
    }

    pub(super) fn move_eq_slider(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(Drag {
            target,
            start,
            initial: mut eq,
        }) = self.effects.eq_drag
        else {
            return;
        };
        let plot = self.eq_plot();
        let dx = (pos.x - start.x).as_f32();
        let dy = (start.y - pos.y).as_f32();
        let db = |v: i8| {
            (f32::from(v) + dy * plot.limit * 2. / H)
                .round()
                .clamp(-48., 48.) as i8
        };
        match target {
            Target::Master => eq.master = db(eq.master),
            Target::Point(i) | Target::Frequency(i) | Target::Gain(i) | Target::Q(i) => {
                let b = &mut eq.bands[i];
                if matches!(target, Target::Point(_) | Target::Frequency(_)) {
                    let delta = if matches!(target, Target::Point(_)) {
                        dx
                    } else {
                        dy * 2.
                    };
                    b.hz = (f32::from(b.hz).min(plot.max) * (plot.max / 20.).powf(delta / W))
                        .round()
                        .clamp(20., plot.max) as u16;
                }
                if matches!(target, Target::Point(_) | Target::Gain(_)) && !matches!(i, 0 | 8) {
                    b.db = db(b.db);
                }
                if matches!(target, Target::Q(_)) {
                    let direction = if self.effects.eq_width { -1. } else { 1. };
                    b.q10 = (f32::from(b.q10) + direction * dy / 2.)
                        .round()
                        .clamp(1., 200.) as u8;
                }
            }
        }
        self.set_eq(eq, cx);
    }

    fn eq_graph(&self, eq: Equalizer, cx: &Context<Self>) -> Div {
        let plot = self.eq_plot();
        let rate = self.project.format.rate;
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let layout = bounds.clone();
        let mut graph = div()
            .relative()
            .w(px(W + 72.))
            .h(px(H + 42.))
            .rounded(px(9.))
            .bg(rgb(BG))
            .when(self.busy.is_none(), |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, e: &MouseDownEvent, _, _| {
                        let p = e.position - bounds.get().origin;
                        let x = p.x.as_f32() - 36.;
                        let y = p.y.as_f32() - 10.;
                        let mut best = 14. * 14.;
                        for (i, b) in eq.bands.iter().enumerate() {
                            if !b.enabled {
                                continue;
                            }
                            let (u, v) = plot.node(&eq, i);
                            let d = (u - x).powi(2) + (v - y).powi(2);
                            if d <= best {
                                best = d;
                                s.effects.eq_drag = Some(Drag {
                                    target: Target::Point(i),
                                    start: e.position,
                                    initial: eq,
                                });
                            }
                        }
                    }),
                )
            })
            .child(
                canvas(
                    move |b, _, _| layout.set(b),
                    move |bounds, _, window, _| {
                        let mut brush = art::Brush { window, bounds };
                        for base in [10, 100, 1000, 10000] {
                            for n in 1..10 {
                                let hz = base * n;
                                if hz >= 20 && hz as f32 <= plot.max {
                                    brush.rect(
                                        36. + plot.x(hz as u16),
                                        10.,
                                        1.,
                                        H,
                                        0.,
                                        rgb(if n == 1 { 0x444754 } else { PANEL }),
                                    );
                                }
                            }
                        }
                        for n in -6..=6 {
                            brush.rect(
                                36.,
                                10. + H * (n + 6) as f32 / 12.,
                                W,
                                1.,
                                0.,
                                rgb(if n == 0 { DIM } else { LINE }),
                            );
                        }
                        let response = eq.response(rate);
                        let mut curve = PathBuilder::stroke(px(2.));
                        for k in 0..=W as usize * 2 {
                            let x = k as f32 * 0.5;
                            let hz = 20. * (plot.max / 20.).powf(x / W);
                            let pt = point(px(36. + x), px(10. + plot.y(response(hz))));
                            if k == 0 {
                                curve.move_to(pt);
                            } else {
                                curve.line_to(pt);
                            }
                        }
                        brush.path(curve, rgb(MINT));
                        for (i, b) in eq.bands.iter().enumerate() {
                            if !b.enabled {
                                continue;
                            }
                            let (x, y) = plot.node(&eq, i);
                            brush.disc(36. + x, 10. + y, 6., rgb(BG));
                            brush.disc(
                                36. + x,
                                10. + y,
                                4.,
                                rgb(if matches!(i, 0 | 8) { ROSE } else { TEXT }),
                            );
                        }
                    },
                )
                .size_full(),
            );
        for n in -3..=3 {
            let db = plot.limit * n as f32 / 3.;
            graph = graph.child(
                label(format!("{db:.0}"), 11., DIM)
                    .absolute()
                    .top(px(plot.y(db) + 2.))
                    .w(px(29.))
                    .text_right(),
            );
        }
        for hz in [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000] {
            if hz as f32 > plot.max {
                continue;
            }
            let name = if hz >= 1000 {
                format!("{}к", hz / 1000)
            } else {
                hz.to_string()
            };
            graph = graph.child(
                label(name, 11., DIM)
                    .absolute()
                    .top(px(H + 16.))
                    .left(px(16. + plot.x(hz)))
                    .w(px(40.))
                    .text_center(),
            );
        }
        for (i, b) in eq.bands.iter().enumerate() {
            if b.enabled {
                let (x, y) = plot.node(&eq, i);
                graph = graph.child(
                    bold(NAMES[i], 11., TEXT)
                        .absolute()
                        .left(px(24. + x))
                        .top(px(if y < 20. { y + 16. } else { y - 14. }))
                        .w(px(24.))
                        .text_center(),
                );
            }
        }
        graph
    }

    pub(super) fn equalizer_controls(&self, eq: Equalizer, cx: &Context<Self>) -> Div {
        let ready = self.busy.is_none();
        let plot = self.eq_plot();
        let drag = |el: Div, target: Target| {
            el.when(ready, |el| {
                el.cursor_row_resize().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, e: &MouseDownEvent, _, _| {
                        s.effects.eq_drag = Some(Drag {
                            target,
                            start: e.position,
                            initial: eq,
                        });
                    }),
                )
            })
        };
        let master = drag(
            col()
                .w(px(48.))
                .items_center()
                .gap_1()
                .child(label("Общий", 12., DIM))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let mut b = art::Brush { window, bounds };
                            let y = 6. + plot.y(f32::from(eq.master));
                            b.rect(22., 6., 4., H, 2., rgb(LINE));
                            b.rect(12., 5. + H / 2., 24., 1., 0., rgb(DIM));
                            b.rect(
                                22.,
                                y.min(6. + H / 2.),
                                4.,
                                (y - 6. - H / 2.).abs(),
                                2.,
                                rgb(MINT),
                            );
                            b.rect(14., y - 5., 20., 10., 5., rgb(MINT));
                        },
                    )
                    .w(px(48.))
                    .h(px(H + 12.)),
                )
                .child(bold(format!("{:+}", eq.master), 12., TEXT)),
            Target::Master,
        );
        let cell = |text: String, color| {
            label(text, 13., color)
                .w_full()
                .h(px(24.))
                .line_height(px(24.))
                .text_center()
                .rounded(px(5.))
        };
        let width = self.effects.eq_width;
        let mut table = row().gap_1().child(
            col().w(px(96.)).children(
                [
                    "Полоса",
                    "Гц",
                    "дБ / срез",
                    if width { "Октавы" } else { "Q" },
                ]
                .map(|s| cell(s.into(), DIM)),
            ),
        );
        for (i, b) in eq.bands.iter().enumerate() {
            let color = if b.enabled { TEXT } else { DIM };
            let mut toggle = eq;
            toggle.bands[i].enabled = !b.enabled;
            let name = cell(NAMES[i].into(), if b.enabled { BG } else { DIM })
                .bg(rgb(if b.enabled { MINT } else { PANEL }))
                .when(ready, |el| {
                    el.cursor_pointer().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| s.set_eq(toggle, cx)),
                    )
                });
            let field = |value: String, t| {
                let el = cell(value, color);
                if b.enabled {
                    drag(el.hover(|el| el.bg(rgb(PANEL))), t)
                } else {
                    el
                }
            };
            let gain = if matches!(i, 0 | 8) {
                let mut next = eq;
                next.bands[i].steep = !b.steep;
                cell(if b.steep { "24/окт" } else { "12/окт" }.into(), color).when(
                    ready && b.enabled,
                    |el| {
                        el.cursor_pointer()
                            .hover(|el| el.bg(rgb(PANEL)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, _, _, cx| s.set_eq(next, cx)),
                            )
                    },
                )
            } else {
                field(format!("{:+}", b.db), Target::Gain(i))
            };
            let q = f32::from(b.q10) / 10.;
            table = table.child(
                col()
                    .flex_1()
                    .child(name)
                    .child(field(
                        b.hz.min(plot.max as u16).to_string(),
                        Target::Frequency(i),
                    ))
                    .child(gain)
                    .child(if matches!(i, 2..=6) {
                        field(
                            if width {
                                format!("{:.2}", 2. * (0.5 / q).asinh() / std::f32::consts::LN_2)
                            } else {
                                format!("{q:.1}")
                            },
                            Target::Q(i),
                        )
                    } else {
                        cell("—".into(), LINE)
                    }),
            );
        }
        let option = |caption: &str, range: bool| {
            cell(caption.into(), MINT)
                .w(px(98.))
                .bg(rgb(PANEL))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, _, _, cx| {
                        if range {
                            s.effects.eq_wide = !s.effects.eq_wide;
                        } else {
                            s.effects.eq_width = !s.effects.eq_width;
                        }
                        cx.notify();
                    }),
                )
        };
        col()
            .gap_2()
            .child(row().child(master).child(self.eq_graph(eq, cx)))
            .child(table)
            .child(
                row()
                    .gap_2()
                    .child(option(if width { "Октавы" } else { "Q" }, false))
                    .child(option(
                        if self.effects.eq_wide {
                            "±48 дБ"
                        } else {
                            "±15 дБ"
                        },
                        true,
                    ))
                    .child(label(
                        "Перетаскивайте точки на графике или числа вверх и вниз",
                        12.,
                        DIM,
                    ))
                    .child(gap())
                    .child(button(
                        cx,
                        "eq-reset",
                        Cmd::SetEffect(Effect::Equalizer(Equalizer::default())),
                        "",
                        "Сброс",
                        PANEL,
                        ready,
                    )),
            )
    }
}
