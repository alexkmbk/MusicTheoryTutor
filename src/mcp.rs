//! MCP-сервер. Клиенты приходят через посредника (`bridge.rs`) по именованному
//! каналу, одновременно обслуживается один. Работает в своём потоке, а всё, что касается
//! экрана, звука и урока, выполняет в потоке интерфейса, посылая туда функции.

use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use gpui::Context;
use rmcp::{
    RoleServer, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        CustomNotification, Implementation, ProtocolVersion, ServerCapabilities, ServerConfig,
        ServerNotification,
    },
    schemars::JsonSchema,
    service::{Peer, RequestContext},
    tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};
use tokio::{
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    sync::{Notify, mpsc, oneshot},
    time::{Instant, sleep, timeout_at},
};

use crate::{
    BLUE, GREEN, Piano, RED, YELLOW,
    keyboard::{FIRST_KEY, LAST_KEY},
    lesson::{Exercise, Outcome, Reveal, Step},
    library,
    note::Note,
    pipe,
};

const DEFAULT_WAIT: u64 = 60;
const MAX_WAIT: u64 = 300;
const MAX_DEMO: Duration = Duration::from_secs(60);
const MAX_STEPS: usize = 100;
const MAX_EXERCISES: usize = 50;
const MAX_CHORD: usize = 10;
const AI_OFF: &str = "Ученик отключил ИИ в окне пианино. Не повторяй вызов, пока он сам не подключит тебя обратно и не скажет об этом.";
const CHANNEL: &str = "claude/channel";
const CHANNEL_METHOD: &str = "notifications/claude/channel";

const INSTRUCTIONS: &str = "\
Это виртуальное пианино ученика (C2–C6) для уроков теории музыки. Ты преподаватель: объясняешь, даёшь задания, слушаешь и разбираешь ошибки.

Ход урока:
1. get_state — состояние и названия нот, которые видит ученик (note_names); называй ноты так же. В инструментах и отчётах запись международная: B4 — си, Bb4 — си-бемоль. \
Если all_keys_labeled = true, перед проверкой знаний попроси выключить подписи в настройках.
2. list_lessons — готовые сценарии; если есть подходящий, прочитай его read_lesson и веди урок по нему.
3. Объясни тему коротко и простыми словами, покажи клавиши (highlight_keys) или сыграй пример (play).
4. Дай серию заданий от простого к сложному (start_exercises) и сразу вызови wait_for_player: он отвечает после каждого. Листает задания сам ученик кнопками. На exercise_in_progress вызови снова, но после двух-трёх раз без продвижения предложи помощь. При paused = true ученик тренируется: не торопи.
5. Коротко разбери mistakes: что сыграно вместо чего и почему. Пока number < total, жди следующий итог. После серии повтори трудное, затем усложняй.

Режимы. Задание: верные клавиши горят зелёным до конца, ошибочные красным до следующей верной; ученик может отменить серию, тогда спроси, что изменить. \
Произвольный: ученик играет что хочет. Если включены каналы, нажатия приходят сами: <channel source=\"piano\" event=\"key\" note=\"C4\">, \
конец задания — event=\"exercise\". На нажатия отвечай одной короткой фразой, пачку разбирай целиком, инструменты без нужды не вызывай.

Ученик играет мышью: ноты аккорда нажимает по очереди в любом порядке, темп и длительности не проверяются. Играя, он смотрит на пианино, а не в чат, \
поэтому главное кратко дублируй в show_text или instruction. Проверяя знание, не выдавай ответ в тексте задания.";

type Job = Box<dyn FnOnce(&mut Piano, &mut Context<Piano>) + Send>;
/// Функции, которые нужно выполнить в потоке интерфейса.
pub type Jobs = mpsc::UnboundedReceiver<Job>;

/// Событие, которое отправляется ИИ само, без его запроса.
pub enum Event {
    /// Нажатие в произвольном режиме.
    Key { note: Note, velocity: u8 },
    /// Задание выполнено, брошено или отменено.
    Exercise(Outcome),
}

/// Ожидание ученика в `wait_for_player`.
#[derive(Default)]
pub struct Waiting {
    changed: Notify,
    count: AtomicUsize,
}

impl Waiting {
    /// ИИ сейчас ждёт и сам получит ответ.
    pub fn active(&self) -> bool {
        self.count.load(Ordering::Relaxed) > 0
    }

    /// Ученик что-то сделал.
    pub fn wake(&self) {
        self.changed.notify_waiters();
    }

