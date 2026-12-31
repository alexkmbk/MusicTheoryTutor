//! Посредник между MCP-клиентом и окном пианино.
//!
//! Клиент, например Claude Code, запускает эту программу и общается с ней через
//! stdin и stdout. Она передаёт строки открытому окну, а если его нет, открывает.
//! Когда окно перезапустили, она подключается к новому и сама повторяет знакомство
//! (`initialize`), поэтому клиент перезапуска не замечает.
//!
//! Это отдельный exe, чтобы сеанс клиента не мешал пересобирать пианино.

mod pipe;

use std::{
    io,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines, ReadHalf, WriteHalf, split},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    time::{sleep, timeout},
};

const APP: &str = "music-theory-tutor.exe";
/// Окно на мгновение пропадает из виду, когда меняет клиента.
const GAP: Duration = Duration::from_millis(400);
/// Прежний клиент отключается не сразу.
const BUSY_TIMEOUT: Duration = Duration::from_secs(8);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Как часто искать окно, если его закрыли.
const SEARCH_INTERVAL: Duration = Duration::from_secs(1);

const NO_WINDOW: &str = "окно пианино закрыто";

struct Window {
    lines: Lines<BufReader<ReadHalf<NamedPipeClient>>>,
    writer: WriteHalf<NamedPipeClient>,
}

impl Window {
    async fn send(&mut self, line: &str) -> io::Result<()> {
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.write_all(b"\n").await?;
        self.writer.flush().await
    }

    /// Повторяет новому окну знакомство, которое клиент уже провёл с прежним.
    async fn repeat_handshake(&mut self, handshake: &Handshake) -> io::Result<()> {
        let Some(initialize) = &handshake.initialize else {
            return Ok(());
        };
        self.send(initialize).await?;
        let reply = timeout(HANDSHAKE_TIMEOUT, self.lines.next_line()).await??;
        reply.ok_or(io::ErrorKind::UnexpectedEof)?;
        if let Some(initialized) = &handshake.initialized {
            self.send(initialized).await?;
        }
        Ok(())
    }
}

/// Строки, с которых клиент начал общение.
#[derive(Default)]
struct Handshake {
    initialize: Option<String>,
    initialized: Option<String>,
}

#[derive(Default)]
struct Bridge {
    window: Option<Window>,
    handshake: Handshake,
    /// Запросы клиента, на которые окно ещё не ответило.
    pending: Vec<Value>,
}

impl Bridge {
    async fn handle_client(&mut self, line: String) {
        let message: Value = serde_json::from_str(&line).unwrap_or_default();
        let method = message["method"].as_str().unwrap_or_default();
        // Запрос отличается от уведомления и от ответа тем, что есть и id, и method.
        let request = message.get("id").filter(|_| !method.is_empty());

        if self.window.is_none() {
            if method == "ping" {
                reply(&json!({"jsonrpc": "2.0", "id": request, "result": {}})).await;
                return;
            }
            // Закрытое учеником окно открываем снова, только если ИИ что-то делает.
            let launch = matches!(method, "initialize" | "tools/call");
            if let Err(error) = self.connect(launch).await {
                if let Some(id) = request {
                    reply_error(id, &error).await;
                }
                return;
            }
        }
        match method {
            "initialize" => self.handshake.initialize = Some(line.clone()),
            "notifications/initialized" => self.handshake.initialized = Some(line.clone()),
            _ => {}
        }
        self.pending.extend(request.cloned());
        if let Some(window) = &mut self.window
            && window.send(&line).await.is_err()
        {
            self.window_closed().await;
        }
    }

    async fn handle_window(&mut self, line: String) {
        let message: Value = serde_json::from_str(&line).unwrap_or_default();
        if message.get("method").is_none() {
            self.pending.retain(|id| *id != message["id"]);
        }
        print(&line).await;
    }

    async fn window_closed(&mut self) {
        self.window = None;
        for id in std::mem::take(&mut self.pending) {
            reply_error(&id, NO_WINDOW).await;
        }
    }

