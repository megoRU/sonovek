mod art;
mod editor;
mod header;
mod motion;
mod screens;
mod settings;

use motion::{Control, control, enter, spring};

use crate::{
    audio::{Format, Playback, Project},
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
    let ms = (seconds * 1000.) as usize;
    format!("{:02}:{:02}.{:03}", ms / 60000, ms / 1000 % 60, ms % 1000)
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
    Pause,
    Stop,
    Open,
    Export,
    Play,
    Rewind,
    Undo,
    Redo,
    Reset,
    Select(usize),
    Mute(usize),
    Solo(usize),
    Gain(usize, i32),
    TrimLeft,
    TrimRight,
    Split,
    Remove,
    Nudge(i32),
}
pub struct Studio {
    auto_check: bool,
    update: Status,
    focus: FocusHandle,
    page: Page,
    return_to: Page,
    project: Project,
    undo: VecDeque<Project>,
    redo: Vec<Project>,
    selected: usize,
    cursor: usize,
    player: Option<Playback>,
    inputs: Vec<Input>,
    input: usize,
    raw: bool,
    format: Format,
    session: Option<Session>,
    levels: VecDeque<f32>,
    elapsed: f64,
    busy: Option<&'static str>,
    note: Option<(String, bool)>,
    dirty: bool,
    scroll: ScrollHandle,
    timeline: Rc<Cell<Bounds<Pixels>>>,
    dragging: Option<(usize, f32, usize, bool, usize)>,
}
impl Studio {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            #[cfg(all(debug_assertions, feature = "hot-reload"))]
            crate::hmr::save_window(window);
            let Some(view) = view.upgrade() else {
                return true;
            };
            let state = view.read(cx);
            if state.session.is_some() || state.busy.is_some() {
                let _prompt = window.prompt(
                    PromptLevel::Info,
                    "Сначала завершите запись или обработку",
                    None,
                    &["OK"],
                    cx,
                );
                return false;
            }
            if !state.dirty {
                return true;
            }
            let answer = confirm_discard(window, cx);
            window
                .spawn(cx, async move |cx| {
                    if answer.await {
                        let _ = cx.update(|window, _| window.remove_window());
                    }
                })
                .detach();
            false
        });
        let mut studio = Self {
            auto_check: update::auto_check(),
            update: Status::Idle,
            focus,
            page: Page::Home,
            return_to: Page::Home,
            project: Project::default(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            selected: 0,
            cursor: 0,
            player: None,
            inputs: vec![],
            input: 0,
            raw: false,
            format: Format::default(),
            session: None,
            levels: VecDeque::new(),
            elapsed: 0.,
            busy: None,
            note: None,
            dirty: false,
            scroll: ScrollHandle::new(),
            timeline: Rc::default(),
            dragging: None,
        };
        studio.schedule_updates(cx);
        studio
    }
    fn error(&mut self, e: impl std::fmt::Display) {
        self.note = Some((format!("{e:#}"), true));
    }
    fn checkpoint(&mut self) {
        self.player = None;
        self.remember_edit();
    }
    fn remember_edit(&mut self) {
        if self.undo.len() >= 32 {
            self.undo.pop_front();
        }
        self.undo.push_back(self.project.clone());
        self.redo.clear();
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
                    Err(e) => s.error(e),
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
    fn open(&mut self, cx: &mut Context<Self>) {
        self.player = None;
        self.busy = Some("Открытие WAV…");
        let picker = cx.prompt_for_paths_with_extension(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Добавить дорожки".into()),
            },
            "wav",
        );
        let mut rate = (!self.project.tracks.is_empty()).then_some(self.project.format.rate);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<_> = async {
                let Some(files) = picker.await?? else {
                    return Ok(None);
                };
                executor
                    .spawn(async move {
                        let mut tracks = Vec::new();
                        for path in files {
                            let (track, f) = wav::read(&path, rate)
                                .map_err(|e| anyhow::anyhow!("{} — {e:#}", path.display()))?;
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
                        s.checkpoint();
                        for (t, f) in tracks {
                            s.project.add(t, f);
                        }
                        s.selected = s.project.tracks.len() - 1;
                        s.scroll.scroll_to_bottom();
                        s.page = Page::Editor;
                    }
                    Err(e) => s.error(e),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn export(&mut self, cx: &mut Context<Self>) {
        self.player = None;
        self.busy = Some("Экспорт WAV…");
        let project = self.project.clone();
        let dir = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_default();
        let picker = cx.prompt_for_new_path_with_extension(&dir, Some("Sonovek.wav"), "wav");
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<_> = async {
                let Some(mut path) = picker.await?? else {
                    return Ok(None);
                };
                if path.extension().is_none() {
                    path.set_extension("wav");
                    anyhow::ensure!(
                        !path.exists(),
                        "Файл уже существует. Выберите его с расширением .wav"
                    );
                }
                executor
                    .spawn(async move {
                        wav::write(&path, &project)?;
                        Ok(Some(path))
                    })
                    .await
            }
            .await;
            let _ = this.update(cx, |s, cx| {
                s.busy = None;
                match result {
                    Ok(Some(path)) => {
                        // A mixdown cannot restore separate tracks or muted audio.
                        s.dirty =
                            s.project.tracks.len() > 1 || s.project.tracks.iter().any(|t| t.muted);
                        s.note = Some((format!("Сохранено в {}", path.display()), false));
                    }
                    Err(e) => s.error(e),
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
        if self.cursor >= self.project.len() {
            self.cursor = 0;
        }
        match Playback::start(&self.project, self.cursor) {
            Ok(p) => self.player = Some(p),
            Err(e) => self.error(e),
        }
    }
    fn act(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.note = None;
        self.dragging = None;
        let has = !self.project.tracks.is_empty();
        match cmd {
            Cmd::Settings => self.page = Page::Settings,
            Cmd::AutoCheck => match update::set_auto_check(!self.auto_check) {
                Ok(()) => {
                    self.auto_check = !self.auto_check;
                    self.check_automatically(cx);
                }
                Err(e) => self.error(format!("Не удалось сохранить настройку — {e}")),
            },
            Cmd::Update => self.advance_update(cx),
            Cmd::Home => {
                self.page = Page::Home;
                self.player = None;
            }
            Cmd::Editor => self.page = Page::Editor,
            Cmd::Back => self.page = self.return_to,
            Cmd::Setup => {
                self.player = None;
                self.return_to = self.page;
                self.page = Page::Setup;
                if has {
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
            Cmd::Record if !self.inputs.is_empty() => {
                self.levels.clear();
                self.elapsed = 0.;
                self.session = Some(Session::start(
                    self.inputs[self.input].clone(),
                    self.format,
                    self.raw,
                    format!("Запись {:02}", self.project.tracks.len() + 1),
                ));
                self.page = Page::Recording;
            }
            Cmd::Pause => {
                if let Some(s) = &self.session {
                    s.control.pause.fetch_xor(true, Relaxed);
                }
            }
            Cmd::Stop => {
                if let Some(s) = &self.session {
                    s.control.stop.store(true, Relaxed);
                    self.busy = Some("Подготовка дорожки…");
                }
            }
            Cmd::Open => self.open(cx),
            Cmd::Export if has => self.export(cx),
            Cmd::Rewind => {
                self.player = None;
                self.cursor = 0;
            }
            Cmd::Play => {
                if self.player.take().is_none() {
                    self.play()
                }
            }
            Cmd::Undo | Cmd::Redo => {
                let prev = if matches!(cmd, Cmd::Undo) {
                    self.undo.pop_back()
                } else {
                    self.redo.pop()
                };
                if let Some(p) = prev {
                    self.player = None;
                    let old = std::mem::replace(&mut self.project, p);
                    if matches!(cmd, Cmd::Undo) {
                        self.redo.push(old)
                    } else {
                        self.undo.push_back(old)
                    }
                    self.dirty = true;
                }
            }
            Cmd::Reset => {
                self.player = None;
                let answer = confirm_discard(window, cx);
                cx.spawn(async move |this, cx| {
                    if answer.await {
                        let _ = this.update(cx, |s, cx| {
                            s.project = Project::default();
                            s.undo.clear();
                            s.redo.clear();
                            s.selected = 0;
                            s.cursor = 0;
                            s.dirty = false;
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Cmd::Select(i) => self.selected = i,
            Cmd::Solo(i) | Cmd::Mute(i) | Cmd::Gain(i, _) => {
                self.remember_edit();
                self.selected = i;
                let t = &mut self.project.tracks[i];
                match cmd {
                    Cmd::Solo(_) => t.solo = !t.solo,
                    Cmd::Mute(_) => t.muted = !t.muted,
                    Cmd::Gain(_, d) => t.gain_db = (t.gain_db + d).clamp(-60, 12),
                    _ => {}
                }
                if let Some(player) = &self.player {
                    player.update_gains(&self.project);
                }
            }
            Cmd::Remove if has => {
                self.checkpoint();
                self.project.tracks.remove(self.selected);
            }
            Cmd::Nudge(d) if has => {
                self.checkpoint();
                let t = &mut self.project.tracks[self.selected];
                t.start = t
                    .start
                    .saturating_add_signed(d as isize * self.project.format.rate as isize / 10);
            }
            Cmd::Split | Cmd::TrimLeft | Cmd::TrimRight
                if has && self.project.tracks[self.selected].contains_cut(self.cursor) =>
            {
                self.checkpoint();
                let t = &mut self.project.tracks[self.selected];
                match cmd {
                    Cmd::TrimLeft => t.trim_start(self.cursor),
                    Cmd::TrimRight => t.trim_end(self.cursor),
                    _ => {
                        let mut right = t.clone();
                        right.trim_start(self.cursor);
                        t.trim_end(self.cursor);
                        self.selected += 1;
                        self.project.tracks.insert(self.selected, right);
                        self.scroll.scroll_to_item(self.selected);
                    }
                }
            }
            _ => {}
        }
        self.selected = self
            .selected
            .min(self.project.tracks.len().saturating_sub(1));
        self.cursor = self.cursor.min(self.project.len());
        cx.notify();
    }
    fn tick(&mut self, window: &mut Window) {
        if let Some(p) = &self.player {
            self.cursor = p.cursor.load(Relaxed);
            if let Ok(e) = p.errors.try_recv() {
                self.error(e);
                self.player = None;
            } else if self.cursor >= self.project.len() {
                self.player = None;
            }
        }
        if let Some(s) = &self.session {
            loop {
                match s.events.try_recv() {
                    Ok(recording::Event::Level(sec, peak)) => {
                        self.elapsed = sec;
                        if self.levels.len() >= 160 {
                            self.levels.pop_front();
                        }
                        self.levels.push_back(peak);
                    }
                    Ok(recording::Event::Finished(result)) => {
                        self.session = None;
                        self.busy = None;
                        match result {
                            Err(e) => {
                                self.page = Page::Setup;
                                self.error(e);
                            }
                            Ok((mut t, warning)) => {
                                self.checkpoint();
                                t.start = self.cursor;
                                self.project.add(t, self.format);
                                self.selected = self.project.tracks.len() - 1;
                                self.page = Page::Editor;
                                self.scroll.scroll_to_bottom();
                                if let Some(w) = warning {
                                    self.error(w);
                                }
                            }
                        }
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.session = None;
                        self.busy = None;
                        self.page = Page::Setup;
                        self.error("Поток записи прерван");
                        break;
                    }
                    Err(_) => break,
                }
            }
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
        let ctrl = e.keystroke.modifiers.control || e.keystroke.modifiers.platform;
        let cmd = match (self.page, key, ctrl) {
            (Page::Home | Page::Editor, "r", false) => Cmd::Setup,
            (Page::Home, "e", false) => Cmd::Editor,
            (Page::Home | Page::Editor, "o", true) => Cmd::Open,
            (Page::Setup, "escape", _) => Cmd::Back,
            (Page::Setup, "enter", _) => Cmd::Record,
            (Page::Recording, "space", _) => Cmd::Pause,
            (Page::Recording, "enter", _) => Cmd::Stop,
            (Page::Editor | Page::Settings, "escape", _) => Cmd::Home,
            (Page::Editor, "space", _) => Cmd::Play,
            (Page::Editor, "home", _) => Cmd::Rewind,
            (Page::Editor, "delete", _) => Cmd::Remove,
            (Page::Editor, "s", true) => Cmd::Export,
            (Page::Editor, "s", false) => Cmd::Split,
            (Page::Editor, "z", true) => Cmd::Undo,
            (Page::Editor, "y", true) => Cmd::Redo,
            _ => return,
        };
        self.act(cmd, w, cx);
    }
}
fn confirm_discard(w: &mut Window, cx: &mut App) -> impl Future<Output = bool> + use<> {
    let prompt = w.prompt(
        PromptLevel::Warning,
        "Закрыть проект?",
        Some("Дорожки и несохранённые изменения будут потеряны."),
        &[
            PromptButton::cancel("Отмена"),
            PromptButton::new("Закрыть проект"),
        ],
        cx,
    );
    async move { matches!(prompt.await, Ok(1)) }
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
        !self.dirty && self.session.is_none() && self.busy.is_none()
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
            .font_family("Segoe UI")
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(self.header(window, cx))
            .child(body)
            .when_some(
                self.busy
                    .map(|b| (b.to_string(), false))
                    .or_else(|| self.note.clone()),
                |el, (msg, error)| {
                    let color = if error { ROSE } else { MINT };
                    let dismiss = self.busy.is_none();
                    let status = row()
                        .id("status")
                        .max_w(px(840.))
                        .py_2()
                        .px_4()
                        .gap_3()
                        .rounded_lg()
                        .border_1()
                        .child(icon(
                            if error { "circle-alert" } else { "info" },
                            16.,
                            color,
                        ))
                        .child(label(msg, 13., TEXT).min_w_0())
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
                                |el, t| el.bottom(px(14. * t)).opacity(t),
                            ),
                    )
                },
            )
    }
}