    fn enter(&self) -> impl Drop {
        struct Guard<'a>(&'a AtomicUsize);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Guard(&self.count)
    }
}

pub fn start(waiting: Arc<Waiting>) -> (Jobs, mpsc::UnboundedSender<Event>) {
    let (jobs, receiver) = mpsc::unbounded_channel();
    let (events, event_receiver) = mpsc::unbounded_channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("не удалось запустить среду tokio");
        let server = Server {
            jobs,
            waiting,
            tool_router: Server::tool_router(),
        };
        runtime.block_on(accept_clients(server, event_receiver));
    });
    (receiver, events)
}

async fn accept_clients(server: Server, mut events: mpsc::UnboundedReceiver<Event>) {
    while !server.jobs.is_closed() {
        // Второе открытое окно канал не получит и подождёт, пока закроют первое.
        let pipe = ServerOptions::new()
            .first_pipe_instance(true)
            .max_instances(1)
            .create(pipe::name());
        let Ok(pipe) = pipe else {
            sleep(Duration::from_secs(1)).await;
            continue;
        };
        if pipe.connect().await.is_ok() {
            serve_client(server.clone(), pipe, &mut events).await;
        }
    }
}

async fn serve_client(
    server: Server,
    pipe: NamedPipeServer,
    events: &mut mpsc::UnboundedReceiver<Event>,
) {
    let jobs = server.jobs.clone();
    let set_connected = |connected| {
        let job: Job = Box::new(move |piano, _| {
            piano.ai_connected = connected;
            // Меню относилось к прежнему состоянию.
            piano.ai_menu = false;
        });
        // Ошибка значит, что окно закрывается.
        _ = jobs.send(job);
    };
    // Ошибка значит, что клиент ушёл, не закончив знакомство.
    let Ok(service) = server.serve(pipe).await else {
        return;
    };
    // События прошлого клиента новому не нужны.
    while events.try_recv().is_ok() {}
    set_connected(true);
    let peer = service.peer().clone();
    tokio::select! {
        _ = service.waiting() => {}
        () = push_events(peer, events) => {}
    }
    set_connected(false);
}

/// Отправляет события в чат Claude Code. Это его расширение MCP, «каналы»:
/// клиент без каналов такие уведомления молча пропускает.
async fn push_events(peer: Peer<RoleServer>, events: &mut mpsc::UnboundedReceiver<Event>) {
    while let Some(event) = events.recv().await {
        let notification = CustomNotification::new(CHANNEL_METHOD, Some(channel_params(&event)));
        let notification = ServerNotification::CustomNotification(notification);
        if peer.send_notification(notification).await.is_err() {
            return;
        }
    }
}

fn channel_params(event: &Event) -> serde_json::Value {
    match event {
        Event::Key { note, velocity } => serde_json::json!({
            "content": format!("Ученик нажал {}", note.id()),
            // Значения meta должны быть строками.
            "meta": {"event": "key", "note": note.id(), "velocity": velocity.to_string()},
        }),
        Event::Exercise(outcome) => serde_json::json!({
            "content": serde_json::to_string(outcome).unwrap_or_default(),
            "meta": {"event": "exercise"},
        }),
    }
}

