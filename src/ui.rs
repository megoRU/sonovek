mod art;
mod dialog;
mod editor;
mod effects;
mod files;
mod header;
mod motion;
mod recorder;
mod screens;
mod settings;

use dialog::Dialog;
use editor::Drag;
use motion::{Control, control, enter, spring};
use recorder::AfterTake;

use crate::{
    audio::{Format, Playback, Project, Track},
    recording::{self, Input, Session},
    update::{self, Status},
    wav,
};
use gpui::{prelude::*, *};
use std::{
    cell::Cell, collections::VecDeque, path::PathBuf, rc::Rc, sync::atomic::Ordering::Relaxed,
    time::Duration,
};

const BG: u32 = 0x101116;
const SURFACE: u32 = 0x1a1b22;
const PANEL: u32 = 0x23252e;
const LINE: u32 = 0x31333e;
const TEXT: u32 = 0xf6f5f8;
const DIM: u32 = 0xa2a5b6;
const ROSE: u32 = 0xff786e;
const MINT: u32 = 0x70e2c1;
const MONO_FONT: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "Consolas"
};
const COLORS: [u32; 5] = [MINT, 0xb7a1ff, ROSE, 0x82bdff, 0xf6ca7c];

fn row() -> Div {
    div().flex().flex_row().items_center()
}
fn col() -> Div {
    div().flex().flex_col()
}
fn gap() -> Div {
    div().flex_1()
}
fn label(text: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .text_size(px(size))
        .text_color(rgb(color))
        .child(text.into())
}
fn bold(text: impl Into<SharedString>, size: f32, color: u32) -> Div {
    label(text, size, color).font_weight(FontWeight::SEMIBOLD)
}
fn icon(name: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(rgb(color))
}
fn gradient(a: u32, b: u32) -> Background {
    linear_gradient(
        135.,
        linear_color_stop(rgb(a), 0.),
        linear_color_stop(rgb(b), 1.),
    )
}
fn clock(seconds: f64) -> String {
    let ms = (seconds * 1000.) as u64;
    let minutes = ms / 60000;
    let seconds = ms / 1000 % 60;
    let millis = ms % 1000;
    if minutes < 60 {
        format!("{minutes:02}:{seconds:02}.{millis:03}")
    } else {
        format!(
            "{}:{:02}:{seconds:02}.{millis:03}",
            minutes / 60,
            minutes % 60
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Settings,
    Setup,
    Recording,
    Editor,
}
#[derive(Clone, Copy)]
enum Cmd {
    Home,
    Settings,
    AutoCheck,
    Update,
    Editor,
    Setup,
    Back,
    Refresh,
    Device(i32),
    Channels(u16),
    Rate(u32),
    Bits(u16),
    Raw,
    Record,
    RecordSelected,
    SelectAll,
    Effects,
    Pause,
    Stop,
    CancelRecording,
    Open,
    ProjectMenu,
    OpenProject,
    SaveProject,
    SaveProjectAs,
    Export,
    ExportSettings(files::ExportSettings),
    Play,
    Rewind,
    Undo,
    Redo,
    Reset,
    Dismiss,
    Confirm,
    History,
    HistoryAt(usize),
    DeleteTrack(usize),
    AddTrack,
    ImportInto(usize),
    RecordInto(usize),
    Select(usize),
    Mute(usize),
    Solo(usize),
    Gain(usize, i32),
    TrimLeft,
    TrimRight,
    Split,
    Remove,
    Nudge(i32),
    SelectRange,
    CaptureNoise,
    OpenEffect(effects::Effect),
    SetEffect(effects::Effect),
    PreviewEffect(effects::Preview),
}
struct HistoryEntry {
    action: &'static str,
    project: Project,
    selected: usize,
    clip: usize,
    cursor: usize,
}

pub struct Studio {
    #[cfg(target_os = "macos")]
    titlebar_drag_pending: bool,
    auto_check: bool,
    update: Status,
    focus: FocusHandle,
    page: Page,
    return_to: Page,
    project: Project,
    project_path: Option<PathBuf>,
    undo: VecDeque<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    selected: usize,
    clip: usize,
    cursor: usize,
    player: Option<Playback>,
    inputs: Vec<Input>,
    input: usize,
    raw: bool,
    format: Format,
    session: Option<Session>,
    recorder: Option<recorder::Recorder>,
    busy: Option<&'static str>,
    note: Option<(String, bool)>,
    dialog: Option<Dialog>,
    dirty: bool,
    scroll: ScrollHandle,
    timeline: Rc<Cell<Bounds<Pixels>>>,
    zoom: Option<editor::View>,
    dragging: Option<Drag>,
    effects: effects::EffectState,
}
impl Studio {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            #[cfg(all(debug_assertions, feature = "hot-reload"))]
            crate::hmr::save_window(_window);
            let Some(view) = view.upgrade() else {
                return true;
            };
            view.update(cx, |s, cx| {
                if s.dialog.is_some() {
                    return false;
                }
                let dialog = if s.busy.is_some() {
                    Dialog::Busy
                } else if s.recorder.is_some() {
                    Dialog::Recording
                } else if s.dirty {
                    Dialog::Exit
                } else {
                    return true;
                };
                s.show_dialog(dialog);
                cx.notify();
                false
            })
        });
        cx.observe_window_activation(window, |s, w, cx| {
            if !w.is_window_active() && s.dragging.take().is_some() {
                cx.notify();
            }
        })
        .detach();
        let mut studio = Self {
            #[cfg(target_os = "macos")]
            titlebar_drag_pending: false,
            auto_check: update::auto_check(),
            update: Status::Idle,
            focus,
            page: Page::Home,
            return_to: Page::Home,
            project: Project::default(),
            project_path: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            selected: 0,
            clip: 0,
            cursor: 0,
            player: None,
            inputs: vec![],
            input: 0,
            raw: false,
            format: Format::default(),
            session: None,
            recorder: None,
            busy: None,
            note: None,
            dialog: None,
            dirty: false,
            scroll: ScrollHandle::new(),
            timeline: Rc::default(),
            zoom: None,
            dragging: None,
            effects: Default::default(),
        };
        studio.schedule_updates(cx);
        studio
    }
    fn error(&mut self, message: impl Into<String>) {
        self.note = Some((message.into(), true));
    }
    fn checkpoint(&mut self, action: &'static str) {
        self.effects.selection = None;
        self.player = None;
        self.remember_edit(action);
    }
    fn remember_edit(&mut self, action: &'static str) {
        if self.undo.len() >= 32 {
            self.undo.pop_front();
            if let Some(rec) = &mut self.recorder {
                rec.history_truncated = true;
            }
        }
        self.undo.push_back(HistoryEntry {
            action,
            project: self.project.clone(),
            selected: self.selected,
            clip: self.clip,
            cursor: self.cursor,
        });
        self.redo.clear();
        self.dirty = true;
    }
    fn travel_history(&mut self, target: usize) {
        if target > self.undo.len() + self.redo.len() || target == self.undo.len() {
            return;
        }
        self.player = None;
        self.effects.selection = None;
        self.effects.preview = None;
        while self.undo.len() != target {
            let backwards = target < self.undo.len();
            let entry = if backwards {
                self.undo.pop_back()
            } else {
                self.redo.pop()
            };
            let Some(mut entry) = entry else { break };
            std::mem::swap(&mut self.project, &mut entry.project);
            std::mem::swap(&mut self.clip, &mut entry.clip);
            std::mem::swap(&mut self.selected, &mut entry.selected);
            std::mem::swap(&mut self.cursor, &mut entry.cursor);
            if backwards {
                self.redo.push(entry);
            } else {
                self.undo.push_back(entry);
            }
        }
        if self.recorder.is_none() && !self.project.tracks.is_empty() {
            self.scroll.scroll_to_item(self.selected);
        }
        self.follow_recording();
        self.dirty = true;
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.busy = Some("Поиск микрофонов…");
        let previous = self.inputs.get(self.input).map(|d| d.id.clone());
        self.inputs.clear();
        let task = cx
            .background_executor()
            .spawn(async { recording::inputs() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                match result {
                    Ok(list) => {
                        s.input = list
                            .iter()
                            .position(|d| Some(&d.id) == previous.as_ref())
                            .unwrap_or(0);
                        s.inputs = list;
                        s.check_input();
                    }
                    Err(e) => s.error(dialog::message(&e)),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn check_input(&mut self) {
        if let Some(input) = self.inputs.get(self.input) {
            if !input.stereo {
                self.format.channels = 1;
            }
            self.raw &= input.raw;
        }
    }
    fn empty_target(&self, origin: Page) -> Option<usize> {
        let track = self.project.tracks.get(self.selected)?;
        (origin == Page::Editor && track.clips.is_empty()).then_some(self.selected)
    }
    fn open(&mut self, cx: &mut Context<Self>) {
        self.player = None;
        self.busy = Some("Открытие аудио…");
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Добавить дорожки".into()),
        });
        let mut rate = (self.project.len() > 0).then_some(self.project.format.rate);
        let target = self.empty_target(self.page);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<_> = async {
                let Some(files) = picker
                    .await
                    .map_err(|_| anyhow::anyhow!("Выбор аудиофайлов прерван"))?
                    .map_err(|_| anyhow::anyhow!("Не удалось открыть окно выбора аудиофайлов"))?
                else {
                    return Ok(None);
                };
                executor
                    .spawn(async move {
                        let mut tracks = Vec::new();
                        for path in files {
                            let (track, f) = crate::import::read(&path, rate).map_err(|e| {
                                anyhow::anyhow!(
                                    "{} — {}",
                                    path.file_name().unwrap_or_default().to_string_lossy(),
                                    dialog::import_message(&e)
                                )
                            })?;
                            rate = Some(f.rate);
                            tracks.push((track, f));
                        }
                        Ok(Some(tracks))
                    })
                    .await
            }
            .await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                match result {
                    Ok(Some(tracks)) if !tracks.is_empty() => {
                        s.checkpoint("Импорт аудио");
                        let mut target = target;
                        for (t, f) in tracks {
                            s.selected = s.project.add(t, f, target.take());
                        }
                        s.clip = 0;
                        s.scroll.scroll_to_item(s.selected);
                        s.page = Page::Editor;
                    }
                    Err(e) => s.error(dialog::message(&e)),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn play(&mut self) {
        if self.project.len() == 0 {
            return;
        }
        if self.recorder.is_some() {
            let range = self.effects.selection.clone().unwrap_or_else(|| {
                let start = if self.cursor < self.project.len() {
                    self.cursor
                } else {
                    0
                };
                start..self.project.len()
            });
            match Playback::preview(&self.project.tracks[0], None, self.format.rate, range) {
                Ok(p) => self.player = Some(p),
                Err(e) => self.error(dialog::message(&e)),
            }
            return;
        }
        if self.cursor >= self.project.len() {
            self.cursor = 0;
        }
        match Playback::start(&self.project, self.cursor) {
            Ok(p) => self.player = Some(p),
            Err(e) => self.error(dialog::message(&e)),
        }
    }
    fn act(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            self.handle_dialog(cmd, window, cx);
            return;
        }
        if self.busy.is_some() {
            return;
        }
        if self.session.is_some()
            && !matches!(
                cmd,
                Cmd::Pause | Cmd::Stop | Cmd::CancelRecording | Cmd::Export
            )
        {
            return;
        }
        self.note = None;
        self.dragging = None;
        self.effects.menu = None;
        let has = !self.project.tracks.is_empty();
        match cmd {
            Cmd::SelectRange => self.effects.select_mode = !self.effects.select_mode,
            Cmd::Effects if self.effects.selection.is_some() => {
                let size = window.viewport_size();
                self.effects.menu = Some(point(size.width - px(268.), size.height - px(342.)));
            }
            Cmd::CaptureNoise => self.capture_noise(cx),
            Cmd::OpenEffect(effect) if self.effects.selection.is_some() => {
                self.show_dialog(Dialog::Effect(effect));
            }
            Cmd::Settings => self.page = Page::Settings,
            Cmd::AutoCheck => match update::set_auto_check(!self.auto_check) {
                Ok(()) => {
                    self.auto_check = !self.auto_check;
                    self.check_automatically(cx);
                }
                Err(_) => self.error(
                    "Не удалось сохранить настройку. Проверьте права на запись в папку приложения.",
                ),
            },
            Cmd::Update => self.advance_update(cx),
            Cmd::Home => {
                self.page = Page::Home;
                self.player = None;
            }
            Cmd::Editor => self.page = Page::Editor,
            Cmd::Back => self.page = self.return_to,
            Cmd::Setup | Cmd::RecordInto(_) => {
                if let Cmd::RecordInto(i) = cmd {
                    self.select_track(i);
                }
                self.player = None;
                self.return_to = self.page;
                self.page = Page::Setup;
                if self.project.len() > 0 {
                    self.format.rate = self.project.format.rate;
                } else if !matches!(self.format.rate, 44100 | 48000 | 96000) {
                    self.format.rate = Format::default().rate;
                }
                self.refresh(cx);
            }
            Cmd::Refresh => self.refresh(cx),
            Cmd::Device(d) if !self.inputs.is_empty() => {
                self.input = (self.input as i32 + d).rem_euclid(self.inputs.len() as i32) as usize;
                self.check_input();
            }
            Cmd::Channels(ch) => self.format.channels = ch,
            Cmd::Rate(r) => self.format.rate = r,
            Cmd::Bits(b) => self.format.bits = b,
            Cmd::Raw => self.raw = !self.raw,
            Cmd::Record | Cmd::RecordSelected if !self.inputs.is_empty() => {
                self.open_recorder(matches!(cmd, Cmd::RecordSelected));
            }
            Cmd::Pause if self.session.is_some() => self.end_take(AfterTake::Pause),
            Cmd::Pause if self.recorder.is_some() => self.start_take(),
            Cmd::Stop if self.session.is_some() => self.end_take(AfterTake::Finish),
            Cmd::Stop if self.recorder.is_some() => self.leave_recorder(true),
            Cmd::CancelRecording if self.recorder.is_some() => {
                self.show_dialog(Dialog::CancelRecording);
            }
            Cmd::SelectAll if self.project.len() > 0 => {
                self.player = None;
                self.zoom = None;
                self.cursor = 0;
                self.clip = 0;
                self.effects.selection = Some(0..self.project.len());
            }
            Cmd::Open | Cmd::ImportInto(_) => {
                if let Cmd::ImportInto(i) = cmd {
                    self.select_track(i);
                }
                self.open(cx);
            }
            Cmd::ProjectMenu => self.show_dialog(Dialog::Project),
            Cmd::OpenProject if self.dirty => self.show_dialog(Dialog::ReplaceProject),
            Cmd::OpenProject => self.open_project(cx),
            Cmd::SaveProject | Cmd::SaveProjectAs => {
                self.save_file(None, matches!(cmd, Cmd::SaveProjectAs), cx)
            }
            Cmd::Export if self.can_export() => {
                if self.session.is_some() {
                    self.end_take(AfterTake::Export);
                } else {
                    self.open_export();
                }
            }
            Cmd::Rewind => {
                self.player = None;
                if self.recorder.is_some() {
                    self.effects.selection = None;
                }
                self.zoom = None;
                self.cursor = 0;
                self.clip = 0;
            }
            Cmd::Play => {
                if self.player.take().is_none() {
                    self.play()
                }
            }
            Cmd::History => self.show_dialog(Dialog::History),
            Cmd::DeleteTrack(i) if i < self.project.tracks.len() => {
                self.show_dialog(Dialog::DeleteTrack(i))
            }
            Cmd::Undo => self.travel_history(self.undo.len().saturating_sub(1)),
            Cmd::Redo => self.travel_history(self.undo.len() + 1),
            Cmd::Reset => self.show_dialog(Dialog::Reset),
            Cmd::AddTrack => {
                self.checkpoint("Добавление дорожки");
                self.selected = self.project.tracks.len();
                self.clip = 0;
                self.project.tracks.push(Track {
                    name: format!("Дорожка {:02}", self.selected + 1),
                    ..Track::default()
                });
                self.scroll.scroll_to_bottom();
            }
            Cmd::Select(i) => self.select_track(i),
            Cmd::Solo(i) | Cmd::Mute(i) | Cmd::Gain(i, _) => {
                self.remember_edit(match cmd {
                    Cmd::Solo(_) => "Соло",
                    Cmd::Mute(_) => "Заглушение дорожки",
                    _ => "Громкость дорожки",
                });
                self.select_track(i);
                let t = &mut self.project.tracks[i];
                match cmd {
                    Cmd::Solo(_) => t.solo = !t.solo,
                    Cmd::Mute(_) => t.muted = !t.muted,
                    Cmd::Gain(_, d) => t.gain_db = (t.gain_db + d).clamp(-60, 12),
                    _ => {}
                }
                if let Some(player) = &self.player {
                    if self.recorder.is_some() {
                        player.update_preview_gain(t);
                    } else {
                        player.update_gains(&self.project);
                    }
                }
            }
            Cmd::Remove if self.recorder.is_some() => {
                if let Some(range) = self.effects.selection.clone() {
                    self.checkpoint("Удаление выделения");
                    self.project.tracks[0].delete_range(range.clone());
                    self.cursor = range.start.min(self.project.len());
                    self.clip = self.project.tracks[0]
                        .clip_at(self.cursor)
                        .unwrap_or_else(|| self.project.tracks[0].clips.len().saturating_sub(1));
                }
            }
            Cmd::Remove if has => {
                if self.project.tracks[self.selected].clips.len() > 1 {
                    self.checkpoint("Удаление клипа");
                    self.project.tracks[self.selected].clips.remove(self.clip);
                } else {
                    self.show_dialog(Dialog::DeleteTrack(self.selected));
                }
            }
            Cmd::Nudge(d) if has && !self.project.tracks[self.selected].clips.is_empty() => {
                self.checkpoint("Сдвиг клипа");
                let t = &mut self.project.tracks[self.selected];
                let start = t.clips[self.clip]
                    .start
                    .saturating_add_signed(d as isize * self.project.format.rate as isize / 10);
                t.move_clip(self.clip, start);
            }
            Cmd::Split | Cmd::TrimLeft | Cmd::TrimRight
                if has && let Some(i) = self.project.tracks[self.selected].cut_at(self.cursor) =>
            {
                self.checkpoint(match cmd {
                    Cmd::Split => "Разделение клипа",
                    Cmd::TrimLeft => "Обрезка слева",
                    _ => "Обрезка справа",
                });
                let t = &mut self.project.tracks[self.selected];
                self.clip = i;
                match cmd {
                    Cmd::TrimLeft => t.clips[i].trim_start(self.cursor),
                    Cmd::TrimRight => t.clips[i].trim_end(self.cursor),
                    _ => {
                        if let Some(right) = t.split(self.cursor) {
                            self.clip = right;
                        }
                    }
                }
            }
            _ => {}
        }
        self.selected = self
            .selected
            .min(self.project.tracks.len().saturating_sub(1));
        if self.recorder.is_none() {
            self.cursor = self.cursor.min(self.project.len());
        }
        self.clip = self.clip.min(
            self.project
                .tracks
                .get(self.selected)
                .map_or(0, |t| t.clips.len().saturating_sub(1)),
        );
        cx.notify();
    }
    fn select_track(&mut self, i: usize) {
        if self.selected != i {
            self.effects.selection = None;
            self.selected = i;
            self.clip = self.project.tracks[i].clip_at(self.cursor).unwrap_or(0);
        }
    }
    fn tick(&mut self, window: &mut Window) {
        if let Some(p) = &self.player {
            let position = p.cursor.load(Relaxed);
            let end = if self.effects.preview.is_some() {
                self.effects.selection.as_ref().map_or(0, |range| range.end)
            } else {
                let end = if self.recorder.is_some() {
                    self.effects
                        .selection
                        .as_ref()
                        .map_or(self.project.len(), |r| r.end)
                } else {
                    self.project.len()
                };
                self.cursor = position.min(end);
                end
            };
            if let Ok(e) = p.errors.try_recv() {
                self.error(dialog::message(&e));
                self.player = None;
            } else if position >= end {
                self.player = None;
            }
            if self.player.is_none() {
                self.effects.preview = None;
            }
        }
        let following = self.session.is_some() || self.player.is_some();
        self.poll_recording();
        if following && self.effects.preview.is_none() {
            self.follow_recording();
        }
        if matches!(self.dialog, Some(Dialog::Busy)) && self.busy.is_none()
            || matches!(
                self.dialog,
                Some(Dialog::Recording | Dialog::CancelRecording)
            ) && self.recorder.is_none()
        {
            self.dialog = None;
        }
        if self.session.is_some() || self.player.is_some() {
            window.request_animation_frame();
        }
    }
    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if e.is_held {
            return;
        }
        let key = e.keystroke.key.as_str();
        if self.effects.menu.take().is_some() {
            cx.notify();
            return;
        }
        if self.dialog.is_some() {
            if key == "escape" {
                self.act(Cmd::Dismiss, w, cx);
            }
            return;
        }
        let ctrl = e.keystroke.modifiers.control || e.keystroke.modifiers.platform;
        let cmd = match (self.page, key, ctrl) {
            (Page::Home | Page::Editor, "r", false) => Cmd::Setup,
            (Page::Home, "e", false) => Cmd::Editor,
            (Page::Home | Page::Editor, "o", true) if e.keystroke.modifiers.shift => {
                Cmd::OpenProject
            }
            (Page::Home | Page::Editor, "o", true) => Cmd::Open,
            (Page::Setup, "escape", _) => Cmd::Back,
            (Page::Setup, "enter", _) => Cmd::Record,
            (Page::Recording, "space", _) if self.player.is_some() => Cmd::Play,
            (Page::Recording, "space" | "r", false) => Cmd::Pause,
            (Page::Recording, "a", true) => Cmd::SelectAll,
            (Page::Recording, "enter", _) => Cmd::Stop,
            (Page::Recording, "escape", _) => Cmd::CancelRecording,
            (Page::Editor | Page::Settings, "escape", _) => Cmd::Home,
            (Page::Editor, "space", _) => Cmd::Play,
            (Page::Recording | Page::Editor, "home", _) => Cmd::Rewind,
            (Page::Editor, "t", true) => Cmd::AddTrack,
            (Page::Recording | Page::Editor, "delete", _) => Cmd::Remove,
            (Page::Editor, "s", true) if e.keystroke.modifiers.shift => Cmd::SaveProjectAs,
            (Page::Editor, "s", true) => Cmd::SaveProject,
            (Page::Recording | Page::Editor, "e", true) => Cmd::Export,
            (Page::Recording | Page::Editor, "s", false) => Cmd::Split,
            (Page::Recording | Page::Editor, "z", true) if e.keystroke.modifiers.shift => Cmd::Redo,
            (Page::Recording | Page::Editor, "z", true) => Cmd::Undo,
            (Page::Recording | Page::Editor, "y", true) => Cmd::Redo,
            _ => return,
        };
        self.act(cmd, w, cx);
    }
}

fn button(
    cx: &Context<Studio>,
    id: impl Into<ElementId>,
    cmd: Cmd,
    icon_name: &'static str,
    text: &'static str,
    accent: u32,
    enabled: bool,
) -> Control {
    let toggle = matches!(cmd, Cmd::Mute(_) | Cmd::Solo(_));
    let selected = toggle && accent != PANEL;
    let accent = match cmd {
        Cmd::Mute(_) => ROSE,
        Cmd::Solo(_) => MINT,
        _ => accent,
    };
    let highlight = if accent == ROSE { 0xff938b } else { 0x9af6db };
    let body = row()
        .id(id)
        .flex_none()
        .justify_center()
        .gap_2()
        .px_3()
        .h(px(36.))
        .rounded(px(9.))
        .when(enabled, |el| {
            el.cursor_pointer()
                .on_click(cx.listener(move |s, _, w, cx| s.act(cmd, w, cx)))
        });
    control(body, enabled, selected, move |el, hover, active| {
        let tint = if toggle {
            active
        } else {
            AnimationPhase::from(accent != PANEL)
        };
        let base = tint.interpolate(rgb(PANEL), rgb(accent));
        let over = tint.interpolate(rgb(0x363945), rgb(highlight));
        let ink = tint.interpolate(rgb(TEXT), rgb(BG));
        el.bg(hover.interpolate(base, over))
            .when(!icon_name.is_empty(), |el| {
                let glyph = icon(icon_name, 16., TEXT).text_color(ink);
                if matches!(cmd, Cmd::Play | Cmd::Pause | Cmd::Mute(_)) {
                    el.child(glyph.with_animation(
                        icon_name,
                        Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                        |icon, t| {
                            icon.relative()
                                .top(px(3. * (1. - t)))
                                .opacity(0.45 + t * 0.55)
                        },
                    ))
                } else {
                    el.child(glyph)
                }
            })
            .when(!text.is_empty(), |el| {
                el.child(bold(text, 13., TEXT).text_color(ink))
            })
    })
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(all(debug_assertions, feature = "hot-reload"))]
        return crate::hmr::render(Self::render_content, self, window, cx);
        #[cfg(not(all(debug_assertions, feature = "hot-reload")))]
        self.render_content(window, cx)
    }
}

