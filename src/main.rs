#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod details;
mod keyboard;
mod lesson;
mod lesson_file;
mod library;
mod mcp;
mod note;
mod pipe;
mod recorder;
mod settings;

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    Anchor, Anchored, Animation, AnimationExt, AnyView, App, Bounds, Context, Deferred, Div,
    Entity, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathPromptOptions, Pixels,
    Point, SharedString, Stateful, Task, TitlebarOptions, Window, WindowBounds, WindowHandle,
    WindowOptions, anchored, canvas, deferred, div, point, prelude::*, px, relative, rgb, size,
};
use gpui_platform::application;
use rustysynth::SoundFont;
use serde::Serialize;
use tokio::sync::mpsc::UnboundedSender;

use audio::AudioEngine;
use details::DetailsWindow;
use keyboard::{BLACK_KEY_HEIGHT, Key};
use lesson::{Exercise, ExerciseReport, Feedback, Lesson, Outcome, PlayedReport};
use lesson_file::LoadedLesson;
use mcp::{Demo, Event, Highlight, HighlightReport, Waiting};
use note::Note;
use recorder::{Recording, Take};
use settings::{Settings, SettingsWindow};

const DEMO_VELOCITY: u8 = 85;
/// Сколько последних нот видно в `get_state`.
const RECENT_NOTES: usize = 30;

const BLUE: u32 = 0x89b4fa;
const GREEN: u32 = 0x7bc275;
const YELLOW: u32 = 0xf2cd60;
const RED: u32 = 0xeb6f7e;
const MUTED: u32 = 0xa6adc8;
/// Пунктир вокруг следующей клавиши: виден и на белой, и на чёрной, и на зелёной.
const NEXT: u32 = 0xf76707;

/// Сколько название клавиши видно после отпускания и сколько потом гаснет.
const POPUP_HOLD: Duration = Duration::from_secs(3);
const POPUP_FADE: Duration = Duration::from_millis(600);

/// Текст и подсветка, которые попросил показать ИИ.
#[derive(Default)]
struct Board {
    text: Option<SharedString>,
    highlights: Vec<Highlight>,
}

/// Идущий пример.
struct Playback {
    sounding: Vec<u8>,
    show_keys: bool,
    _task: Task<()>,
}

/// Название нажатой клавиши над ней.
struct Popup {
    note: Note,
    fading: bool,
    /// Гасит и убирает название после отпускания.
    _task: Option<Task<()>>,
}

/// Ответ на `get_state`.
#[derive(Serialize)]
struct State {
    range: [String; 2],
    note_names: Vec<&'static str>,
    /// Подписаны ли все клавиши: тогда ученик видит названия без подсказки.
    all_keys_labeled: bool,
    sound: bool,
    exercise: Option<ExerciseReport>,
    /// Текст над клавиатурой, который показал ИИ.
    text: Option<String>,
    /// Подсветка в том виде, в каком её принимает highlight_keys.
    highlighted_keys: Vec<HighlightReport>,
    recent_notes: Vec<PlayedReport>,
}

struct ActiveRecording {
    recording: Recording,
    started: Instant,
    /// Раз в секунду обновляет счётчик времени на экране.
    _ticker: Task<()>,
}

/// Окно, которое ещё открывается.
type Opening<W> = Task<anyhow::Result<WindowHandle<W>>>;

/// Окно, которое открывается из основного и существует в одном экземпляре.
struct ExtraWindow<W> {
    handle: Option<WindowHandle<W>>,
    /// Уже открывается: второй щелчок не должен создать ещё одно.
    opening: bool,
}

impl<W> Default for ExtraWindow<W> {
    fn default() -> Self {
        Self {
            handle: None,
            opening: false,
        }
    }
}

struct Piano {
    keys: Vec<Key>,
    keyboard_bounds: Rc<Cell<Bounds<Pixels>>>,
    pressed: Option<u8>,
    pedal: bool,
    font: Option<Arc<SoundFont>>,
    engine: Option<AudioEngine>,
    recording: Option<ActiveRecording>,
    /// Последняя запись. Остаётся в памяти, пока не начата следующая.
    take: Option<Arc<Take>>,
    saving: bool,
    status: SharedString,
    settings: Settings,
    settings_window: ExtraWindow<SettingsWindow>,
    details_window: ExtraWindow<DetailsWindow>,
    /// Диалог выбора урока уже на экране.
    choosing_lesson: bool,
    lesson: Lesson,
    board: Board,
    /// Последний пример, чтобы ученик мог его повторить.
    demo: Option<Demo>,
    playback: Option<Playback>,
    popup: Option<Popup>,
    ai_connected: bool,
    /// Ученик отключил ИИ: связь остаётся, но его просьбы отклоняются.
    ai_off: bool,
    ai_menu: bool,
    waiting: Arc<Waiting>,
    /// Сюда отправляются события для ИИ.
    events: UnboundedSender<Event>,
}