#[derive(Clone)]
struct Server {
    jobs: mpsc::UnboundedSender<Job>,
    waiting: Arc<Waiting>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct TextParams {
    /// Одно-два коротких предложения без разметки. Пустая строка убирает текст.
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct KeyParams {
    /// Нота в международной записи: C4, F#3, Bb4 (си-бемоль), B4 (си). До первой октавы — C4.
    note: String,
    /// Любой цвет в виде #RRGGBB или название: blue, green, yellow, orange, red, purple. По умолчанию blue.
    color: Option<String>,
    /// Короткая подпись на клавише, 1–3 символа: номер пальца, ступень, «T». По умолчанию название ноты.
    label: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct HighlightParams {
    /// Клавиши, каждая со своим цветом. Пустой список вместе с keep = false убирает подсветку.
    keys: Vec<KeyParams>,
    /// true — добавить к уже подсвеченным, false (по умолчанию) — заменить их.
    keep: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct LessonParams {
    /// Имя файла из list_lessons.
    file: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ChordParams {
    /// Ноты, звучащие вместе. Пустой список — пауза.
    notes: Vec<String>,
    /// Длительность в долях, по умолчанию 1.
    beats: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct PlayParams {
    /// Ноты и аккорды по порядку.
    chords: Vec<ChordParams>,
    /// Долей в минуту, по умолчанию 90.
    tempo: Option<f32>,
    /// Подсвечивать звучащие клавиши. По умолчанию true; false — для упражнений на слух.
    show_keys: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(crate = "rmcp::schemars")]
struct StepParams {
    /// Одна нота или ноты аккорда.
    notes: Vec<String>,
    /// Подсказка к шагу. Ученик увидит её после первой ошибки или по кнопке «Подсказка».
    hint: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(crate = "rmcp::schemars", inline)]
enum RevealParams {
    Always,
    AfterMistakes,
    OnRequest,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(crate = "rmcp::schemars")]
pub struct ExerciseParams {
    /// Короткое название, например «Гамма соль мажор».
    title: String,
    /// Что сделать, одно-два предложения без разметки.
    instruction: String,
    /// Подробная подсказка: объяснение в простом Markdown (заголовки, списки, **жирный**). Ученик открывает его в отдельном окне щелчком по тексту задания. Ответ не выдавай.
    details: Option<String>,
    /// Что нужно сыграть, по порядку.
    steps: Vec<StepParams>,
    /// Когда обводить следующую клавишу пунктиром: always — сразу (разучивание), after_mistakes — после трёх ошибок на шаге (по умолчанию), on_request — только по кнопке «Подсказка» (проверка знаний).
    reveal: Option<RevealParams>,
    /// Принимать ноту в любой октаве. По умолчанию false.
    any_octave: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct SeriesParams {
    /// Задания по порядку, от 1 до 50.
    exercises: Vec<ExerciseParams>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct WaitParams {
    /// Сколько секунд ждать самое большее: 1–300, по умолчанию 60.
    timeout_seconds: Option<u64>,
}

type ToolResult = Result<String, String>;

#[tool_router]
impl Server {
    #[tool(
        description = "Состояние пианино: диапазон, включённые в настройках названия нот, есть ли звук, текущее задание, показанные тобой текст и подсветка (без цветов проверки задания), последние сыгранные учеником ноты."
    )]
    async fn get_state(&self) -> ToolResult {
        json(&self.run(|piano, _| piano.state()).await?)
    }

    #[tool(description = "Показать ученику текст над клавиатурой вместо прежнего.")]
    async fn show_text(&self, Parameters(params): Parameters<TextParams>) -> ToolResult {
        let text = Some(params.text).filter(|text| !text.trim().is_empty());
        self.run(move |piano, cx| piano.show_text(text, cx)).await?;
        Ok("Показано".into())
    }

    #[tool(
        description = "Подсветить любые клавиши любыми цветами. Подсветка держится до следующего вызова или нового задания. Во время задания цвета проверки (зелёный и красный) её перекрывают."
    )]
    async fn highlight_keys(&self, Parameters(params): Parameters<HighlightParams>) -> ToolResult {
        let highlights = parse_highlights(params.keys)?;
        let keep = params.keep.unwrap_or(false);
        self.run(move |piano, cx| piano.highlight(highlights, keep, cx))
            .await?;
        Ok("Подсвечено".into())
    }

    #[tool(description = "Готовые сценарии уроков: имена файлов и названия.")]
    async fn list_lessons(&self) -> ToolResult {
        self.run(|_, _| ()).await?;
        let Some(folder) = library::folder() else {
            return Ok("Папки lessons рядом с программой нет".into());
        };
        let lessons = library::list(&folder).map_err(|error| error.to_string())?;
        if lessons.is_empty() {
            return Ok(format!("Сценариев пока нет, папка: {}", folder.display()));
        }
        json(&lessons)
    }

    #[tool(description = "Прочитать сценарий урока.")]
    async fn read_lesson(&self, Parameters(params): Parameters<LessonParams>) -> ToolResult {
        self.run(|_, _| ()).await?;
        let folder = library::folder().ok_or("папки lessons рядом с программой нет")?;
        library::read(&folder, &params.file)
    }

    #[tool(
        description = "Сыграть ученику пример. Отвечает, когда пример отзвучал; новый пример прерывает прошлый. Ученик может повторить его кнопкой. Не длиннее 60 секунд."
    )]
    async fn play(&self, Parameters(params): Parameters<PlayParams>) -> ToolResult {
        let demo = parse_demo(params)?;
        let duration = demo.duration();
        self.run(move |piano, cx| piano.play_demo(demo, cx))
            .await??;
        sleep(duration).await;
        Ok("Пример сыгран".into())
    }

    #[tool(
        description = "Дать серию заданий, можно из одного. В каждом нужно сыграть ноты и аккорды по порядку. Заменяет прошлую серию. Программа сама проверяет нажатия и показывает ученику, верно или нет, номер задания и кнопки «Предыдущее задание», «Повторить» и «Следующее задание»: переходит он сам, возврат и повтор начинают задание заново. При переходе твои текст и подсветка убираются, поэтому всё нужное пиши в instruction. После этого вызови wait_for_player."
    )]
    async fn start_exercises(&self, Parameters(params): Parameters<SeriesParams>) -> ToolResult {
        let series = parse_series(params.exercises)?;
        self.run(move |piano, cx| piano.start_exercises(series, cx))
            .await?;
        Ok("Первое задание на экране. Вызови wait_for_player, чтобы узнать результат.".into())
    }

