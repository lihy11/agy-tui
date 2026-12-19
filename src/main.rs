//! agy-tui：面向 Antigravity CLI (`agy`) 打造的超轻量终端 TUI 前端，附带兼容标准 ACP v1 后端。
//! 默认直连 `agy acp`，亦可通过 `--cmd` 对接其他支持 ACP v1 的 Agent Server。

mod acp;
mod app;
mod background;
mod clipboard;
#[cfg(all(unix, not(target_os = "macos")))]
mod clipboard_unix;
mod completion;
mod diff;
mod editor;
mod input;
mod keyboard;
mod linebreak;
mod markdown;
mod paste;
mod paths;
mod rich_media;
mod sanitize;
mod subagent;
mod term_image;
mod theme;
mod todo;
mod transcript;
mod ui;
mod update;
mod wechat;
mod worker;

use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};
use crossterm::cursor;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyEventKind, poll, read,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use crossterm::{execute, queue};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::acp::{AcpClient, AcpEvent};
use crate::app::{App, UserPrefs};
use crate::ui::rows::ToolLabelStyle;
use crate::wechat::{WechatEvent, cli::WechatCliArgs};
use crate::worker::{WorkerControlCall, cli::WorkerCliArgs, server::WorkerControlServer};

#[derive(Subcommand, Debug)]
enum RootCommand {
    /// 检查 GitHub Releases 最新版本并自动下载替换当前二进制
    Update(update::UpdateCliArgs),
    /// 微信接入管理与发文件子命令（login / send-file / send-text / status）
    Wechat(WechatCliArgs),
    /// 供运行中的 Agent 调用的 Worker 并行会话编排子命令（spawn / send / wait / backends / merge / list / status / cancel / close）
    Worker(WorkerCliArgs),
}