impl Piano {
    fn new(cx: &mut Context<Self>) -> Self {
        let font = cx.background_spawn(async { audio::load_sound_font() });
        cx.spawn(async move |this, cx| {
            let font = font.await;
            this.update(cx, |this, cx| {
                match font {
                    Ok(font) => {
                        this.font = Some(font);
                        this.status = "".into();
                        this.ensure_engine();
                    }
                    Err(error) => this.status = format!("Нет звука: {error:#}").into(),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();

        let waiting = Arc::new(Waiting::default());
        let (jobs, events) = mcp::start(waiting.clone());
        Self::serve(jobs, cx);

        Self {
            keys: keyboard::keys(),
            keyboard_bounds: Rc::default(),
            pressed: None,
            pedal: false,
            font: None,
            engine: None,
            recording: None,
            take: None,
            saving: false,
            status: "Загружаю рояль…".into(),
            settings: Settings::load(),
            settings_window: ExtraWindow::default(),
            details_window: ExtraWindow::default(),
            choosing_lesson: false,
            lesson: Lesson::default(),
            board: Board::default(),
            demo: None,
            playback: None,
            popup: None,
            ai_connected: false,
            ai_off: false,
            ai_menu: false,
            waiting,
            events,
        }
    }

    /// Выполняет просьбы ИИ.
    fn serve(mut jobs: mcp::Jobs, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Some(job) = jobs.recv().await {
                let done = this.update(cx, |this, cx| {
                    job(this, cx);
                    cx.notify();
                });
                if done.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn state(&self) -> State {
        State {
            range: [keyboard::FIRST_KEY, keyboard::LAST_KEY].map(|key| Note::from_midi(key).id()),
            note_names: self.settings.note_names.describe(),
            all_keys_labeled: self.settings.label_all_keys,
            sound: self.engine.as_ref().is_some_and(|engine| !engine.failed()),
            exercise: self.lesson.exercise_report(),
            text: self.board.text.as_ref().map(ToString::to_string),
            highlighted_keys: self
                .board
                .highlights
                .iter()
                .map(Highlight::report)
                .collect(),
            recent_notes: self.lesson.recent(RECENT_NOTES),
        }
    }

    fn show_text(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        self.board.text = text.map(Into::into);
        cx.notify();
    }

    /// Подсвечивает клавиши вместо прежних или, если `keep`, вместе с ними.
    fn highlight(&mut self, new: Vec<Highlight>, keep: bool, cx: &mut Context<Self>) {
        let old = &mut self.board.highlights;
        old.retain(|old| keep && new.iter().all(|new| new.note.midi != old.note.midi));
        old.extend(new);
        cx.notify();
    }

    fn start_exercises(&mut self, series: Vec<Exercise>, cx: &mut Context<Self>) {
        self.board = Board::default();
        self.lesson.start(series);
        // Здесь могло остаться название урока из файла.
        self.status = "Задания от ИИ".into();
        cx.notify();
    }

    fn stop_exercises(&mut self, cx: &mut Context<Self>) -> Vec<Outcome> {
        cx.notify();
        self.lesson.stop()
    }

    fn poll(&mut self, last: bool) -> Result<Outcome, Option<Duration>> {
        self.lesson.poll(last)
    }

    fn play_demo(&mut self, demo: Demo, cx: &mut Context<Self>) -> Result<(), String> {
        if self.font.is_none() {
            return Err(format!("звука нет: {}", self.status));
        }
        if self.ensure_engine().is_none() {
            return Err(self.status.to_string());
        }
        self.stop_demo();
        self.demo = Some(demo.clone());
        let show_keys = demo.show_keys;
        let task = cx.spawn(async move |this, cx| {
            for (notes, duration) in demo.chords {
                if this
                    .update(cx, |this, cx| this.sound_demo(notes, cx))
                    .is_err()
                {
                    return;
                }
                cx.background_executor().timer(duration).await;
            }
            this.update(cx, |this, cx| {
                this.sound_demo(Vec::new(), cx);
                this.playback = None;
            })
            .ok();
        });
        self.playback = Some(Playback {
            sounding: Vec::new(),
            show_keys,
            _task: task,
        });
        cx.notify();
        Ok(())
    }

    /// Заменяет звучащие ноты примера на новые.
    fn sound_demo(&mut self, notes: Vec<u8>, cx: &mut Context<Self>) {
        let Some(playback) = &mut self.playback else {
            return;
        };
        let old = std::mem::replace(&mut playback.sounding, notes.clone());
        if let Some(engine) = &mut self.engine {
            for note in old {
                engine.note_off(note);
            }
            for note in notes {
                engine.note_on(note, DEMO_VELOCITY);
            }
        }
        cx.notify();
    }

    fn stop_demo(&mut self) {
        if let (Some(playback), Some(engine)) = (self.playback.take(), &mut self.engine) {
            for note in playback.sounding {
                engine.note_off(note);
            }
        }
    }

    fn repeat_demo(&mut self, cx: &mut Context<Self>) {
        if let Some(demo) = self.demo.clone()
            && let Err(error) = self.play_demo(demo, cx)
        {
            self.status = error.into();
            cx.notify();
        }
    }

    fn toggle_trying(&mut self, cx: &mut Context<Self>) {
        self.lesson.toggle_trying();
        cx.notify();
    }

    fn cancel_exercise(&mut self, cx: &mut Context<Self>) {
        let outcome = self.lesson.cancel();
        self.exercise_left(outcome, cx);
    }

    fn next_exercise(&mut self, cx: &mut Context<Self>) {
        if self.lesson.has_next() {
            // Текст и подсветка ИИ относились к прошлому заданию.
            self.board = Board::default();
            let outcome = self.lesson.next();
            self.exercise_left(outcome, cx);
        }
    }

    fn previous_exercise(&mut self, cx: &mut Context<Self>) {
        if self.lesson.has_previous() {
            self.board = Board::default();
            let outcome = self.lesson.previous();
            self.exercise_left(outcome, cx);
        }
    }

    fn repeat_exercise(&mut self, cx: &mut Context<Self>) {
        let outcome = self.lesson.repeat();
        self.exercise_left(outcome, cx);
    }

    fn exercise_left(&mut self, outcome: Option<Outcome>, cx: &mut Context<Self>) {
        if let Some(outcome) = outcome {
            self.tell_ai(Event::Exercise(outcome));
        }
        self.waiting.wake();
        cx.notify();
    }

    /// Сообщает о событии, если ИИ не ждёт его сам в `wait_for_player`.
    fn tell_ai(&self, event: Event) {
        if self.ai_connected && !self.ai_off && !self.waiting.active() {
            // Ошибка значит, что поток MCP уже завершён вместе с программой.
            _ = self.events.send(event);
        }
    }

    /// «Отключить ИИ» и «Подключить ИИ».
    fn toggle_ai(&mut self, cx: &mut Context<Self>) {
        self.ai_menu = false;
        self.ai_off = !self.ai_off;
        if self.ai_off {
            self.stop_demo();
        }
        // Ждущий ИИ сразу узнает об отказе.
        self.waiting.wake();
        cx.notify();
    }

    fn show_ai_menu(&mut self, show: bool, cx: &mut Context<Self>) {
        self.ai_menu = show;
        cx.notify();
    }

    fn request_hint(&mut self, cx: &mut Context<Self>) {
        self.lesson.request_hint();
        cx.notify();
    }

    fn change_settings(&mut self, settings: Settings, cx: &mut Context<Self>) {
        self.settings = settings;
        if let Err(error) = settings.save() {
            self.status = format!("Настройки не сохранены: {error}").into();
        }
        cx.notify();
    }

    fn open_settings(piano: &Entity<Self>, cx: &mut App) {
        Self::open_extra(
            piano,
            |this| &mut this.settings_window,
            SettingsWindow::open,
            cx,
        );
    }

    fn open_details(piano: &Entity<Self>, cx: &mut App) {
        Self::open_extra(
            piano,
            |this| &mut this.details_window,
            DetailsWindow::open,
            cx,
        );
    }

    /// Открывает дополнительное окно или поднимает уже открытое.
    fn open_extra<W: Render>(
        piano: &Entity<Self>,
        extra: fn(&mut Self) -> &mut ExtraWindow<W>,
        open: fn(Entity<Self>, &mut App) -> Opening<W>,
        cx: &mut App,
    ) {
        let handle = piano.update(cx, |this, _| extra(this).handle);
        if let Some(window) = handle
            && window
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let opening = piano.update(cx, |this, _| {
            std::mem::replace(&mut extra(this).opening, true)
        });
        if opening {
            return;
        }
        let opened = open(piano.clone(), cx);
        let piano = piano.clone();
        cx.spawn(async move |cx| {
            let opened = opened.await;
            piano.update(cx, |this, cx| {
                extra(this).opening = false;
                match opened {
                    Ok(window) => extra(this).handle = Some(window),
                    Err(error) => {
                        this.status = format!("Не удалось открыть окно: {error}").into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Спрашивает файл урока и начинает его задания.
    fn load_lesson(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.choosing_lesson, true) {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Загрузить".into()),
        });
        cx.spawn(async move |this, cx| {
            let lesson = match paths.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => {
                        let load = async move { lesson_file::load(&path) };
                        Some(cx.background_spawn(load).await)
                    }
                    None => None,
                },
                Ok(Err(error)) => Some(Err(format!("{error:#}"))),
                _ => None,
            };
            this.update(cx, |this, cx| {
                this.choosing_lesson = false;
                match lesson {
                    Some(Ok(lesson)) => this.start_loaded(lesson, cx),
                    Some(Err(error)) => this.status = format!("Урок не загружен: {error}").into(),
                    None => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_loaded(&mut self, lesson: LoadedLesson, cx: &mut Context<Self>) {
        self.status = format!("Урок «{}»", lesson.title).into();
        self.board = Board::default();
        let outcome = self.lesson.replace(lesson.exercises);
        self.exercise_left(outcome, cx);
    }

    /// Названия ноты для текста, с октавой. Пусто, если все названия выключены.
    fn note_text(&self, note: Note) -> String {
        self.settings.note_names.of(note, true).join(" / ")
    }

    /// Названия подсвеченной клавиши. Клавиши узкие, поэтому международная
    /// октава указана только у «до».
    fn key_names(&self, note: Note) -> Vec<SharedString> {
        let names = self.settings.note_names.of(note, keyboard::is_c(note.midi));
        names.into_iter().map(Into::into).collect()
    }

    /// Постоянная подпись клавиши, на которой нет подсветки.
    fn plain_names(&self, midi: u8) -> Vec<SharedString> {
        if self.settings.label_all_keys || keyboard::is_c(midi) {
            self.key_names(Note::from_midi(midi))
        } else {
            Vec::new()
        }
    }

    fn render_popup(&self) -> Option<Anchored> {
        let popup = self
            .popup
            .as_ref()
            .filter(|_| self.settings.pressed_popup)?;
        let key = self.keys.iter().find(|key| key.note == popup.note.midi)?;
        let mut text = self.note_text(popup.note);
        if text.is_empty() {
            text = popup.note.international(true);
        }
        let bounds = self.keyboard_bounds.get();
        let center = bounds.left() + bounds.size.width * (key.left + key.width / 2.);
        let label = div()
            .px_2()
            .rounded_md()
            .bg(rgb(0xcdd6f4))
            .text_color(rgb(0x11111b))
            .whitespace_nowrap()
            .child(text);
        let label = if popup.fading {
            label
                .with_animation("popup-fade", Animation::new(POPUP_FADE), |label, passed| {
                    label.opacity(1. - passed)
                })
                .into_any_element()
        } else {
            label.into_any_element()
        };
        let place = anchored()
            .anchor(Anchor::BottomCenter)
            .position(point(center, bounds.top() - px(3.)))
            .snap_to_window_with_margin(px(4.))
            .child(label);
        Some(place)
    }

    /// Оставляет название отпущенной клавиши ещё ненадолго, затем гасит.
    fn fade_popup(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = &mut self.popup else {
            return;
        };
        popup._task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(POPUP_HOLD).await;
            this.update(cx, |this, cx| {
                if let Some(popup) = &mut this.popup {
                    popup.fading = true;
                }
                cx.notify();
            })
            .ok();
            cx.background_executor().timer(POPUP_FADE).await;
            this.update(cx, |this, cx| {
                this.popup = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Открывает звуковое устройство, в том числе заново после его отключения.
    fn ensure_engine(&mut self) -> Option<&mut AudioEngine> {
        if self.engine.as_ref().is_none_or(AudioEngine::failed) {
            self.engine = None;
            match AudioEngine::new(self.font.as_ref()?) {
                Ok(mut engine) => {
                    engine.set_pedal(self.pedal);
                    self.engine = Some(engine);
                }
                Err(error) => self.status = format!("Нет звука: {error:#}").into(),
            }
        }
        self.engine.as_mut()
    }

    fn press_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let bounds = self.keyboard_bounds.get();
        let x = (position.x - bounds.left()) / bounds.size.width;
        let y = (position.y - bounds.top()) / bounds.size.height;
        let Some((note, velocity)) = keyboard::hit_test(&self.keys, x, y) else {
            return;
        };
        if self.pressed == Some(note) {
            return;
        }
        self.release(cx);
        self.pressed = Some(note);
        if let Some(engine) = self.ensure_engine() {
            engine.note_on(note, velocity);
        }
        let (trying, checking) = (self.lesson.trying(), self.lesson.checking());
        let outcome = self.lesson.press(note, velocity);
        // В задании нота называется так, как в нём написана.
        let spelled = self.lesson.feedback.filter(|_| checking);
        let spelled = spelled.map(|feedback| feedback.note());
        self.popup = Some(Popup {
            note: spelled.unwrap_or_else(|| Note::from_midi(note)),
            fading: false,
            _task: None,
        });
        if !checking {
            if self.settings.report_keys && !trying {
                let note = Note::from_midi(note);
                self.tell_ai(Event::Key { note, velocity });
            }
        } else if let Some(outcome) = outcome {
            self.tell_ai(Event::Exercise(outcome));
        }
        self.waiting.wake();
        cx.notify();
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(note) = self.pressed.take() {
            if let Some(engine) = &mut self.engine {
                engine.note_off(note);
            }
            self.fade_popup(cx);
            cx.notify();
        }
    }

    fn toggle_pedal(&mut self, cx: &mut Context<Self>) {
        self.pedal = !self.pedal;
        if let Some(engine) = &mut self.engine {
            engine.set_pedal(self.pedal);
        }
        cx.notify();
    }

    fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.recording.take() {
            self.finish_recording(active, cx);
        } else if !self.saving
            && let Some(engine) = self.ensure_engine()
        {
            let recording = engine.start_recording();
            let ticker = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            });
            self.take = None;
            self.recording = Some(ActiveRecording {
                recording,
                started: Instant::now(),
                _ticker: ticker,
            });
            self.status = "Идёт запись".into();
        }
        cx.notify();
    }

    fn finish_recording(&mut self, active: ActiveRecording, cx: &mut Context<Self>) {
        if let Some(engine) = &mut self.engine {
            engine.stop_recording();
        }
        self.saving = true;
        let take = cx.background_spawn(async move { active.recording.finish() });
        cx.spawn(async move |this, cx| {
            let take = take.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                this.take = Some(Arc::new(take));
                this.save(cx);
            })
            .ok();
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(take) = self.take.clone().filter(|_| !self.saving) else {
            return;
        };
        self.saving = true;
        self.status = "Выберите, куда сохранить запись".into();
        cx.notify();
        let path = cx.prompt_for_new_path(&music_dir(), Some("Рояль.wav"));
        cx.spawn(async move |this, cx| {
            let status = match path.await {
                Ok(Ok(Some(path))) => {
                    let path = with_wav_extension(path);
                    let write = cx.background_spawn({
                        let path = path.clone();
                        async move { take.save(&path) }
                    });
                    match write.await {
                        Ok(()) => format!("Сохранено: {}", path.display()),
                        Err(error) => format!("Не удалось сохранить: {error}"),
                    }
                }
                Ok(Err(error)) => format!("Не удалось открыть диалог: {error:#}"),
                _ => "Запись не сохранена, но её ещё можно сохранить".into(),
            };
            this.update(cx, |this, cx| {
                this.saving = false;
                this.status = status.into();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> Div {
        let record_label = match &self.recording {
            Some(active) => {
                let seconds = active.started.elapsed().as_secs();
                format!("■ Стоп  {:02}:{:02}", seconds / 60, seconds % 60)
            }
            None => "● Запись".into(),
        };
        let ready = self.font.is_some();
        let can_record = self.recording.is_some() || (ready && !self.saving);
        let can_save = self.take.is_some() && !self.saving;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(
                button("record", record_label, self.recording.is_some(), can_record)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_recording(cx))),
            )
            .child(
                button("save", "Сохранить…", false, can_save)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
            .child(
                button("pedal", "Педаль", self.pedal, true)
                    .tooltip(tooltip("Звук тянется после отпускания клавиши"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_pedal(cx))),
            )
            .child({
                let piano = cx.entity();
                button("settings", "Настройки", false, true)
                    .on_click(move |_, _, cx| Self::open_settings(&piano, cx))
            })
            .child(
                button("load", "Загрузить урок…", false, true)
                    .tooltip(tooltip("Открыть файл урока .json, ИИ для этого не нужен"))
                    .on_click(cx.listener(|this, _, _, cx| this.load_lesson(cx))),
            )
            .child(self.render_ai(cx))
            .child(
                div()
                    .id("status")
                    // Длинное сообщение в строке обрезается.
                    .tooltip(tooltip(self.status.clone()))
                    .flex_1()
                    .truncate()
                    .text_color(rgb(MUTED))
                    .child(self.status.clone()),
            )
    }

    /// Подключён ли ИИ. Щелчок открывает меню.
    fn render_ai(&self, cx: &mut Context<Self>) -> Div {
        let (text, color) = match (self.ai_off, self.ai_connected) {
            (true, _) => ("ИИ отключён", MUTED),
            (false, true) => ("ИИ подключён", GREEN),
            (false, false) => ("ИИ не подключён", MUTED),
        };
        let has_menu = self.ai_off || self.ai_connected;
        let label = div()
            .id("ai")
            .flex()
            .items_center()
            .gap_2()
            .child(div().size(px(8.)).rounded_full().bg(rgb(color)))
            .child(text)
            .when(has_menu, |label| {
                label
                    .child(div().text_color(rgb(MUTED)).child("▾"))
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.85))
                    .on_click(cx.listener(|this, _, _, cx| this.show_ai_menu(true, cx)))
            });
        let action = if self.ai_off {
            "Подключить ИИ"
        } else {
            "Отключить ИИ"
        };
        let menu = div()
            .absolute()
            .top(px(30.))
            .left_0()
            .occlude()
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(0x45475a))
            .bg(rgb(0x313244))
            .child(
                div()
                    .id("toggle-ai")
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0x45475a)))
                    .child(action)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_ai(cx))),
            );
        div()
            .relative()
            .flex_none()
            .child(label)
            .when(self.ai_menu && has_menu, |place| {
                place.child(deferred(menu).with_priority(2))
            })
    }

    /// Закрывает меню щелчком мимо него, не давая этому щелчку сделать что-то ещё.
    fn render_menu_backdrop(&self, cx: &mut Context<Self>) -> Option<Deferred> {
        let backdrop = div().absolute().inset_0().occlude().on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _: &MouseDownEvent, _, cx| this.show_ai_menu(false, cx)),
        );
        self.ai_menu.then(|| deferred(backdrop).with_priority(1))
    }

    fn render_keyboard(&self, cx: &mut Context<Self>) -> Div {
        let bounds = self.keyboard_bounds.clone();
        div()
            .relative()
            .flex_1()
            // Место для названия нажатой клавиши.
            .mt_4()
            .children(self.keys.iter().map(|key| self.render_key(key)))
            .children(self.render_popup())
            // Невидимый слой запоминает, где на экране оказалась клавиатура.
            .child(
                canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.press_at(event.position, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                // Ведём по клавишам, только если нажатие началось на клавиатуре.
                if this.pressed.is_none() {
                    return;
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    // В задании считаются только щелчки: случайно задетая
                    // при движении клавиша не должна стать ошибкой.
                    if !this.lesson.checking() {
                        this.press_at(event.position, cx);
                    }
                } else {
                    this.release(cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.release(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.release(cx)),
            )
    }

    fn render_lesson(&self, cx: &mut Context<Self>) -> Div {
        let exercise = self.lesson.shown();
        let position = self.lesson.position();
        let position = position.map(|(number, total)| format!("Задание {number} из {total}"));
        let title = match (exercise, position) {
            (Some(exercise), Some(position)) => {
                let (done, total) = exercise.progress();
                format!(
                    "{position}: {}  ·  сыграно {done} из {total}",
                    exercise.title
                )
            }
            // Серия ещё открыта, но ученик играет своё.
            (None, Some(position)) => format!("Произвольный режим  ·  {position} выполнено"),
            (_, None) => "Произвольный режим".into(),
        };
        let instruction = exercise.map(|exercise| exercise.instruction.clone());
        let has_details = exercise.is_some_and(|exercise| exercise.details.is_some());
        let piano = cx.entity();
        let task = div()
            .id("task")
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_lg().child(title))
            .children(
                instruction
                    .map(|text| div().when(has_details, |text| text.underline()).child(text)),
            )
            .when(has_details, |task| {
                task.cursor_pointer()
                    .hover(|style| style.opacity(0.85))
                    .tooltip(tooltip("Открыть подробную подсказку"))
                    .on_click(move |_, _, cx| Self::open_details(&piano, cx))
            });
        let hint = exercise.and_then(Exercise::hint).map(str::to_owned);
        let name = |note: Note| self.note_text(note);
        let feedback = self.lesson.feedback.map(|feedback| match feedback {
            Feedback::Correct(note) => (format!("✓ Верно  {}", name(note)), GREEN),
            Feedback::Wrong(note) => (format!("✗ Неверно  {}", name(note)), RED),
            Feedback::Repeated(note) => (format!("Уже взята  {}", name(note)), MUTED),
            Feedback::Finished(_) => {
                let mistakes = exercise.map_or(0, Exercise::mistakes);
                (format!("✓ Готово! Ошибок: {mistakes}"), GREEN)
            }
        });
        let feedback = if self.lesson.trying() {
            let text = "Тренировка: нажатия не проверяются и не отправляются ИИ";
            Some((text.to_owned(), MUTED))
        } else {
            feedback
        };
        let line = |text: SharedString, color: u32| div().text_color(rgb(color)).child(text);
        div()
            .flex_none()
            .flex()
            .items_start()
            .gap_3()
            .min_h(px(144.))
            .p_3()
            .rounded_md()
            .bg(rgb(0x282839))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(task)
                    .children(self.board.text.clone().map(|text| line(text, BLUE)))
                    .children(feedback.map(|(text, color)| line(text.into(), color)))
                    .children(hint.map(|hint| line(format!("Подсказка: {hint}").into(), YELLOW))),
            )
            .child(self.render_lesson_buttons(cx))
    }

    fn render_lesson_buttons(&self, cx: &mut Context<Self>) -> Div {
        let trying = self.lesson.trying();
        let row = || div().flex().flex_wrap().justify_end().gap_3();
        // Отдельный ряд: кнопки перехода не сдвигаются, когда меняются остальные.
        let navigation = self.lesson.position().map(|_| {
            let (previous, next) = (self.lesson.has_previous(), self.lesson.has_next());
            row()
                .child(
                    button("previous", "Предыдущее задание", false, previous)
                        .on_click(cx.listener(|this, _, _, cx| this.previous_exercise(cx))),
                )
                .child(
                    button("again", "Повторить", false, self.lesson.can_repeat())
                        .tooltip(tooltip("Начать это задание заново"))
                        .on_click(cx.listener(|this, _, _, cx| this.repeat_exercise(cx))),
                )
                .child(
                    button("next", "Следующее задание", false, next)
                        .on_click(cx.listener(|this, _, _, cx| this.next_exercise(cx))),
                )
        });
        let actions = row()
            .child(
                button("repeat", "Повторить пример", false, self.demo.is_some())
                    .tooltip(tooltip("Ещё раз сыграть мелодию от ИИ"))
                    .on_click(cx.listener(|this, _, _, cx| this.repeat_demo(cx))),
            )
            .when(self.lesson.exercise_active(), |buttons| {
                let (label, about) = if trying {
                    ("Продолжить", "Вернуться к заданию с того же места")
                } else {
                    ("Тренировка", "Нажатия не проверяются и не отправляются ИИ")
                };
                buttons
                    .child(
                        button("try", label, false, true)
                            .tooltip(tooltip(about))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_trying(cx))),
                    )
                    .when(!trying, |buttons| {
                        buttons.child(
                            button("hint", "Подсказка", false, true)
                                .tooltip(tooltip("Обвести следующую клавишу"))
                                .on_click(cx.listener(|this, _, _, cx| this.request_hint(cx))),
                        )
                    })
            })
            .when(self.lesson.can_cancel(), |buttons| {
                let label = match self.lesson.position() {
                    Some((_, total)) if total > 1 => "Отменить все задания",
                    _ => "Отменить задание",
                };
                buttons.child(
                    button("cancel", label, true, true)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_exercise(cx))),
                )
            });
        div()
            .flex()
            .flex_col()
            .items_end()
            .gap_3()
            // В узком окне кнопки переносятся, а не вытесняют текст.
            .max_w(relative(0.6))
            .children(navigation)
            .child(actions)
    }

    /// Цвет подсветки и подпись клавиши. Чем важнее, тем раньше проверяется.
    fn mark(&self, midi: u8) -> Option<(u32, Option<Vec<SharedString>>)> {
        let named = |note: Note| Some(self.key_names(note));
        let find = |notes: &[Note]| notes.iter().copied().find(|note| note.midi == midi);
        let exercise = self.lesson.shown();
        let green = exercise.and_then(|exercise| find(exercise.green()));
        let pressed = self.pressed == Some(midi);
        if let Some(note) = exercise.and_then(|exercise| find(exercise.red())) {
            return Some((RED, named(note)));
        }
        if pressed && green.is_none() {
            return Some((BLUE, None));
        }
        if let Some(playback) = &self.playback
            && playback.show_keys
            && playback.sounding.contains(&midi)
            && !pressed
        {
            return Some((BLUE, named(Note::from_midi(midi))));
        }
        if let Some(note) = green {
            return Some((GREEN, named(note)));
        }
        let highlight = self.board.highlights.iter().find(|h| h.note.midi == midi)?;
        let label = highlight.label.clone().map(|label| vec![label.into()]);
        Some((highlight.color, label.or_else(|| named(highlight.note))))
    }

    fn render_key(&self, key: &Key) -> Div {
        let mark = self.mark(key.note);
        let next = self
            .lesson
            .shown()
            .and_then(|exercise| exercise.revealed_notes().find(|n| n.midi == key.note));
        let text_color = match &mark {
            Some((color, _)) => text_on(*color),
            None if key.black => MUTED,
            None => 0x6c7086,
        };
        let (color, labels) = mark.unwrap_or((if key.black { 0x181825 } else { 0xf5f5f5 }, None));
        let labels = labels
            .or_else(|| next.map(|note| self.key_names(note)))
            .filter(|labels| !labels.is_empty())
            .unwrap_or_else(|| self.plain_names(key.note));
        div()
            .absolute()
            .top_0()
            .left(relative(key.left))
            .w(relative(key.width))
            .h(relative(if key.black { BLACK_KEY_HEIGHT } else { 1. }))
            .bg(rgb(color))
            .border_1()
            .border_color(rgb(0x45475a))
            .when(next.is_some(), |key| {
                key.border_3().border_dashed().border_color(rgb(NEXT))
            })
            .rounded_b_md()
            .flex()
            .flex_col()
            .justify_end()
            .items_center()
            .pb_2()
            // На узкой чёрной клавише должно поместиться «соль♯».
            .text_size(px(if key.black { 9. } else { 12. }))
            .line_height(relative(1.3))
            .whitespace_nowrap()
            .text_color(rgb(text_color))
            .children(labels)
    }
}

/// Чёрный или белый текст, смотря что лучше видно на этом фоне.
fn text_on(background: u32) -> u32 {
    let [_, red, green, blue] = background.to_be_bytes().map(u32::from);
    let brightness = (red * 299 + green * 587 + blue * 114) / 1000;
    if brightness > 120 { 0x11111b } else { 0xffffff }
}

impl Render for Piano {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .child(self.render_toolbar(cx))
            .child(self.render_lesson(cx))
            .child(self.render_keyboard(cx))
            .children(self.render_menu_backdrop(cx))
    }
}

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(if active { 0xb4405a } else { 0x313244 }))
        .map(|button| {
            if enabled {
                button.cursor_pointer().hover(|style| style.opacity(0.85))
            } else {
                button.opacity(0.4)
            }
        })
        .child(label.into())
}

/// Всплывающая подсказка к кнопке.
struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(0xcdd6f4))
            .text_color(rgb(0x11111b))
            .text_sm()
            .max_w(px(480.))
            .child(self.0.clone())
    }
}

fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}

fn music_dir() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    let music = home.join("Music");
    if music.is_dir() { music } else { home }
}

fn with_wav_extension(path: PathBuf) -> PathBuf {
    let is_wav = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("wav"));
    if is_wav {
        return path;
    }
    // Диалог спрашивал о замене файла без «.wav», поэтому чужой файл не трогаем.
    let named = |suffix: String| {
        let mut name = path.clone().into_os_string();
        name.push(suffix);
        PathBuf::from(name)
    };
    let mut result = named(".wav".into());
    let mut number = 2;
    while result.exists() {
        result = named(format!(" ({number}).wav"));
        number += 1;
    }
    result
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1200.), px(520.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(640.), px(400.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Music Theory Tutor".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                // Открытое окно настроек не должно держать программу запущенной.
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit();
                    true
                });
                cx.new(Piano::new)
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