    #[tool(
        description = "Снять всю серию заданий. Возвращает итоги, которых ты ещё не получил, и незаконченное задание."
    )]
    async fn stop_exercises(&self) -> ToolResult {
        json(&self.run(|piano, cx| piano.stop_exercises(cx)).await?)
    }

    #[tool(
        description = "Ждать ученика. В серии заданий отвечает после каждого: exercise_finished с ошибками по шагам, exercise_skipped, если ученик начал, но ушёл к другому заданию или начал заново, exercise_cancelled, если отменил всю серию, или exercise_in_progress, если время вышло. number и total — номер задания и сколько их, attempt — попытка. Накопившиеся итоги отдаёт по одному, по порядку. Если задания нет или оно уже сыграно — слушает произвольную игру: вернёт played с нотами после паузы в игре или silence (в том числе когда ученик ещё не перешёл к следующему заданию). Так проверяй ответы, у которых много верных вариантов."
    )]
    async fn wait_for_player(
        &self,
        Parameters(params): Parameters<WaitParams>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let seconds = params.timeout_seconds.unwrap_or(DEFAULT_WAIT);
        let deadline = Instant::now() + Duration::from_secs(seconds.clamp(1, MAX_WAIT));
        let _guard = self.waiting.enter();
        loop {
            // Подписываемся до проверки, чтобы не пропустить нажатие между ними.
            let mut changed = std::pin::pin!(self.waiting.changed.notified());
            changed.as_mut().enable();
            let last = Instant::now() >= deadline;
            match self.run(move |piano, _| piano.poll(last)).await? {
                Ok(outcome) => return json(&outcome),
                Err(again) => {
                    let wake = again.map_or(deadline, |left| deadline.min(Instant::now() + left));
                    tokio::select! {
                        _ = timeout_at(wake, changed) => {}
                        // Прерванный запрос не должен забрать чужой результат.
                        () = context.ct.cancelled() => return Err("Ожидание прервано".into()),
                    }
                }
            }
        }
    }

    /// Выполняет функцию в потоке интерфейса и возвращает её ответ.
    /// Если ученик отключил ИИ, отказывает.
    async fn run<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Piano, &mut Context<Piano>) -> R + Send + 'static,
    ) -> Result<R, String> {
        let closed = |_| "Окно пианино закрыто".to_string();
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |piano, cx| {
            let result = if piano.ai_off {
                Err(AI_OFF.to_string())
            } else {
                Ok(job(piano, cx))
            };
            _ = reply.send(result);
        });
        self.jobs.send(job).map_err(|_| closed(()))?;
        answer.await.map_err(|_| closed(()))?
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let channel = [(CHANNEL.to_string(), Default::default())].into();
        let capabilities = ServerCapabilities::builder()
            .enable_experimental_with(channel)
            .enable_tools()
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }

    /// Каналы не работают с ревизией протокола 2026-07-28, поэтому её не предлагаем.
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(ProtocolVersion::known_up_to(
            &ProtocolVersion::LATEST_WITH_INITIALIZE,
        ))
    }
}

pub struct Highlight {
    pub note: Note,
    pub color: u32,
    pub label: Option<String>,
}

impl Highlight {
    pub fn report(&self) -> HighlightReport {
        HighlightReport {
            note: self.note.id(),
            color: format!("#{:06x}", self.color),
            label: self.label.clone(),
        }
    }
}