#[derive(Parser, Debug)]
#[command(
    name = "agy-tui",
    version,
    about = "面向 Antigravity CLI (agy) 的高颜值轻量终端前端（附带兼容其他 ACP v1 后端）"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<RootCommand>,

    /// ACP 后端命令（默认："agy acp"；支持附带参数如 "agy acp --sandbox"）
    #[arg(long, default_value = "agy acp")]
    cmd: String,

    /// ACP 握手后自动调用的认证方式（如 gemini-api-key）
    #[arg(long = "auth-method")]
    auth_method: Option<String>,

    /// 启动新会话或恢复会话时默认切换的模型 ID（如 gemini-4-argon）
    #[arg(long)]
    model: Option<String>,

    /// 本次启动默认思考等级（如 low / medium / high / xhigh，不改写本地 prefs.json）
    #[arg(long)]
    effort: Option<String>,

    /// 会话工作目录（默认当前目录）
    #[arg(long)]
    cwd: Option<PathBuf>,

    /// 启动时直接恢复指定会话 ID
    #[arg(short, long)]
    resume: Option<String>,

    /// 指定内置或自定义主题 ID（如 catppuccin-mocha / rose-pine / kanagawa-wave / nord / miyu-paper / terminal）
    #[arg(long)]
    theme: Option<String>,

    /// 透明背景（继承宿主终端底色，不铺主题底色）
    #[arg(long)]
    transparent: bool,

    /// 启动时隐藏右侧边栏
    #[arg(long)]
    no_sidebar: bool,

    /// 工具调用描述风格（zh 中文标签 / en 语义英文，如 Ran / Read / Edited / Explored）
    #[arg(long = "tool-labels")]
    tool_labels: Option<String>,

    /// 启动时强制启用微信接入异步守护（覆盖配置）
    #[arg(long, conflicts_with = "no_wechat")]
    wechat: bool,

    /// 启动时禁用微信接入异步守护（覆盖配置）
    #[arg(long = "no-wechat", conflicts_with = "wechat")]
    no_wechat: bool,

    /// 离线预览渲染效果（不启动后端，直接展示复杂表格/代码块/思考折叠样例）
    #[arg(long)]
    demo: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // 1. 若指定了子命令（update / wechat / worker），执行一次性 CLI 操作后直接退出，不进入 TUI 备用屏
    if let Some(cmd) = cli.command {
        return match cmd {
            RootCommand::Update(update_args) => update::run_cli(update_args).await,
            RootCommand::Wechat(wx_args) => wechat::cli::run_cli(wx_args).await,
            RootCommand::Worker(worker_args) => worker::cli::run_cli(worker_args).await,
        };
    }
    let prefs = UserPrefs::load();

    let requested_theme = cli.theme.as_deref().unwrap_or(&prefs.theme);
    let paint_bg = if cli.transparent { false } else { prefs.paint_bg };
    theme::init_by_id(requested_theme, paint_bg);

    let cwd = cli
        .cwd
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .to_string_lossy()
        .into_owned();

    // 2. 启动本实例 Worker 本地控制端口，并将其环境变量注入宿主 ACP 后端子进程
    let (worker_call_tx, mut worker_call_rx) = mpsc::unbounded_channel::<WorkerControlCall>();
    let (worker_event_tx, mut worker_event_rx) = mpsc::unbounded_channel::<(u64, AcpEvent)>();
    let mut worker_ctl = if cli.demo {
        None
    } else {
        WorkerControlServer::start(worker_call_tx).await.ok()
    };
    let primary_env = worker_ctl
        .as_ref()
        .map(|srv| srv.env_vars(None, 0))
        .unwrap_or_default();

    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<AcpEvent>();
    let (program, args) = parse_command(&cli.cmd);
    let local_agy = !cli.demo
        && args.first().is_some_and(|arg| arg == "acp")
        && std::path::Path::new(&program)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("agy")
                    || name.eq_ignore_ascii_case("agy.exe")
                    || name.eq_ignore_ascii_case("agycli")
            });
    let app_data_dir_arg = extract_app_data_dir_arg(&args);
    let client = if cli.demo {
        None
    } else {
        update::spawn_startup_update_check(event_tx.clone());
        Some(AcpClient::spawn_with_options(
            program,
            args,
            cwd.clone(),
            primary_env,
            cli.auth_method.clone(),
            event_tx,
        )?)
    };

    let show_sidebar = if cli.no_sidebar {
        false
    } else {
        prefs.show_sidebar
    };
    let mut app = App::new(client, cwd, cli.resume, show_sidebar, cli.demo);
    if let Some(srv) = &worker_ctl {
        app.workers.configure(
            cli.cmd.clone(),
            cli.auth_method.clone(),
            srv.addr.clone(),
            srv.token.clone(),
            worker_event_tx,
        );
    }
    app.queued_mode = prefs.queued_mode;
    app.tool_labels = cli
        .tool_labels
        .as_deref()
        .and_then(ToolLabelStyle::parse)
        .unwrap_or(prefs.tool_labels);
    app.apply_display_prefs(prefs.thought_compact, prefs.todos_compact);
    app.persisted_thought_level = prefs.thought_level.clone();
    app.preferred_thought_level = cli.effort.clone().or(prefs.thought_level);
    app.preferred_model = cli.model.clone();
    if local_agy
        && let Some(root) = paths::agy_brain_dir_for(app_data_dir_arg.as_deref())
    {
        app.subagents.enable_local(root);
    }

    // 2. 按配置异步启动微信接入守护（不阻塞终端初始化与首帧渲染）
    let (wechat_tx, mut wechat_rx) = mpsc::unbounded_channel::<WechatEvent>();
    let wechat_enabled = if cli.wechat {
        true
    } else if cli.no_wechat {
        false
    } else {
        prefs.wechat_enabled
    };
    app.init_wechat(wechat_tx, !cli.demo && wechat_enabled, prefs.wechat_enabled);

    // 终端初始化与 panic 还原保护
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_terminal();
        orig_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    // 静音进程级 stderr（防止 ratex-unicode-font 等第三方库直接 eprintln! 冲毁 TUI 备用屏）
    silence_stderr();
    // 在开启鼠标/键盘增强协议与后台输入线程前完成一次有界终端图形能力探测（兼容 Herdr 等封装终端的 Kitty Graphics），
    // 并保留探测窗口内用户提前输入的普通事件交给主循环回放。
    let initial_events = term_image::probe::initialize_terminal_graphics();
    if term_image::detect_protocol() == term_image::ImageProtocol::Kitty {
        let _ = stdout.write_all(term_image::encode::KITTY_DELETE_ALL_PLACEMENTS.as_bytes());
    }
    execute!(
        stdout,
        EnableBracketedPaste,
        EnableMouseCapture,
        EnableFocusChange,
        cursor::SetCursorStyle::BlinkingBar
    )?;
    keyboard::enable(&mut stdout);
    // 使用 64KB 缓冲包裹 stdout，配合 DEC Mode 2026 同步更新，保证整帧原子提交不撕裂
    let backend = CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, stdout));
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let result = run_loop(
        &mut terminal,
        &mut app,
        &mut event_rx,
        &mut wechat_rx,
        &mut worker_call_rx,
        &mut worker_event_rx,
        initial_events,
    )
    .await;

    if let Some(srv) = &mut worker_ctl {
        srv.shutdown();
    }
    app.workers.shutdown_all().await;
    app.shutdown_wechat();
    if let Some(client) = &app.client {
        client.shutdown().await;
    }
    let _ = restore_terminal();
    result
}

