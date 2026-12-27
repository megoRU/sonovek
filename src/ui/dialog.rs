use super::*;

#[derive(Clone, Copy)]
pub(super) enum Dialog {
    Exit,
    Project,
    ReplaceProject,
    Export(files::ExportSettings),
    History,
    DeleteTrack(usize),
    Reset,
    Recording,
    CancelRecording,
    Busy,
    Effect(effects::Effect),
}

impl Studio {
    pub(super) fn show_dialog(&mut self, dialog: Dialog) {
        self.effects.menu = None;
        self.dragging = None;
        self.player = None;
        self.dialog = Some(dialog);
    }

    pub(super) fn handle_dialog(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Dialog::Effect(effect)) = self.dialog {
            self.handle_effect(effect, cmd, cx);
            return;
        }
        match (self.dialog, cmd) {
            (_, Cmd::Dismiss) => {}
            (Some(Dialog::Export(_)), Cmd::SaveProjectAs)
            | (
                Some(Dialog::Project),
                Cmd::OpenProject | Cmd::SaveProject | Cmd::SaveProjectAs | Cmd::Reset,
            ) => {
                self.dialog = None;
                self.act(cmd, window, cx);
                return;
            }
            (Some(Dialog::ReplaceProject), Cmd::Confirm) => self.open_project(cx),
            (Some(Dialog::Export(_)), Cmd::ExportSettings(settings)) => {
                self.dialog = Some(Dialog::Export(settings));
                cx.notify();
                return;
            }
            (Some(Dialog::Export(settings)), Cmd::Confirm) => {
                self.save_file(Some(settings), true, cx)
            }
            (Some(Dialog::History), Cmd::HistoryAt(index)) => self.travel_history(index),
            (Some(Dialog::DeleteTrack(i)), Cmd::Confirm) if i < self.project.tracks.len() => {
                self.checkpoint("Удаление дорожки");
                self.project.tracks.remove(i);
                if self.selected > i {
                    self.selected -= 1;
                } else if self.selected == i {
                    self.selected = i.min(self.project.tracks.len().saturating_sub(1));
                    self.clip = 0;
                }
                self.cursor = self.cursor.min(self.project.len());
            }
            (Some(Dialog::Exit), Cmd::Confirm) => {
                window.remove_window();
                return;
            }
            (Some(Dialog::CancelRecording), Cmd::Confirm) => {
                if let Some(session) = &mut self.session {
                    session.cancel();
                    self.busy = Some("Отмена записи…");
                } else {
                    self.leave_recorder(false);
                }
            }
            (Some(Dialog::Reset), Cmd::Confirm) => {
                self.replace_project(Project::default(), None);
            }
            _ => return,
        }
        self.dialog = None;
        cx.notify();
    }

    pub(super) fn dialog_view(&self, dialog: Dialog, cx: &Context<Self>) -> Div {
        let description;
        let (title, text, action) = match dialog {
            Dialog::Project => return self.project_dialog(cx),
            Dialog::Export(settings) => return self.export_dialog(settings, cx),
            Dialog::ReplaceProject => (
                "Открыть другой проект?",
                "После открытия файла несохранённые изменения текущего проекта будут потеряны.",
                Some("Выбрать файл"),
            ),
            Dialog::Effect(effect) => return self.effect_dialog(effect, cx),
            Dialog::History => ("История изменений", "Выберите состояние проекта.", None),
            Dialog::DeleteTrack(i) => {
                description = format!(
                    "Дорожка «{}» и все её клипы будут удалены из проекта.",
                    self.project.tracks[i].name
                );
                ("Удалить дорожку?", description.as_str(), Some("Удалить"))
            }
            Dialog::Exit => (
                "Закрыть Sonovek?",
                "Есть несохранённые изменения. Чтобы продолжить монтаж позже, вернитесь в редактор и сохраните проект.",
                Some("Закрыть"),
            ),
            Dialog::Reset => (
                "Начать новый проект?",
                "Все дорожки и история правок текущего проекта будут удалены. Это действие нельзя отменить.",
                Some("Начать заново"),
            ),
            Dialog::Recording => (
                "Окно записи открыто",
                "Завершите запись, чтобы добавить её в проект, или отмените текущую запись.",
                None,
            ),
            Dialog::CancelRecording => (
                "Отменить запись?",
                "Все дубли и правки в окне записи будут отменены. Исходный проект сохранится без изменений.",
                Some("Отменить запись"),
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
            .when(matches!(dialog, Dialog::History), |panel| {
                let actions = std::iter::once("Начало доступной истории").chain(
                    self.undo
                        .iter()
                        .chain(self.redo.iter().rev())
                        .map(|entry| entry.action),
                );
                let mut list = col()
                    .id("history-list")
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .gap_1();
                for (i, action) in actions.enumerate() {
                    let current = i == self.undo.len();
                    list = list.child(button(
                        cx,
                        ("history-state", i),
                        Cmd::HistoryAt(i),
                        "",
                        action,
                        if current { MINT } else { PANEL },
                        true,
                    ));
                }
                panel.child(list)
            })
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
                        if matches!(dialog, Dialog::CancelRecording) {
                            "Вернуться к записи"
                        } else if action.is_some() {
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

pub(super) fn import_message(error: &anyhow::Error) -> String {
    #[cfg(windows)]
    if error.is::<windows::core::Error>() {
        if error.chain().count() > 1 {
            return error.to_string();
        }
        return "Не удалось декодировать аудиофайл средствами Windows.".into();
    }
    message(error)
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
            Io::UnexpectedEof => "Файл повреждён или загружен не полностью.",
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