/// Подсвеченная клавиша в ответе ИИ, поля как у `KeyParams`.
#[derive(Serialize)]
pub struct HighlightReport {
    note: String,
    color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

/// Пример, который играет ИИ.
#[derive(Clone)]
pub struct Demo {
    pub chords: Vec<(Vec<u8>, Duration)>,
    pub show_keys: bool,
}

impl Demo {
    fn duration(&self) -> Duration {
        self.chords.iter().map(|(_, duration)| *duration).sum()
    }
}

fn json(value: &impl Serialize) -> ToolResult {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

fn parse_highlights(keys: Vec<KeyParams>) -> Result<Vec<Highlight>, String> {
    keys.into_iter()
        .map(|key| {
            Ok(Highlight {
                note: parse_note(&key.note)?,
                color: key.color.as_deref().map_or(Ok(BLUE), parse_color)?,
                label: key.label,
            })
        })
        .collect()
}

fn parse_color(text: &str) -> Result<u32, String> {
    let named = match text.trim().to_lowercase().as_str() {
        "blue" => Some(BLUE),
        "green" => Some(GREEN),
        "yellow" => Some(YELLOW),
        "orange" => Some(0xfab387),
        "red" => Some(RED),
        "purple" => Some(0xcba6f7),
        other => other
            .strip_prefix('#')
            .filter(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok()),
    };
    named.ok_or_else(|| format!("не понимаю цвет «{text}», нужен #RRGGBB или название"))
}

fn parse_note(text: &str) -> Result<Note, String> {
    let note = Note::parse(text)?;
    if (FIRST_KEY..=LAST_KEY).contains(&note.midi) {
        return Ok(note);
    }
    let (first, last) = (
        Note::from_midi(FIRST_KEY).id(),
        Note::from_midi(LAST_KEY).id(),
    );
    Err(format!(
        "ноты {text} нет на клавиатуре, диапазон {first}–{last}"
    ))
}

fn parse_chord(notes: &[String]) -> Result<Vec<Note>, String> {
    if notes.len() > MAX_CHORD {
        return Err(format!("в аккорде больше {MAX_CHORD} нот"));
    }
    let notes: Vec<Note> = notes
        .iter()
        .map(|n| parse_note(n))
        .collect::<Result<_, _>>()?;
    for (i, note) in notes.iter().enumerate() {
        if notes[..i].iter().any(|other| other.midi == note.midi) {
            return Err(format!("клавиша {} повторяется в аккорде", note.id()));
        }
    }
    Ok(notes)
}

fn parse_demo(params: PlayParams) -> Result<Demo, String> {
    let tempo = params.tempo.unwrap_or(90.);
    if !(20. ..=400.).contains(&tempo) {
        return Err("темп должен быть от 20 до 400".into());
    }
    if params.chords.is_empty() {
        return Err("нечего играть: список chords пуст".into());
    }
    let chords = params
        .chords
        .iter()
        .map(|chord| {
            let beats = chord.beats.unwrap_or(1.);
            if !(0.05..=64.).contains(&beats) {
                return Err("длительность beats должна быть от 0.05 до 64".to_string());
            }
            let notes = parse_chord(&chord.notes)?.iter().map(|n| n.midi).collect();
            Ok((notes, Duration::from_secs_f32(beats * 60. / tempo)))
        })
        .collect::<Result<_, _>>()?;
    let demo = Demo {
        chords,
        show_keys: params.show_keys.unwrap_or(true),
    };
    if demo.duration() > MAX_DEMO {
        return Err("пример длиннее 60 секунд, раздели его".into());
    }
    Ok(demo)
}

pub fn parse_series(exercises: Vec<ExerciseParams>) -> Result<Vec<Exercise>, String> {
    if exercises.is_empty() || exercises.len() > MAX_EXERCISES {
        return Err(format!(
            "в серии должно быть от 1 до {MAX_EXERCISES} заданий"
        ));
    }
    exercises
        .into_iter()
        .enumerate()
        .map(|(index, exercise)| {
            parse_exercise(exercise).map_err(|e| format!("задание {}: {e}", index + 1))
        })
        .collect()
}

fn parse_exercise(params: ExerciseParams) -> Result<Exercise, String> {
    if params.steps.is_empty() || params.steps.len() > MAX_STEPS {
        return Err(format!("в задании должно быть от 1 до {MAX_STEPS} шагов"));
    }
    let any_octave = params.any_octave.unwrap_or(false);
    let steps = params
        .steps
        .into_iter()
        .enumerate()
        .map(|(index, step)| {
            let number = index + 1;
            let notes = parse_chord(&step.notes).map_err(|e| format!("шаг {number}: {e}"))?;
            if notes.is_empty() {
                return Err(format!("шаг {number}: нет нот"));
            }
            Ok(Step {
                notes,
                hint: step.hint,
            })
        })
        .collect::<Result<_, _>>()?;
    let reveal = match params.reveal {
        Some(RevealParams::Always) => Reveal::Always,
        Some(RevealParams::OnRequest) => Reveal::OnRequest,
        Some(RevealParams::AfterMistakes) | None => Reveal::AfterMistakes,
    };
    Ok(Exercise::new(
        params.title,
        params.instruction,
        params.details.filter(|text| !text.trim().is_empty()),
        steps,
        reveal,
        any_octave,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exercise(json: serde_json::Value) -> Result<Exercise, String> {
        parse_exercise(serde_json::from_value(json).unwrap())
    }

    #[test]
    fn bad_input_is_explained_not_panicked() {
        let steps = |steps| serde_json::json!({"title": "", "instruction": "", "steps": steps});
        assert!(exercise(steps(serde_json::json!([{"notes": ["C4", "E4"]}]))).is_ok());
        for (bad, expected) in [
            (serde_json::json!([]), "шагов"),
            (serde_json::json!([{"notes": []}]), "шаг 1: нет нот"),
            (
                serde_json::json!([{"notes": ["C4"]}, {"notes": ["C7"]}]),
                "шаг 2: ноты C7",
            ),
            (
                serde_json::json!([{"notes": ["C#4", "Db4"]}]),
                "повторяется",
            ),
        ] {
            let error = exercise(steps(bad)).err().unwrap();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn bad_exercise_in_series_is_named() {
        let series = |notes: &[&str]| {
            let one = |note| serde_json::json!({"title": "", "instruction": "", "steps": [{"notes": [note]}]});
            let exercises: Vec<_> = notes.iter().map(one).collect();
            parse_series(serde_json::from_value(exercises.into()).unwrap())
        };
        assert_eq!(series(&["C4", "D4"]).ok().unwrap().len(), 2);
        assert!(series(&[]).is_err());
        let error = series(&["C4", "C7"]).err().unwrap();
        assert!(error.starts_with("задание 2: шаг 1: "), "{error}");
    }

    #[test]
    fn colors_are_names_or_hex() {
        assert_eq!(parse_color("Red"), Ok(RED));
        assert_eq!(parse_color("#00fF7f"), Ok(0x00ff7f));
        for bad in ["", "#", "#12345", "#1234567", "#+12345", "#ффф", "pink"] {
            assert!(parse_color(bad).is_err(), "{bad}");
        }
    }

    /// ИИ может вернуть подсветку из get_state в highlight_keys, и она не изменится.
    #[test]
    fn highlight_report_can_be_sent_back() {
        let keys = serde_json::json!([
            {"note": "Bb3", "color": "green", "label": "1"},
            {"note": "F#4", "color": "#00000a"},
        ]);
        let report = |keys| {
            let keys = parse_highlights(serde_json::from_value(keys).unwrap()).unwrap();
            serde_json::to_value(keys.iter().map(Highlight::report).collect::<Vec<_>>()).unwrap()
        };
        let first = report(keys);
        assert_eq!(first[0]["note"], "Bb3");
        assert_eq!(first[0]["label"], "1");
        assert_eq!(
            first[1],
            serde_json::json!({"note": "F#4", "color": "#00000a"})
        );
        assert_eq!(report(first.clone()), first);
    }

    /// Claude Code обрезает инструкции длиннее 2 КБ.
    #[test]
    fn instructions_are_not_truncated() {
        assert!(INSTRUCTIONS.chars().count() <= 2000);
    }

    #[test]
    fn channel_meta_has_only_strings() {
        let note = Note::parse("F#3").unwrap();
        let params = channel_params(&Event::Key { note, velocity: 90 });
        assert_eq!(params["meta"]["note"], "F#3");
        let meta = params["meta"].as_object().unwrap();
        assert!(meta.values().all(serde_json::Value::is_string));
    }

    #[test]
    fn demo_duration_follows_tempo() {
        let demo = |json| parse_demo(serde_json::from_value(json).unwrap());
        let two = serde_json::json!({"chords": [{"notes": ["C4"]}, {"notes": [], "beats": 3}], "tempo": 120});
        assert_eq!(demo(two).unwrap().duration(), Duration::from_secs(2));
        for bad in [
            serde_json::json!({"chords": []}),
            serde_json::json!({"chords": [{"notes": ["C4"]}], "tempo": 0}),
            serde_json::json!({"chords": [{"notes": ["C4"], "beats": -1}]}),
            serde_json::json!({"chords": [{"notes": ["C4"], "beats": 64}], "tempo": 20}),
        ] {
            assert!(demo(bad).is_err());
        }
    }
}
