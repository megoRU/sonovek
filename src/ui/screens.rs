use super::*;

pub(super) fn option(
    cx: &Context<Studio>,
    id: impl Into<ElementId>,
    cmd: Cmd,
    text: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
) -> Control {
    let text = text.into();
    let body = row()
        .id(id)
        .flex_1()
        .h(px(36.))
        .justify_center()
        .rounded(px(8.))
        .border_1()
        .when(enabled, |e| {
            e.cursor_pointer()
                .on_click(cx.listener(move |s, _, w, cx| s.act(cmd, w, cx)))
        });
    control(body, enabled, selected, move |el, hover, active| {
        let border = active.interpolate(rgb(PANEL), rgb(0xa85555));
        el.bg(active.interpolate(rgb(PANEL), rgb(0x503035)))
            .border_color(hover.interpolate(border, rgb(ROSE)))
            .child(bold(text, 13., TEXT).text_color(active.interpolate(rgb(TEXT), rgb(0xff9d91))))
    })
}
pub(super) fn field(name: &'static str) -> Div {
    row()
        .gap_2()
        .child(label(name, 14., DIM).w(px(170.)).flex_none())
}
fn shortcuts(key: &'static str, action: &'static str) -> Div {
    row()
        .gap_2()
        .child(
            label(key, 12., TEXT)
                .px_2()
                .py(px(2.))
                .rounded_md()
                .border_1()
                .border_color(rgb(LINE)),
        )
        .child(label(action, 13., DIM))
}

