use super::*;
use crate::audio::project_file;
use anyhow::{Context as _, Result, ensure};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Wav,
    #[cfg(windows)]
    Mp3,
}

#[derive(Clone, Copy)]
pub(super) struct ExportSettings {
    container: Container,
    format: Format,
    kbps: u32,
}

impl ExportSettings {
    pub(super) fn new(format: Format) -> Self {
        Self {
            container: Container::Wav,
            format,
            kbps: 192,
        }
    }

    fn extension(self) -> &'static str {
        match self.container {
            Container::Wav => "wav",
            #[cfg(windows)]
            Container::Mp3 => "mp3",
        }
    }

    fn write(self, path: &Path, project: &Project) -> Result<()> {
        match self.container {
            Container::Wav => wav::write(path, project, self.format),
            #[cfg(windows)]
            Container::Mp3 => {
                crate::mp3::write(path, project, self.format, self.kbps).map_err(|e| {
                    if e.downcast_ref::<windows::core::Error>().is_some() {
                        anyhow::anyhow!("Не удалось записать MP3 с выбранными параметрами. {e}")
                    } else {
                        e
                    }
                })
            }
        }
    }
}

fn file_panel(title: &'static str, cx: &Context<Studio>) -> Div {
    col()
        .w(px(580.))
        .p_6()
        .gap_4()
        .rounded(px(18.))
        .border_1()
        .border_color(rgb(LINE))
        .bg(gradient(0x22242d, SURFACE))
        .child(
            row()
                .child(bold(title, 21., TEXT))
                .child(gap())
                .child(button(
                    cx,
                    "close-files",
                    Cmd::Dismiss,
                    "x",
                    "",
                    PANEL,
                    true,
                )),
        )
}

fn overlay(panel: Div) -> Div {
    row()
        .absolute()
        .inset_0()
        .occlude()
        .justify_center()
        .bg(rgba(0x05060bb8))
        .child(enter("files-in", panel, 0))
}

impl Studio {
    pub(super) fn can_export(&self) -> bool {
        self.busy.is_none()
            && if self.session.is_some() {
                self.recorder
                    .as_ref()
                    .is_some_and(|rec| rec.live.frames > 0)
            } else {
                self.project.len() > 0
            }
    }

    pub(super) fn open_export(&mut self) {
        self.show_dialog(Dialog::Export(ExportSettings::new(self.project.format)));
    }

    pub(super) fn project_dialog(&self, cx: &Context<Self>) -> Div {
        let actions = [
            ("save-project", Cmd::SaveProject, "save", "Сохранить", MINT),
            (
                "save-as",
                Cmd::SaveProjectAs,
                "copy",
                "Сохранить как…",
                PANEL,
            ),
            (
                "open-project",
                Cmd::OpenProject,
                "folder-open",
                "Открыть…",
                PANEL,
            ),
            (
                "new-project",
                Cmd::Reset,
                "file-plus",
                "Новый проект",
                PANEL,
            ),
        ];
        let tiles =
            row()
                .justify_between()
                .children(actions.map(|(id, cmd, glyph, title, color)| {
                    button(cx, id, cmd, glyph, title, color, true)
                        .size(px(124.))
                        .flex_col()
                        .gap_3()
                        .px_1()
                        .text_center()
                }));
        overlay(file_panel("Проект", cx).child(tiles))
    }

    pub(super) fn export_dialog(&self, s: ExportSettings, cx: &Context<Self>) -> Div {
        let f = s.format;
        let wav = s.container == Container::Wav;
        let formats = screens::field("Формат файла").child(screens::option(
            cx,
            "wav",
            Cmd::ExportSettings(ExportSettings {
                container: Container::Wav,
                ..s
            }),
            "WAV",
            wav,
            true,
        ));
        #[cfg(windows)]
        let formats = {
            let rate = if matches!(f.rate, 44100 | 48000) {
                f.rate
            } else {
                48000
            };
            formats.child(screens::option(
                cx,
                "mp3",
                Cmd::ExportSettings(ExportSettings {
                    container: Container::Mp3,
                    format: Format { rate, ..f },
                    ..s
                }),
                "MP3",
                !wav,
                true,
            ))
        };
        let change = |format| Cmd::ExportSettings(ExportSettings { format, ..s });
        let mut rates = vec![44100, 48000];
        if wav {
            rates.push(96000);
            if !rates.contains(&self.project.format.rate) {
                rates.push(self.project.format.rate);
            }
        }
        let rate = screens::field("Частота").children(rates.into_iter().map(|rate| {
            screens::option(
                cx,
                ("export-rate", rate as usize),
                change(Format { rate, ..f }),
                format!("{} кГц", rate as f64 / 1000.),
                rate == f.rate,
                true,
            )
        }));
        let channels = screens::field("Каналы").children([(1, "Моно"), (2, "Стерео")].map(
            |(channels, title)| {
                screens::option(
                    cx,
                    ("export-channels", channels as usize),
                    change(Format { channels, ..f }),
                    title,
                    channels == f.channels,
                    true,
                )
            },
        ));
        let quality = if wav {
            screens::field("Разрядность").children(
                [(16, "16 бит"), (24, "24 бита"), (32, "32 float")].map(|(bits, title)| {
                    screens::option(
                        cx,
                        ("export-bits", bits as usize),
                        change(Format { bits, ..f }),
                        title,
                        bits == f.bits,
                        true,
                    )
                }),
            )
        } else {
            screens::field("Битрейт, кбит/с").children([96, 128, 192, 256, 320].map(|kbps| {
                screens::option(
                    cx,
                    ("export-bitrate", kbps as usize),
                    Cmd::ExportSettings(ExportSettings { kbps, ..s }),
                    kbps.to_string(),
                    kbps == s.kbps,
                    true,
                )
            }))
        };
        let kbps = if wav { f.bitrate() } else { f64::from(s.kbps) };
        let seconds = self.project.len() as f64 / f64::from(self.project.format.rate);
        let recording = self.recorder.is_some();
        let panel = file_panel(
            if recording {
                "Экспорт записи"
            } else {
                "Экспорт аудио"
            },
            cx,
        )
        .child(formats)
        .child(rate)
        .child(channels)
        .child(quality)
        .child(label(
            format!(
                "{kbps:.1} кбит/с   ·   {}   ·   ≈ {:.2} МБ",
                clock(seconds),
                kbps * seconds / 8000.
            ),
            13.,
            DIM,
        ))
        .child(
            row()
                .justify_end()
                .gap_2()
                .when(!recording, |el| {
                    el.child(button(
                        cx,
                        "save-copy",
                        Cmd::SaveProjectAs,
                        "",
                        "Сохранить проект…",
                        PANEL,
                        true,
                    ))
                })
                .child(gap())
                .child(button(
                    cx,
                    "cancel-export",
                    Cmd::Dismiss,
                    "",
                    "Отмена",
                    PANEL,
                    true,
                ))
                .child(button(
                    cx,
                    "export-file",
                    Cmd::Confirm,
                    "download",
                    "Экспортировать…",
                    MINT,
                    true,
                )),
        );
        overlay(panel)
    }

