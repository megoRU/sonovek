use super::*;

impl Studio {
    pub(super) fn schedule_updates(&mut self, cx: &mut Context<Self>) {
        if !update::SUPPORTED {
            return;
        }
        self.check_automatically(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(6 * 3600))
                    .await;
                if this.update(cx, |s, cx| s.check_automatically(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn check_automatically(&mut self, cx: &mut Context<Self>) {
        if self.auto_check && self.update.can_check() {
            self.advance_update(cx);
            cx.notify();
        }
    }

    pub(super) fn advance_update(&mut self, cx: &mut Context<Self>) {
        if !update::SUPPORTED {
            return;
        }
        let next = match self.update {
            Status::Available(_) => Status::Downloading,
            Status::Ready(..) => {
                if !self.can_restart() {
                    self.error("Есть несохранённые правки. Сохраните проект перед установкой.");
                    return;
                }
                self.busy = Some("Установка и перезапуск…");
                Status::Installing
            }
            _ if self.update.can_check() => Status::Checking,
            _ => return,
        };
        let previous = std::mem::replace(&mut self.update, next);
        let task = cx.background_executor().spawn(async move {
            match previous {
                Status::Available(release) => update::download(release),
                Status::Ready(release, file) => update::install(release, file),
                _ => update::check(),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                let checking = matches!(s.update, Status::Checking);
                if matches!(s.update, Status::Installing) {
                    s.busy = None;
                }
                match result {
                    Ok(Status::Installed(Some(path))) => {
                        cx.set_restart_path(path);
                        cx.restart();
                    }
                    Ok(Status::Installed(None)) => cx.quit(),
                    Ok(status) => s.update = status,
                    Err(error) => {
                        let message = update::message(error);
                        s.update = Status::Failed(message);
                        if !checking {
                            s.error(format!("{message}. Повторите проверку в настройках."));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn update_action(&self, cx: &Context<Self>) -> Div {
        let (glyph, text, color) = match self.update {
            Status::Checking => ("", "Проверка…", PANEL),
            Status::Downloading => ("", "Скачивание…", PANEL),
            Status::Installing | Status::Installed(_) => ("", "Установка…", PANEL),
            Status::Available(_) if self.page == Page::Home => {
                ("download", "Доступно обновление", MINT)
            }
            Status::Available(_) => ("download", "Скачать", MINT),
            Status::Ready(..) => ("refresh-cw", "Установить", MINT),
            Status::Failed(_) => ("refresh-cw", "Повторить", PANEL),
            _ => ("refresh-cw", "Проверить", PANEL),
        };
        let body = row().flex_none();
        if glyph.is_empty() {
            body.gap_2()
                .px_3()
                .h(px(36.))
                .rounded(px(9.))
                .bg(rgb(PANEL))
                .child(icon("loader-circle", 17., MINT).with_timed_transformation(
                    TimedTransformation::rotation(
                        Duration::from_millis(850),
                        Transformation::default(),
                    ),
                ))
                .child(bold(text, 13., TEXT))
        } else {
            body.child(button(cx, "update", Cmd::Update, glyph, text, color, true))
        }
    }

    pub(super) fn settings(&self, cx: &Context<Self>) -> Div {
        let (status, color) = match &self.update {
            Status::Idle => ("Проверка по запросу".into(), DIM),
            Status::Checking => ("Ищем новую версию…".into(), DIM),
            Status::Current => ("Установлена последняя версия".into(), MINT),
            Status::Available(r) => (format!("Доступна версия {}", r.version), MINT),
            Status::Downloading => ("Скачиваем и проверяем установщик…".into(), DIM),
            Status::Ready(r, _) => (format!("Версия {} готова к установке", r.version), MINT),
            Status::Installing | Status::Installed(_) => {
                ("Sonovek перезапустится автоматически".into(), DIM)
            }
            Status::Failed(message) => (message.to_string(), ROSE),
        };
        let panel = col()
            .w(px(620.))
            .gap_5()
            .child(
                row()
                    .gap_3()
                    .child(button(
                        cx,
                        "back",
                        Cmd::Home,
                        "arrow-left",
                        "Назад",
                        PANEL,
                        true,
                    ))
                    .child(bold("Настройки", 26., TEXT)),
            )
            .child(
                col()
                    .p_6()
                    .rounded_xl()
                    .bg(rgb(SURFACE))
                    .gap_5()
                    .child(
                        row()
                            .gap_3()
                            .child(icon("audio-lines", 26., ROSE))
                            .child(bold("Sonovek", 19., TEXT))
                            .child(gap())
                            .child(label(format!("Версия {}", update::VERSION), 14., DIM)),
                    )
                    .when(update::SUPPORTED, |el| {
                        el.child(div().h(px(1.)).bg(rgb(LINE)))
                            .child(
                                row()
                                    .gap_4()
                                    .child(
                                        col()
                                            .gap_1()
                                            .child(bold(
                                                "Автоматическая проверка обновлений",
                                                15.,
                                                TEXT,
                                            ))
                                            .child(label("При запуске и каждые 6 часов", 13., DIM)),
                                    )
                                    .child(gap())
                                    .child(button(
                                        cx,
                                        "auto-check",
                                        Cmd::AutoCheck,
                                        "",
                                        if self.auto_check {
                                            "Включена"
                                        } else {
                                            "Выключена"
                                        },
                                        if self.auto_check { MINT } else { PANEL },
                                        true,
                                    )),
                            )
                            .child(
                                row()
                                    .gap_3()
                                    .child(label(status, 14., color).flex_1().min_w_0())
                                    .child(self.update_action(cx)),
                            )
                            .child(label(
                                "После установки Sonovek перезапустится. Сохраните работу заранее.",
                                13.,
                                DIM,
                            ))
                    }),
            );
        col()
            .size_full()
            .items_center()
            .justify_center()
            .pb(px(50.))
            .child(panel)
    }
}