impl Studio {
    fn card(&self, cx: &Context<Self>, record: bool) -> impl IntoElement {
        let continuing = !self.project.tracks.is_empty();
        let (title, sub, tint, shade, accent, glyph, cmd) = if record {
            (
                "Записать звук",
                if continuing {
                    "Новая дорожка с позиции курсора"
                } else {
                    "Микрофон и настройки записи"
                },
                0x39232b,
                0x271d25,
                ROSE,
                "mic",
                Cmd::Setup,
            )
        } else {
            (
                "Редактировать",
                if continuing {
                    "Продолжить работу с дорожками"
                } else {
                    "Монтаж и сведение дорожек"
                },
                0x193535,
                0x172629,
                MINT,
                "sliders-horizontal",
                Cmd::Editor,
            )
        };
        const RADIUS: f32 = 22.;
        let border = if record { 0x563339 } else { 0x29504d };
        let body = col()
            .id(if record { "capture-card" } else { "edit-card" })
            .w(px(366.))
            .rounded(px(RADIUS))
            .overflow_hidden()
            .border_1()
            .cursor_pointer()
            .on_click(cx.listener(move |s, _, w, cx| s.act(cmd, w, cx)));
        control(body, true, false, move |el, hover, _| {
            el.bg(hover.interpolate(rgb(SURFACE), rgb(0x21222b)))
                .border_color(hover.interpolate(rgb(border), rgb(accent)))
                .child(
                    div()
                        .w_full()
                        // GPUI clips overflow to a rectangle. Round the gradient inside the border.
                        .rounded_t(px(RADIUS - 1.))
                        .bg(gradient(tint, shade))
                        .with_animation(
                            "art-in",
                            Animation::new(Duration::from_millis(620)),
                            move |el, t| el.child(art::artwork(record, hover.0, t)),
                        ),
                )
                .child(
                    col()
                        .p(px(24.))
                        .gap_2()
                        .child(
                            row()
                                .gap_3()
                                .child(icon(glyph, 22., accent))
                                .child(bold(title, 22., TEXT))
                                .child(gap())
                                .child(
                                    icon("arrow-up-right", 20., accent)
                                        .text_color(hover.interpolate(rgb(accent), rgb(TEXT))),
                                ),
                        )
                        .child(label(sub, 14., DIM)),
                )
        })
        .card_motion()
    }
    pub(super) fn home(&self, cx: &Context<Self>) -> Div {
        col()
            .size_full()
            .bg(gradient(0x18181f, 0x0d0f14))
            .items_center()
            .child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .pb(px(50.))
                    .gap(px(34.))
                    .child(enter("title-in", bold("С чего начнём?", 36., TEXT), 0))
                    .child(
                        row()
                            .gap(px(22.))
                            .child(self.card(cx, true))
                            .child(self.card(cx, false)),
                    )
                    .child(enter(
                        "shortcuts-in",
                        row()
                            .gap_6()
                            .child(shortcuts("R", "Запись"))
                            .child(shortcuts("E", "Редактор"))
                            .child(shortcuts("Ctrl + O", "Открыть файл")),
                        125,
                    )),
            )
    }
    pub(super) fn setup(&self, cx: &Context<Self>) -> Div {
        let input = self.inputs.get(self.input);
        let raw = input.is_some_and(|i| i.raw);
        let stereo = input.is_some_and(|i| i.stereo);
        let f = self.format;
        let has = self.project.len() > 0;
        let multiple = self.inputs.len() > 1;
        let name = input
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "Нет микрофона".into());
        let rate = if has {
            field("Частота проекта").child(label(format!("{} Гц", f.rate), 14., TEXT).py_2())
        } else {
            field("Частота WAV")
                .child(option(
                    cx,
                    "441",
                    Cmd::Rate(44100),
                    "44,1 кГц",
                    f.rate == 44100,
                    true,
                ))
                .child(option(
                    cx,
                    "48",
                    Cmd::Rate(48000),
                    "48 кГц",
                    f.rate == 48000,
                    true,
                ))
                .child(option(
                    cx,
                    "96",
                    Cmd::Rate(96000),
                    "96 кГц",
                    f.rate == 96000,
                    true,
                ))
        };
        let details = if !raw {
            "Для этого входа WASAPI RAW недоступен"
        } else if self.raw {
            "Постоянные эффекты устройства могут сохраниться"
        } else {
            "Используются настройки звука Windows"
        };
        col().size_full().items_center().justify_center().child(
            col()
                .w(px(660.))
                .gap(px(18.))
                .child(
                    row()
                        .gap_4()
                        .child(button(cx, "back", Cmd::Back, "arrow-left", "", PANEL, true))
                        .child(bold("Настройки записи", 26., TEXT))
                        .child(gap())
                        .child(label("WAV", 14., DIM)),
                )
                .child(
                    col()
                        .bg(rgb(SURFACE))
                        .p(px(24.))
                        .rounded(px(18.))
                        .border_1()
                        .border_color(rgb(LINE))
                        .gap(px(16.))
                        .child(
                            row()
                                .gap_2()
                                .child(icon("mic", 20., ROSE))
                                .child(enter(
                                    ("device-name", self.input),
                                    bold(name, 15., TEXT).flex_1().min_w_0().truncate(),
                                    0,
                                ))
                                .when(multiple, |el| {
                                    el.child(label(
                                        format!("{} / {}", self.input + 1, self.inputs.len()),
                                        12.,
                                        DIM,
                                    ))
                                    .child(button(
                                        cx,
                                        "prev",
                                        Cmd::Device(-1),
                                        "chevron-left",
                                        "",
                                        PANEL,
                                        true,
                                    ))
                                    .child(button(
                                        cx,
                                        "next",
                                        Cmd::Device(1),
                                        "chevron-right",
                                        "",
                                        PANEL,
                                        true,
                                    ))
                                })
                                .child(button(
                                    cx,
                                    "refresh",
                                    Cmd::Refresh,
                                    "refresh-cw",
                                    "",
                                    PANEL,
                                    true,
                                )),
                        )
                        .child(div().h_px().bg(rgb(LINE)))
                        .child(
                            field("Каналы")
                                .child(option(
                                    cx,
                                    "mono",
                                    Cmd::Channels(1),
                                    "Моно",
                                    f.channels == 1,
                                    true,
                                ))
                                .child(option(
                                    cx,
                                    "stereo",
                                    Cmd::Channels(2),
                                    "Стерео",
                                    f.channels == 2,
                                    stereo,
                                )),
                        )
                        .child(rate)
                        .child(
                            field("Разрядность")
                                .child(option(
                                    cx,
                                    "16",
                                    Cmd::Bits(16),
                                    "16 бит",
                                    f.bits == 16,
                                    true,
                                ))
                                .child(option(
                                    cx,
                                    "24",
                                    Cmd::Bits(24),
                                    "24 бита",
                                    f.bits == 24,
                                    true,
                                ))
                                .child(option(
                                    cx,
                                    "32",
                                    Cmd::Bits(32),
                                    "32 float",
                                    f.bits == 32,
                                    true,
                                )),
                        )
                        .child(div().h_px().bg(rgb(LINE)))
                        .child(
                            row()
                                .justify_between()
                                .child(
                                    col()
                                        .gap_1()
                                        .child(bold("Без системной обработки", 15., TEXT))
                                        .child(enter(details, label(details, 13., DIM), 0)),
                                )
                                .child(control(
                                    row().id("raw").gap_3().when(raw, |e| {
                                        e.cursor_pointer().on_click(
                                            cx.listener(|s, _, w, cx| s.act(Cmd::Raw, w, cx)),
                                        )
                                    }),
                                    raw,
                                    self.raw,
                                    |el, hover, active| {
                                        let off = hover.interpolate(rgb(0x454754), rgb(0x626677));
                                        el.child(
                                            label("RAW", 12., DIM).text_color(
                                                active.interpolate(rgb(DIM), rgb(MINT)),
                                            ),
                                        )
                                        .child(
                                            row()
                                                .w(px(42.))
                                                .h(px(24.))
                                                .px(px(3.))
                                                .rounded_full()
                                                .bg(active.interpolate(off, rgb(MINT)))
                                                .child(
                                                    div()
                                                        .relative()
                                                        .left(px(18. * active.0))
                                                        .size(px(18.))
                                                        .rounded_full()
                                                        .bg(active.interpolate(rgb(TEXT), rgb(BG))),
                                                ),
                                        )
                                    },
                                )),
                        ),
                )
                .child(
                    row()
                        .justify_between()
                        .child(enter(
                            ("bitrate", f.bitrate() as usize),
                            col()
                                .gap_1()
                                .child(bold(format!("{} кбит/с", f.bitrate()), 17., TEXT))
                                .child(label(
                                    format!("≈ {:.1} МБ за минуту", f.bitrate() * 60. / 8000.),
                                    13.,
                                    DIM,
                                )),
                            0,
                        ))
                        .child(
                            button(
                                cx,
                                "start",
                                Cmd::Record,
                                "mic",
                                "Начать запись",
                                ROSE,
                                input.is_some(),
                            )
                            .px_6()
                            .h(px(46.)),
                        ),
                ),
        )
    }
    pub(super) fn recording(&self, cx: &Context<Self>) -> Div {
        let paused = self
            .session
            .as_ref()
            .is_some_and(|s| s.control.pause.load(Relaxed));
        let color = if paused { DIM } else { ROSE };
        col().size_full().items_center().justify_center().child(
            col()
                .w(px(720.))
                .items_center()
                .gap_5()
                .child(
                    row()
                        .gap_2()
                        .child(
                            div()
                                .size(px(10.))
                                .rounded_full()
                                .with_spring("record-light", spring(paused), |el, pause| {
                                    el.bg(pause.interpolate(rgb(ROSE), rgb(DIM)))
                                })
                                .with_animation(
                                    "record-pulse",
                                    Animation::new(Duration::from_millis(1500)).repeat(),
                                    move |el, t| {
                                        el.map_element(|el| {
                                            let pulse = (t * std::f32::consts::PI).sin().powi(2);
                                            el.opacity(if paused { 1. } else { 1. - 0.45 * pulse })
                                        })
                                    },
                                ),
                        )
                        .child(enter(
                            ("record-state", paused as usize),
                            bold(
                                if paused {
                                    "Пауза"
                                } else if self.elapsed == 0. {
                                    "Подключение…"
                                } else {
                                    "Идёт запись"
                                },
                                16.,
                                color,
                            ),
                            0,
                        )),
                )
                .child(label(clock(self.elapsed), 60., TEXT).font_family(MONO_FONT))
                .child(
                    col()
                        .w_full()
                        .p_5()
                        .gap_3()
                        .rounded(px(18.))
                        .bg(rgb(SURFACE))
                        .child(
                            row()
                                .gap_3()
                                .child(icon("mic", 16., DIM))
                                .child(
                                    label(self.inputs[self.input].name.clone(), 14., TEXT)
                                        .flex_1()
                                        .truncate(),
                                )
                                .when(self.raw, |e| e.child(bold("RAW", 12., MINT))),
                        )
                        .child({
                            let levels = self.levels.clone();
                            div().w_full().with_spring(
                                "record-wave",
                                spring(paused),
                                move |el, pause| el.child(art::live(levels, pause)),
                            )
                        }),
                )
                .child(label(self.format.description(), 14., DIM))
                .child(
                    row()
                        .mt_2()
                        .gap_3()
                        .child(
                            button(
                                cx,
                                "cancel-recording",
                                Cmd::CancelRecording,
                                "x",
                                "Отменить",
                                PANEL,
                                true,
                            )
                            .h(px(46.))
                            .w(px(160.)),
                        )
                        .child(
                            button(
                                cx,
                                "pause",
                                Cmd::Pause,
                                if paused { "play" } else { "pause" },
                                if paused {
                                    "Продолжить"
                                } else {
                                    "Пауза"
                                },
                                PANEL,
                                true,
                            )
                            .h(px(46.))
                            .w(px(160.)),
                        )
                        .child(
                            button(cx, "stop", Cmd::Stop, "square", "Завершить", ROSE, true)
                                .h(px(46.))
                                .w(px(160.)),
                        ),
                ),
        )
    }
}