    pub(super) fn replace_project(&mut self, project: Project, path: Option<PathBuf>) {
        self.project = project;
        self.zoom = None;
        self.project_path = path;
        self.effects = Default::default();
        self.player = None;
        self.dragging = None;
        self.undo.clear();
        self.redo.clear();
        self.selected = 0;
        self.clip = 0;
        self.cursor = 0;
        self.dirty = false;
        self.scroll = ScrollHandle::new();
        self.page = Page::Editor;
    }

    pub(super) fn open_project(&mut self, cx: &mut Context<Self>) {
        self.player = None;
        self.busy = Some("Открытие проекта…");
        let picker = cx.prompt_for_paths_with_extension(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Открыть проект".into()),
            },
            "sonovek",
        );
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result: Result<_> = async {
                let Some(path) = picker
                    .await
                    .context("Выбор проекта прерван")?
                    .map_err(|_| anyhow::anyhow!("Не удалось открыть окно выбора проекта"))?
                    .and_then(|mut paths| paths.pop())
                else {
                    return Ok(None);
                };
                executor
                    .spawn(async move { Ok(Some((project_file::open(&path)?, path))) })
                    .await
            }
            .await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                match result {
                    Ok(Some((project, path))) => s.replace_project(project, Some(path)),
                    Err(e) => s.error(dialog::message(&e)),
                    Ok(None) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn save_file(
        &mut self,
        export: Option<ExportSettings>,
        save_as: bool,
        cx: &mut Context<Self>,
    ) {
        self.player = None;
        self.busy = Some(if export.is_some() {
            "Экспорт аудио…"
        } else {
            "Сохранение проекта…"
        });
        let mut project = self.project.clone();
        if export.is_some() && self.recorder.is_some() {
            // Match recorder playback even when this lane is muted in the mix.
            project.tracks[0].muted = false;
        }
        let extension = export.map_or("sonovek", ExportSettings::extension);
        let current = self.project_path.clone();
        let picker = if save_as || current.is_none() {
            let dir = current
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_owned)
                .or_else(|| {
                    std::env::var_os("USERPROFILE")
                        .or_else(|| std::env::var_os("HOME"))
                        .map(PathBuf::from)
                })
                .unwrap_or_default();
            let stem = current
                .as_deref()
                .and_then(Path::file_stem)
                .and_then(|s| s.to_str())
                .unwrap_or("Sonovek");
            Some(cx.prompt_for_new_path_with_extension(
                &dir,
                Some(&format!("{stem}.{extension}")),
                extension,
            ))
        } else {
            None
        };
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result: Result<_> = async {
                let path = if let Some(picker) = picker {
                    picker
                        .await
                        .context("Выбор файла прерван")?
                        .map_err(|_| anyhow::anyhow!("Не удалось открыть окно сохранения"))?
                } else {
                    current
                };
                let Some(mut path) = path else {
                    return Ok(None);
                };
                executor
                    .spawn(async move {
                        if path.extension().is_none() {
                            path.set_extension(extension);
                            ensure!(
                                !path.exists(),
                                "Файл уже существует. Выберите его с расширением .{extension}"
                            );
                        }
                        ensure!(
                            path.extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case(extension)),
                            "Укажите расширение .{extension}"
                        );
                        if let Some(settings) = export {
                            settings.write(&path, &project)?;
                        } else {
                            project_file::save(&path, &project)?;
                        }
                        Ok(Some(path))
                    })
                    .await
            }
            .await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                match result {
                    Ok(Some(path)) => {
                        s.note = Some((format!("Сохранено в {}", path.display()), false));
                        if export.is_none() {
                            s.project_path = Some(path);
                            s.dirty = false;
                        }
                    }
                    Err(e) => s.error(dialog::message(&e)),
                    Ok(None) => {
                        if let Some(settings) = export {
                            s.show_dialog(Dialog::Export(settings));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