    async fn connect(&mut self, launch: bool) -> Result<(), String> {
        let (reader, writer) = split(find_window(launch).await?);
        let mut window = Window {
            lines: BufReader::new(reader).lines(),
            writer,
        };
        window
            .repeat_handshake(&self.handshake)
            .await
            .map_err(|error| format!("пианино не отвечает: {error}"))?;
        self.window = Some(window);
        Ok(())
    }

    /// Следующая строка от окна. `None` — окно закрылось. Без окна ищет новое.
    async fn next_from_window(&mut self) -> Option<String> {
        match &mut self.window {
            Some(window) => window.lines.next_line().await.ok().flatten(),
            None => {
                sleep(SEARCH_INTERVAL).await;
                None
            }
        }
    }
}

/// Подключается к окну. Если его нет и `launch`, открывает и ждёт.
async fn find_window(launch: bool) -> Result<NamedPipeClient, String> {
    const NOT_FOUND: i32 = 2;
    const PIPE_BUSY: i32 = 231;
    let started = Instant::now();
    let mut launched = false;
    loop {
        let error = match ClientOptions::new().open(pipe::name()) {
            Ok(client) => return Ok(client),
            Err(error) => error,
        };
        match error.raw_os_error() {
            Some(PIPE_BUSY) if !launch || started.elapsed() > BUSY_TIMEOUT => {
                return Err("к пианино уже подключён другой ИИ".into());
            }
            Some(PIPE_BUSY) => {}
            Some(NOT_FOUND) if !launch => return Err(NO_WINDOW.into()),
            Some(NOT_FOUND) if launched => {
                if started.elapsed() > LAUNCH_TIMEOUT {
                    return Err("пианино не открылось".into());
                }
            }
            Some(NOT_FOUND) => {
                if started.elapsed() > GAP {
                    open_window()
                        .map_err(|error| format!("не удалось открыть пианино: {error}"))?;
                    launched = true;
                }
            }
            _ => return Err(format!("не удалось подключиться к пианино: {error}")),
        }
        sleep(Duration::from_millis(50)).await;
    }
}

/// Запускает пианино, которое лежит рядом. Оно не зависит от посредника и
/// остаётся открытым после него.
fn open_window() -> io::Result<()> {
    const DETACHED_PROCESS: u32 = 8;
    keep_std_handles_private();
    Command::new(std::env::current_exe()?.with_file_name(APP))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS)
        .spawn()?;
    Ok(())
}

/// Иначе окно унаследует stdout посредника, и клиент не узнает, что тот завершился.
fn keep_std_handles_private() {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    const HANDLE_FLAG_INHERIT: u32 = 1;
    unsafe extern "system" {
        fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    }
    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        // SAFETY: функция меняет только признак наследования, а неверный
        // дескриптор отвергает с ошибкой, которая здесь не важна.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

async fn print(line: &str) {
    let mut stdout = tokio::io::stdout();
    let line = format!("{line}\n");
    // Ошибка значит, что клиент ушёл: об этом скажет и конец stdin.
    _ = stdout.write_all(line.as_bytes()).await;
    _ = stdout.flush().await;
}

async fn reply(message: &Value) {
    print(&message.to_string()).await;
}

async fn reply_error(id: &Value, message: &str) {
    let error = json!({"code": -32000, "message": message});
    reply(&json!({"jsonrpc": "2.0", "id": id, "error": error})).await;
}

async fn run() {
    let mut client = BufReader::new(tokio::io::stdin()).lines();
    let mut bridge = Bridge::default();
    loop {
        tokio::select! {
            line = client.next_line() => match line {
                Ok(Some(line)) => bridge.handle_client(line).await,
                _ => return,
            },
            line = bridge.next_from_window() => match line {
                Some(line) => bridge.handle_window(line).await,
                None if bridge.window.is_some() => bridge.window_closed().await,
                // Окно могли открыть заново, например по F5.
                None if bridge.handshake.initialize.is_some() => {
                    _ = bridge.connect(false).await;
                }
                None => {}
            },
        }
    }
}

fn main() -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run());
    // Чтение stdin может ещё висеть в фоновом потоке, ждать его незачем.
    runtime.shutdown_background();
    Ok(())
}
