use super::*;
use std::sync::{Arc, LazyLock};

static LOGO: LazyLock<Arc<Image>> =
    LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Png, crate::LOGO.to_vec())));

impl Studio {
    pub(super) fn header(&self, window: &Window, cx: &Context<Self>) -> Div {
        let editor = self.page == Page::Editor;
        let title = row()
            .flex_1()
            .min_w_0()
            .h_full()
            .pl_4()
            .gap_2()
            .when(cfg!(windows), |el| {
                el.window_control_area(WindowControlArea::Drag)
            })
            .child(img(Arc::clone(&LOGO)).size(px(26.)).flex_none())
            .child(bold("Sonovek", 17., TEXT).flex_none())
            .when(self.page == Page::Recording, |el| {
                el.child(label(" /  Запись с микрофона", 14., DIM))
            })
            .when(self.page == Page::Home, |el| {
                el.child(label(format!("v{}", update::VERSION), 12., DIM))
            })
            .when(editor, |el| {
                let name = self
                    .project_path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .and_then(|n| n.to_str())
                    .unwrap_or("Редактор");
                el.child(enter(
                    "editor-title",
                    label(format!(" /  {name}"), 14., DIM).truncate(),
                    0,
                ))
            });

        #[cfg(target_os = "macos")]
        let title = title
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, event: &MouseDownEvent, window, _| {
                    s.titlebar_drag_pending = event.click_count == 1;
                    if event.click_count == 2 {
                        window.titlebar_double_click();
                    }
                }),
            )
            .on_mouse_down_out(cx.listener(|s, _, _, _| s.titlebar_drag_pending = false))
            .on_mouse_move(cx.listener(|s, event: &MouseMoveEvent, window, _| {
                if std::mem::take(&mut s.titlebar_drag_pending)
                    && event.pressed_button == Some(MouseButton::Left)
                {
                    window.start_window_move();
                }
            }));

        let bar = row()
            .w_full()
            .h(px(52.))
            .flex_none()
            .when(cfg!(target_os = "macos") && !window.is_fullscreen(), |el| {
                el.pl(px(76.))
            })
            .when(self.page == Page::Home, |el| el.bg(rgb(0x18181f)))
            .when(editor, |el| {
                el.child(button(cx, "home", Cmd::Home, "arrow-left", "", PANEL, true).ml_3())
            })
            .child(title)
            .when(self.page == Page::Home, |el| {
                el.when(
                    matches!(
                        self.update,
                        Status::Available(_)
                            | Status::Downloading
                            | Status::Ready(..)
                            | Status::Installing
                    ),
                    |el| el.child(self.update_action(cx).mr_2()),
                )
                .child(
                    button(
                        cx,
                        "settings",
                        Cmd::Settings,
                        "settings",
                        "Настройки",
                        PANEL,
                        true,
                    )
                    .mr_2(),
                )
                .child(
                    button(
                        cx,
                        "open-project",
                        Cmd::OpenProject,
                        "folder-open",
                        "Открыть проект",
                        PANEL,
                        true,
                    )
                    .mr_2(),
                )
                .child(
                    button(
                        cx,
                        "open",
                        Cmd::Open,
                        "folder-open",
                        "Открыть аудио",
                        PANEL,
                        true,
                    )
                    .mr_4(),
                )
            })
            .when(editor, |el| {
                el.child(enter("editor-actions", self.editor_actions(cx), 0))
            })
            .when(self.page == Page::Recording, |el| {
                el.child(self.export_button(cx).mr_4())
            });
        #[cfg(windows)]
        let bar = bar.when(!window.is_fullscreen(), |el| {
            el.child(window_controls(window))
        });
        bar
    }

    fn editor_actions(&self, cx: &Context<Self>) -> Div {
        row()
            .flex_none()
            .gap_2()
            .mr_4()
            .child(button(
                cx,
                "project",
                Cmd::ProjectMenu,
                "folder-open",
                "Проект",
                PANEL,
                true,
            ))
            .child(button(
                cx,
                "open",
                Cmd::Open,
                "folder-plus",
                "Добавить аудио",
                PANEL,
                true,
            ))
            .child(button(cx, "setup", Cmd::Setup, "mic", "Запись", ROSE, true))
            .child(self.export_button(cx))
    }

    fn export_button(&self, cx: &Context<Self>) -> Control {
        button(
            cx,
            "export",
            Cmd::Export,
            "download",
            "Экспорт",
            MINT,
            self.can_export(),
        )
    }
}

#[cfg(windows)]
fn window_controls(window: &Window) -> Div {
    use WindowControlArea::{Close, Max, Min};
    let maximize = if window.is_maximized() {
        (Max, "Восстановить", "\u{e923}")
    } else {
        (Max, "Развернуть", "\u{e922}")
    };
    let controls = [
        (Min, "Свернуть", "\u{e921}"),
        maximize,
        (Close, "Закрыть", "\u{e8bb}"),
    ];
    let color = if window.is_window_active() { TEXT } else { DIM };
    row()
        .flex_none()
        .h_full()
        .children(controls.map(|(area, name, glyph)| {
            // WM_CLOSE goes through Studio's close handler.
            let body = row()
                .id(name)
                .role(Role::Button)
                .aria_label(name)
                .window_control_area(area)
                .justify_center()
                .w(px(46.))
                .h_full()
                .font_family("Segoe MDL2 Assets")
                .text_size(px(10.))
                .child(glyph);
            let fill = if area == Close { 0xc42b1c } else { LINE };
            control(body, true, false, move |el, hover, _| {
                el.bg(rgb(fill).opacity(hover.0))
                    .text_color(hover.interpolate(rgb(color), rgb(0xffffff)))
            })
        }))
}