impl Studio {
    pub(crate) fn can_restart(&self) -> bool {
        !self.dirty && self.recorder.is_none() && self.busy.is_none() && self.dialog.is_none()
    }

    #[cfg_attr(all(debug_assertions, feature = "hot-reload"), inline(never))]
    pub(crate) fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.tick(window);
        let body = match self.page {
            Page::Home => self.home(cx),
            Page::Settings => self.settings(cx),
            Page::Setup => self.setup(cx),
            Page::Recording => self.recording(cx),
            Page::Editor => self.editor(cx),
        };
        // The home illustrations animate in place. Translating their parent would
        // re-snap the entire grid of thin bars on every frame at fractional DPI.
        let body = body.flex_1().min_h_0();
        let body = if self.page == Page::Home {
            body.into_any_element()
        } else {
            body.with_animation(
                ("page", self.page as usize),
                Animation::new(Duration::from_millis(250)).with_easing(ease_out_quint()),
                |el, t| {
                    el.relative()
                        .top(px(8. * (1. - t)))
                        .opacity(0.35 + 0.65 * t)
                },
            )
            .into_any_element()
        };
        col()
            .size_full()
            .relative()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .when(!cfg!(target_os = "macos"), |el| el.font_family("Segoe UI"))
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(self.header(window, cx))
            .child(body)
            .when_some(
                self.busy
                    .map(|b| (b.to_string(), false))
                    .or_else(|| self.note.clone())
                    .filter(|_| !matches!(self.dialog, Some(Dialog::Effect(_)))),
                |el, (msg, error)| {
                    let color = if error { ROSE } else { MINT };
                    let dismiss = self.busy.is_none();
                    let bottom = if matches!(self.page, Page::Editor | Page::Recording) {
                        74.
                    } else {
                        14.
                    };
                    let status = row()
                        .id("status")
                        .occlude()
                        .max_w(px(640.))
                        .py_3()
                        .px_4()
                        .gap_3()
                        .rounded_lg()
                        .border_1()
                        .child(
                            row()
                                .size(px(30.))
                                .flex_none()
                                .rounded(px(9.))
                                .justify_center()
                                .bg(rgb(color).opacity(0.12))
                                .child(icon(
                                    if error { "circle-alert" } else { "info" },
                                    17.,
                                    color,
                                )),
                        )
                        .child(label(msg, 13., TEXT).min_w_0().line_height(px(19.)))
                        .when(dismiss, |e| {
                            e.cursor_pointer()
                                .child(icon("x", 14., DIM))
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.note = None;
                                    cx.notify();
                                }))
                        });
                    let status = if dismiss {
                        control(status, true, false, move |el, hover, _| {
                            el.bg(hover.interpolate(rgb(PANEL), rgb(LINE)))
                                .border_color(hover.interpolate(rgb(LINE), rgb(color)))
                        })
                        .into_any_element()
                    } else {
                        status
                            .bg(rgb(PANEL))
                            .border_color(rgb(LINE))
                            .into_any_element()
                    };
                    el.child(
                        row()
                            .absolute()
                            .left(px(36.))
                            .right(px(36.))
                            .justify_center()
                            .child(status)
                            .with_animation(
                                ("status-in", dismiss as usize),
                                Animation::new(Duration::from_millis(200))
                                    .with_easing(ease_out_quint()),
                                move |el, t| el.bottom(px(bottom - 12. * (1. - t))).opacity(t),
                            ),
                    )
                },
            )
            .when_some(self.effects.menu, |el, point| {
                el.child(self.effect_menu(point, cx))
            })
            .when_some(self.dialog, |el, dialog| {
                el.child(self.dialog_view(dialog, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::clock;

    #[test]
    fn clock_keeps_hours_on_long_takes() {
        assert_eq!(clock(3599.5), "59:59.500");
        assert_eq!(clock(3600.), "1:00:00.000");
        assert_eq!(clock(100. * 3600. + 65.25), "100:01:05.250");
    }
}