/// 非阻塞事件排空超时：
/// 在 `crossterm` 的 `use-dev-tty` Unix 后端中，`Duration::ZERO` 会被 `while !t.is_zero()` 直接跳过；
/// 使用 `200µs` 既不会在构造 `PollTimeout` 到进入循环的极短时间内过期，又在底层 `filedescriptor::poll`
/// 中按毫秒截断为 `0ms` 纯非阻塞。
const NONBLOCK_POLL_TIMEOUT: Duration = Duration::from_micros(200);

/// 独立终端输入读取线程控制器（支持外部编辑器期间暂停释放 `/dev/tty` 与退出时优雅停机）。
struct TerminalInputControl {
    stop: AtomicBool,
    pause_requested: AtomicBool,
    paused: Mutex<bool>,
    cv: Condvar,
}

struct TerminalInputReader {
    ctrl: Arc<TerminalInputControl>,
    rx: mpsc::UnboundedReceiver<Event>,
}

impl TerminalInputReader {
    /// 启动后台阻塞输入线程，将终端事件转发至异步通道供 `tokio::select!` 即时消费。
    ///
    /// 返回:
    /// - 包含事件接收端与暂停控制器的 `TerminalInputReader`
    fn spawn() -> Self {
        let ctrl = Arc::new(TerminalInputControl {
            stop: AtomicBool::new(false),
            pause_requested: AtomicBool::new(false),
            paused: Mutex::new(false),
            cv: Condvar::new(),
        });
        let (tx, rx) = mpsc::unbounded_channel();
        let worker_ctrl = Arc::clone(&ctrl);

        std::thread::spawn(move || {
            loop {
                if worker_ctrl.stop.load(Ordering::Acquire) {
                    break;
                }
                // 1. 外部编辑器需要独占 /dev/tty 时，先确认暂停并等待恢复信号
                if worker_ctrl.pause_requested.load(Ordering::Acquire) {
                    let mut guard = worker_ctrl
                        .paused
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    *guard = true;
                    worker_ctrl.cv.notify_all();
                    while worker_ctrl.pause_requested.load(Ordering::Acquire)
                        && !worker_ctrl.stop.load(Ordering::Acquire)
                    {
                        guard = worker_ctrl
                            .cv
                            .wait(guard)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                    *guard = false;
                    continue;
                }
                // 2. 以 40ms 轮询终端事件，收到事件后立即排空积压批量送入异步通道
                match poll(Duration::from_millis(40)) {
                    Ok(true) => {
                        if worker_ctrl.pause_requested.load(Ordering::Acquire)
                            || worker_ctrl.stop.load(Ordering::Acquire)
                        {
                            continue;
                        }
                        if let Ok(ev) = read() {
                            if tx.send(ev).is_err() {
                                break;
                            }
                            while !worker_ctrl.pause_requested.load(Ordering::Acquire)
                                && !worker_ctrl.stop.load(Ordering::Acquire)
                                && poll(NONBLOCK_POLL_TIMEOUT).unwrap_or(false)
                            {
                                match read() {
                                    Ok(next_ev) => {
                                        if tx.send(next_ev).is_err() {
                                            return;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                        }
                    }
                    Ok(false) => {}
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        });

        Self { ctrl, rx }
    }

    /// 暂停输入线程并同步等待其彻底停止读取 `/dev/tty`（供 `$EDITOR` 外部编辑器安全接管终端）。
    fn pause(&mut self) {
        self.ctrl.pause_requested.store(true, Ordering::Release);
        let mut guard = self
            .ctrl
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*guard {
            guard = self
                .ctrl
                .cv
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        while self.rx.try_recv().is_ok() {}
    }

    /// 恢复输入线程继续读取终端事件（外部编辑器退出后调用）。
    fn resume(&mut self) {
        while self.rx.try_recv().is_ok() {}
        let _guard = self
            .ctrl
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ctrl.pause_requested.store(false, Ordering::Release);
        self.ctrl.cv.notify_all();
    }

    /// 通知输入线程退出。
    fn stop(&self) {
        self.ctrl.stop.store(true, Ordering::Release);
        self.ctrl.pause_requested.store(false, Ordering::Release);
        self.ctrl.cv.notify_all();
    }
}

/// 使用 DEC Mode 2026 同步输出 + 帧内隐藏光标完成原子重绘，避免终端硬件光标在正文与输入框之间跳动。
///
/// 参数:
/// - `terminal`: 带缓冲的终端实例
/// - `app`: 应用状态机
///
/// 返回:
/// - 绘制或终端写入失败时返回错误
fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<BufWriter<io::Stdout>>>,
    app: &mut App,
    image_presenter: &mut term_image::TerminalImagePresenter,
) -> Result<()> {
    // 1. 挂起终端同步刷新并先隐藏硬件光标，防止写入正文差异时暴露光标移动轨迹
    queue!(
        terminal.backend_mut(),
        BeginSynchronizedUpdate,
        cursor::Hide
    )?;
    // 2. 执行 ratatui 整帧差异渲染（内部在末尾将光标定位到输入框并恢复显示）；
    //    在 iTerm2 / VS Code / Sixel 协议且存在活跃图片时顺带捕获帧缓冲区，供清理旧图时无损重放单元格
    let capture_buf = matches!(
        term_image::detect_protocol(),
        term_image::ImageProtocol::Iterm | term_image::ImageProtocol::Sixel
    );
    let mut frame_buf: Option<ratatui::buffer::Buffer> = None;
    let draw_res = terminal
        .draw(|f| {
            app.render(f);
            if capture_buf
                && image_presenter.needs_frame_buffer(!app.last_hits.image_placements.is_empty())
            {
                frame_buf = Some(f.buffer_mut().clone());
            }
        })
        .map(|_| ());
    // 2.5 物理擦拭正文右侧 1~2 列空白槽，防止字体宽窄偏差导致残影滞留
    let scrub_res = if draw_res.is_ok()
        && let Some(gutter) = app.last_hits.right_gutter_scrub
    {
        sanitize::scrub_gutter_spaces(
            terminal.backend_mut(),
            gutter,
            theme::palette().background,
            app.last_hits.cursor_pos,
        )
    } else {
        Ok(())
    };
    // 3. 在同一同步帧内叠绘原生高清终端图片（Kitty / iTerm2 / Sixel），并在需要时恢复硬件光标
    let img_res = if draw_res.is_ok() && scrub_res.is_ok() {
        image_presenter
            .present_with_buffer(
                terminal.backend_mut(),
                &app.last_hits.image_placements,
                app.last_hits.cursor_pos,
                frame_buf.as_ref(),
            )
            .map_err(anyhow::Error::from)
    } else {
        Ok(())
    };
    // 4. 无论绘制是否出错，都必须关闭同步更新并冲刷缓冲，防止终端画面挂起
    let end_res = execute!(terminal.backend_mut(), EndSynchronizedUpdate);
    draw_res?;
    scrub_res?;
    img_res?;
    end_res?;
    Ok(())
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<BufWriter<io::Stdout>>>,
    app: &mut App,
    event_rx: &mut mpsc::UnboundedReceiver<AcpEvent>,
    wechat_rx: &mut mpsc::UnboundedReceiver<WechatEvent>,
    worker_call_rx: &mut mpsc::UnboundedReceiver<WorkerControlCall>,
    worker_event_rx: &mut mpsc::UnboundedReceiver<(u64, AcpEvent)>,
    initial_events: Vec<Event>,
) -> Result<()> {
    let mut term_input = TerminalInputReader::spawn();
    let mut image_presenter = term_image::TerminalImagePresenter::new();
    rich_media::svg::prewarm_fontdb_background();
    let mut last_tick = std::time::Instant::now();
    let mut last_anim_draw = std::time::Instant::now();
    let mut last_bg_draw = std::time::Instant::now();
    let mut last_frame_draw = std::time::Instant::now()
        .checked_sub(Duration::from_millis(32))
        .unwrap_or_else(std::time::Instant::now);
    let mut dirty = true;
    let mut mouse_coalesce_only = false;

    // 回放启动图形探测期间用户提前输入的普通事件
    for (i, ev) in initial_events.iter().enumerate() {
        let has_more = initial_events[i + 1..]
            .iter()
            .any(|e| matches!(e, Event::Key(k) if k.kind != KeyEventKind::Release));
        match ev {
            Event::Key(key) => app.handle_key_queued(*key, has_more),
            Event::Paste(text) => app.handle_paste(text.clone()),
            Event::Mouse(mouse) => {
                let _ = app.handle_mouse(*mouse);
            }
            _ => {}
        }
    }

    loop {
        if app.external_editor_pending {
            app.external_editor_pending = false;
            let initial = app.prepare_external_editor_buffer();
            term_input.pause();
            let _ = image_presenter.clear_all(terminal.backend_mut());
            let _ = terminal.backend_mut().flush();
            let _ = restore_terminal();
            let edited = editor::edit_in_external_editor(&initial).map_err(|e| e.to_string());
            resume_terminal(app.mouse_capture)?;
            app.terminal_focused = true;
            terminal.clear()?;
            // 丢弃退出编辑器时残留在终端缓冲区的按键事件，防止误触发发送
            while poll(NONBLOCK_POLL_TIMEOUT).unwrap_or(false) {
                let _ = read();
            }
            term_input.resume();
            app.apply_external_editor_result(edited);
            dirty = true;
        }

        if let Some(enable) = app.mouse_toggle_pending.take() {
            if enable {
                let _ = execute!(io::stdout(), EnableMouseCapture);
            } else {
                let _ = execute!(io::stdout(), DisableMouseCapture);
            }
            dirty = true;
            mouse_coalesce_only = false;
        }

        // 先非阻塞清空全部已到的 ACP、微信与 Worker 控制事件
        while let Ok(ev) = event_rx.try_recv() {
            app.handle_acp_event(ev);
            dirty = true;
            mouse_coalesce_only = false;
        }
        while let Ok(ev) = wechat_rx.try_recv() {
            app.handle_wechat_event(ev);
            dirty = true;
            mouse_coalesce_only = false;
        }
        while let Ok(call) = worker_call_rx.try_recv() {
            app.handle_worker_control_call(call);
            dirty = true;
            mouse_coalesce_only = false;
        }
        while let Ok((bid, ev)) = worker_event_rx.try_recv() {
            app.handle_worker_acp_event(bid, ev);
            dirty = true;
            mouse_coalesce_only = false;
        }

        if app.tick_timers() {
            dirty = true;
            mouse_coalesce_only = false;
        }

        let animating = app.is_generating() || app.connecting;
        let has_bg = app.has_background_tasks();
        if (animating || has_bg) && last_tick.elapsed() >= Duration::from_millis(80) {
            app.tick = app.tick.wrapping_add(1);
            last_tick = std::time::Instant::now();
        }

        // 1. 鼠标高频滚轮/悬停/拖拽按 16ms（60 FPS）帧合并窗口节流，键盘与点击则立即渲染
        let frame_elapsed = last_frame_draw.elapsed();
        let mouse_throttled = dirty
            && mouse_coalesce_only
            && frame_elapsed < Duration::from_millis(16);
        let anim_due = animating && last_anim_draw.elapsed() >= Duration::from_millis(32);
        let bg_tick_due = has_bg && last_bg_draw.elapsed() >= Duration::from_millis(250);
        if app.graphics_reset_pending {
            app.graphics_reset_pending = false;
            let _ = image_presenter.reset_kitty_graphics(terminal.backend_mut());
            dirty = true;
            mouse_coalesce_only = false;
        }

        if (dirty && !mouse_throttled) || anim_due || bg_tick_due {
            draw_frame(terminal, app, &mut image_presenter)?;
            dirty = false;
            mouse_coalesce_only = false;
            let now = std::time::Instant::now();
            last_frame_draw = now;
            if anim_due || animating {
                last_anim_draw = now;
            }
            if bg_tick_due {
                last_bg_draw = now;
            }
        }

        if app.should_quit {
            let _ = image_presenter.clear_all(terminal.backend_mut());
            let _ = terminal.backend_mut().flush();
            break;
        }

        // 事件驱动等待：同时监听终端输入、ACP 异步流与精确计算的定时唤醒（彻底空闲时 0 唤醒）
        let mut wait_delay = app.next_timer_delay();
        if mouse_throttled {
            let rem = Duration::from_millis(16).saturating_sub(frame_elapsed);
            wait_delay = Some(wait_delay.map_or(rem, |cur| cur.min(rem)));
        }
        if animating {
            let rem = Duration::from_millis(32).saturating_sub(last_anim_draw.elapsed());
            wait_delay = Some(wait_delay.map_or(rem, |cur| cur.min(rem)));
        } else if has_bg {
            let rem = Duration::from_millis(250).saturating_sub(last_bg_draw.elapsed());
            wait_delay = Some(wait_delay.map_or(rem, |cur| cur.min(rem)));
        }

        tokio::select! {
            maybe_term = term_input.rx.recv() => {
                let Some(first_ev) = maybe_term else {
                    break;
                };
                let mut batch = Vec::with_capacity(16);
                batch.push(first_ev);
                while batch.len() < 512 {
                    match term_input.rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                for i in 0..batch.len() {
                    let has_more_in_batch = batch[i + 1..].iter().any(|ev| {
                        matches!(ev, Event::Key(k) if k.kind != KeyEventKind::Release)
                    });
                    let has_more_keys = has_more_in_batch || !term_input.rx.is_empty();
                    match &batch[i] {
                        Event::Key(key) => {
                            app.terminal_focused = true;
                            app.handle_key_queued(*key, has_more_keys);
                            dirty = true;
                            mouse_coalesce_only = false;
                        }
                        Event::Paste(text) => {
                            app.terminal_focused = true;
                            app.handle_paste(text.clone());
                            dirty = true;
                            mouse_coalesce_only = false;
                        }
                        Event::FocusLost => {
                            if app.terminal_focused {
                                app.terminal_focused = false;
                                dirty = true;
                                mouse_coalesce_only = false;
                            }
                        }
                        Event::FocusGained => {
                            if !app.terminal_focused {
                                app.terminal_focused = true;
                                dirty = true;
                                mouse_coalesce_only = false;
                            }
                        }
                        Event::Mouse(mouse) => {
                            let is_high_freq = matches!(
                                mouse.kind,
                                crossterm::event::MouseEventKind::ScrollUp
                                    | crossterm::event::MouseEventKind::ScrollDown
                                    | crossterm::event::MouseEventKind::Moved
                                    | crossterm::event::MouseEventKind::Drag(_)
                            );
                            if app.handle_mouse(*mouse) {
                                if !dirty {
                                    mouse_coalesce_only = is_high_freq;
                                } else if !is_high_freq {
                                    mouse_coalesce_only = false;
                                }
                                dirty = true;
                            }
                        }
                        Event::Resize(_, _) => {
                            dirty = true;
                            mouse_coalesce_only = false;
                        }
                    }
                }
            }
            maybe_acp = event_rx.recv() => {
                if let Some(ev) = maybe_acp {
                    app.handle_acp_event(ev);
                    dirty = true;
                    while let Ok(next_ev) = event_rx.try_recv() {
                        app.handle_acp_event(next_ev);
                    }
                }
            }
            maybe_wx = wechat_rx.recv() => {
                if let Some(ev) = maybe_wx {
                    app.handle_wechat_event(ev);
                    dirty = true;
                    while let Ok(next_ev) = wechat_rx.try_recv() {
                        app.handle_wechat_event(next_ev);
                    }
                }
            }
            maybe_call = worker_call_rx.recv() => {
                if let Some(call) = maybe_call {
                    app.handle_worker_control_call(call);
                    dirty = true;
                    while let Ok(next_call) = worker_call_rx.try_recv() {
                        app.handle_worker_control_call(next_call);
                    }
                }
            }
            maybe_worker_ev = worker_event_rx.recv() => {
                if let Some((bid, ev)) = maybe_worker_ev {
                    app.handle_worker_acp_event(bid, ev);
                    dirty = true;
                    while let Ok((nbid, next_ev)) = worker_event_rx.try_recv() {
                        app.handle_worker_acp_event(nbid, next_ev);
                    }
                }
            }
            () = async {
                match wait_delay {
                    Some(d) => tokio::time::sleep(d).await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
    term_input.stop();
    Ok(())
}

fn restore_terminal() -> Result<()> {
    let mut stdout = io::stdout();
    // 1. 必须在离开备用屏之前弹出 Kitty 键盘增强协议，并解除同步更新与光标隐藏
    keyboard::disable(&mut stdout);
    execute!(
        stdout,
        EndSynchronizedUpdate,
        cursor::SetCursorStyle::DefaultUserShape,
        cursor::Show,
        DisableFocusChange,
        DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen
    )?;
    let _ = stdout.flush();
    disable_raw_mode()?;
    restore_stderr();
    Ok(())
}

fn resume_terminal(mouse_capture: bool) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableFocusChange,
        cursor::SetCursorStyle::BlinkingBar
    )?;
    silence_stderr();
    if mouse_capture {
        execute!(stdout, EnableMouseCapture)?;
    }
    keyboard::enable(&mut stdout);
    Ok(())
}

/// 备用屏激活期间重定向进程级 `stderr` 到空设备，彻底拦截第三方渲染库（如 `ratex-unicode-font`）的裸 `eprintln!` 日志。
#[cfg(unix)]
static SAVED_STDERR_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(unix)]
fn silence_stderr() {
    use std::os::unix::io::AsRawFd;

    if SAVED_STDERR_FD.load(Ordering::Acquire) >= 0 {
        return;
    }
    let Ok(devnull) = std::fs::OpenOptions::new().write(true).open("/dev/null") else {
        return;
    };
    let saved = unsafe { libc::dup(libc::STDERR_FILENO) };
    if saved < 0 {
        return;
    }
    unsafe {
        libc::fcntl(saved, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    if SAVED_STDERR_FD
        .compare_exchange(-1, saved, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        unsafe {
            libc::close(saved);
        }
        return;
    }
    let _ = io::stderr().flush();
    unsafe {
        libc::dup2(devnull.as_raw_fd(), libc::STDERR_FILENO);
    }
}

#[cfg(unix)]
fn restore_stderr() {
    let saved = SAVED_STDERR_FD.swap(-1, Ordering::AcqRel);
    if saved < 0 {
        return;
    }
    let _ = io::stderr().flush();
    unsafe {
        libc::dup2(saved, libc::STDERR_FILENO);
        libc::close(saved);
    }
}

#[cfg(windows)]
static SAVED_STDERR_HANDLE: std::sync::OnceLock<std::sync::Mutex<Option<(usize, std::fs::File)>>> =
    std::sync::OnceLock::new();

#[cfg(windows)]
fn silence_stderr() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, SetStdHandle};

    let lock = SAVED_STDERR_HANDLE.get_or_init(|| std::sync::Mutex::new(None));
    let Ok(mut guard) = lock.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    let Ok(nul) = std::fs::OpenOptions::new().write(true).open("NUL") else {
        return;
    };
    let orig = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if orig.is_null() {
        return;
    }
    let _ = io::stderr().flush();
    if unsafe { SetStdHandle(STD_ERROR_HANDLE, nul.as_raw_handle()) } != 0 {
        *guard = Some((orig as usize, nul));
    }
}

#[cfg(windows)]
fn restore_stderr() {
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};

    let Some(lock) = SAVED_STDERR_HANDLE.get() else {
        return;
    };
    let Ok(mut guard) = lock.lock() else {
        return;
    };
    if let Some((orig, _nul)) = guard.take() {
        let _ = io::stderr().flush();
        unsafe {
            SetStdHandle(STD_ERROR_HANDLE, orig as *mut std::ffi::c_void);
        }
    }
}

#[cfg(all(not(unix), not(windows)))]
fn silence_stderr() {}

#[cfg(all(not(unix), not(windows)))]
fn restore_stderr() {}

fn parse_command(raw: &str) -> (String, Vec<String>) {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, q @ ('"' | '\'')) => quote = Some(q),
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    parts.push(std::mem::take(&mut cur));
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    if parts.is_empty() {
        return ("agy".into(), vec!["acp".into()]);
    }
    let program = parts.remove(0);
    #[cfg(windows)]
    let program = if program.eq_ignore_ascii_case("agy") {
        "agy.exe".into()
    } else {
        program
    };
    (program, parts)
}

fn extract_app_data_dir_arg(args: &[String]) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--app-data-dir" || arg == "--app_data_dir" {
            return iter.next().cloned();
        }
        if let Some(val) = arg
            .strip_prefix("--app-data-dir=")
            .or_else(|| arg.strip_prefix("--app_data_dir="))
        {
            return Some(val.to_string());
        }
    }
    None
}
