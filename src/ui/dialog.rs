use super::*;

#[derive(Clone, Copy)]
pub(super) enum Dialog {
    Exit,
    Reset,
    Recording,
    Busy,
}

impl Studio {
    pub(super) fn show_dialog(&mut self, dialog: Dialog) {
        self.dragging = None;
        self.player = None;
        self.dialog = Some(dialog);
    }

    pub(super) fn handle_dialog(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        match (self.dialog, cmd) {
            (_, Cmd::Dismiss) => {}
            (Some(Dialog::Exit), Cmd::Confirm) => {
                window.remove_window();
                return;
            }
            (Some(Dialog::Reset), Cmd::Confirm) => {
                self.project = Project::default();
                self.undo.clear();
                self.redo.clear();
                self.selected = 0;
                self.clip = 0;
                self.cursor = 0;
                self.dirty = false;
                self.scroll = ScrollHandle::new();
            }
            _ => return,
        }
        self.dialog = None;
        cx.notify();
    }

    pub(super) fn dialog_view(&self, dialog: Dialog, cx: &Context<Self>) -> Div {
        let (title, text, action) = match dialog {
            Dialog::Exit => (
                "Закрыть Sonovek?",
                "Дорожки и несохранённые изменения будут потеряны. Чтобы сохранить микс, отмените закрытие и экспортируйте WAV.",
                Some("Закрыть"),
            ),
            Dialog::Reset => (
                "Начать новый проект?",
                "Все дорожки и история правок текущего проекта будут удалены. Это действие нельзя отменить.",
                Some("Начать заново"),
            ),
            Dialog::Recording => (
                "Идёт запись",
                "Завершите запись, чтобы добавить её в проект. После этого можно экспортировать WAV и закрыть приложение.",
                None,
            ),
            Dialog::Busy => (
                "Операция ещё не завершена",
                "Дождитесь окончания обработки, затем закройте приложение.",
                None,
            ),
        };
        let (glyph, color) = if action.is_some() {
            ("circle-alert", ROSE)
        } else {
            ("info", MINT)
        };
        let panel = col()
            .w(px(440.))
            .rounded(px(18.))
            .border_1()
            .border_color(rgb(0x393b47))
            .bg(gradient(0x22242d, SURFACE))
            .p_6()
            .gap_4()
            .child(
                row()
                    .gap_3()
                    .child(
                        row()
                            .size(px(40.))
                            .justify_center()
                            .rounded(px(12.))
                            .bg(rgb(color).opacity(0.13))
                            .child(icon(glyph, 22., color)),
                    )
                    .child(bold(title, 19., TEXT))
                    .child(gap())
                    .child(
                        button(cx, "close-dialog", Cmd::Dismiss, "x", "", PANEL, true)
                            .size(px(30.))
                            .px_0(),
                    ),
            )
            .child(label(text, 14., DIM).line_height(px(21.)))
            .child(
                row()
                    .mt_2()
                    .justify_end()
                    .gap_2()
                    .child(button(
                        cx,
                        "cancel-dialog",
                        Cmd::Dismiss,
                        "",
                        if action.is_some() {
                            "Отмена"
                        } else {
                            "Понятно"
                        },
                        if action.is_some() { PANEL } else { MINT },
                        true,
                    ))
                    .when_some(action, |el, name| {
                        el.child(button(
                            cx,
                            "confirm-dialog",
                            Cmd::Confirm,
                            "",
                            name,
                            ROSE,
                            true,
                        ))
                    }),
            );
        row()
            .absolute()
            .inset_0()
            .occlude()
            .justify_center()
            .bg(rgba(0x05060bb8))
            .child(enter("dialog-in", panel, 0))
    }
}

pub(super) fn message(error: &anyhow::Error) -> String {
    use cpal::ErrorKind as Audio;
    use std::io::ErrorKind as Io;

    if let Some(e) = error.downcast_ref::<cpal::Error>() {
        return match e.kind() {
            Audio::DeviceBusy => "Аудиоустройство занято. Закройте другие программы, использующие его.",
            Audio::PermissionDenied => "Доступ к аудиоустройству запрещён. Проверьте разрешения в настройках системы.",
            Audio::UnsupportedConfig => "Устройство не поддерживает выбранный формат звука.",
            Audio::DeviceChanged | Audio::DeviceNotAvailable | Audio::StreamInvalidated => "Аудиоустройство изменилось или отключено. Проверьте подключение и повторите попытку.",
            _ => "Не удалось запустить звук. Проверьте аудиоустройство и повторите попытку.",
        }.into();
    }
    if let Some(e) = error.downcast_ref::<std::io::Error>() {
        return match e.kind() {
            Io::PermissionDenied => "Нет доступа к файлу или папке. Проверьте права доступа.",
            Io::NotFound => "Файл или папка больше недоступны.",
            Io::UnexpectedEof => "Файл WAV повреждён или загружен не полностью.",
            Io::StorageFull => "Недостаточно места на диске.",
            _ => "Не удалось выполнить операцию. Проверьте доступ к файлу и повторите попытку.",
        }
        .into();
    }
    #[cfg(windows)]
    if error.downcast_ref::<windows::core::Error>().is_some() {
        return "Не удалось получить звук с микрофона. Проверьте подключение и разрешение на запись.".into();
    }
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::message;

    #[test]
    fn system_errors_are_translated_without_showing_backend_details() {
        let audio =
            cpal::Error::with_message(cpal::ErrorKind::BackendError, "os error -2147417850");
        let text = message(&anyhow::Error::new(audio).context("Failed to get audio client"));
        assert!(text.contains("аудиоустройство"));
        assert!(!text.contains("error"));
        let file = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(message(&file.into()).contains("Нет доступа"));
    }
}
