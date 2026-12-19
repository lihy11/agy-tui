//! 流光状态行、Toast 反馈、后台/子代理活跃标记、「回到底部」按钮与迷你滚动条渲染模块。

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::background::BackgroundTask;
use crate::linebreak;
use crate::theme;

use super::{HoverTarget, ViewState, activity};

fn format_toast_line(msg: &str, is_err: bool, max_w: u16) -> Line<'static> {
    let prefix = if is_err { "✕ " } else { "✓ " };
    let style = if is_err { theme::error() } else { theme::good() };
    let text = format!("{prefix}{msg}");
    Line::styled(linebreak::clip(&text, max_w), style)
}

fn build_bottom_button_span(hovered: bool, include_key: bool) -> (String, Style) {
    let transparent = theme::palette().surface == Color::Reset;
    let label = if transparent {
        if include_key {
            "[ ↓ 回到底部 (End) ]".to_string()
        } else {
            "[ ↓ 回到底部 ]".to_string()
        }
    } else if include_key {
        " ↓ 回到底部 (End) ".to_string()
    } else {
        " ↓ 回到底部 ".to_string()
    };
    let style = if hovered {
        theme::picked_bar()
    } else if transparent {
        theme::accent_bold().add_modifier(Modifier::UNDERLINED)
    } else {
        theme::accent_bold().bg(theme::palette().surface)
    };
    (label, style)
}

/// 判断当前会话是否处于“模型已输出完毕或刚注册定时器，正在等待定时器触发”的状态。
///
/// 触发条件：
/// 1. `view.background_tasks` 中存在运行中的定时器任务（`is_timer == true`）；
/// 2. 当前时间线末尾不是未闭合的思考块，也不是其他进行中的非定时前台工具；
/// 3. 若末尾是正文输出，则需已收到本步 `usage_update` 或流式静默超过 1 秒（避免打字中途提前切态）。
pub(super) fn active_waiting_timer<'a>(view: &'a ViewState<'_>) -> Option<&'a BackgroundTask> {
    let timer = view.background_tasks.iter().find(|t| t.is_timer)?;
    match view.transcript.entries.last() {
        Some(last) => match &last.kind {
            crate::transcript::EntryKind::Thought { elapsed: None, .. } => None,
            crate::transcript::EntryKind::Tool { status, name, .. }
                if !matches!(
                    status.trim().to_ascii_lowercase().as_str(),
                    "completed" | "failed" | "error" | "cancelled" | "canceled" | "done" | "succeeded"
                ) =>
            {
                crate::background::is_schedule_tool_name(name).then_some(timer)
            }
            crate::transcript::EntryKind::Assistant { done_line: None }
                if !last.text.trim().is_empty() =>
            {
                let silent = view
                    .transcript
                    .last_stream_at
                    .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(1));
                (view.transcript.step_usage_received || silent).then_some(timer)
            }
            _ => Some(timer),
        },
        None => Some(timer),
    }
}

/// 绘制输入框上方的单行实时状态条（连接态、生成流光、定时器倒计时、Toast 反馈、后台/子代理状态与「回到底部」按钮）。
///
/// 参数:
/// - `frame`: 当前渲染帧
/// - `area`: 状态行矩形区域
/// - `view`: 视图只读状态快照
/// - `scrolled_up`: 当前是否已向上滚动脱离底部跟随
///
/// 返回:
/// - 「回到底部」按钮的点击热区（未展示时为默认空 `Rect`）
pub(super) fn draw_pulse_line(
    frame: &mut Frame,
    area: Rect,
    view: &ViewState<'_>,
    scrolled_up: bool,
) -> Rect {
    if view.connecting {
        let anim_frame = activity::frame_at(view.started_at.elapsed());
        if let Some((msg, true)) = view.toast {
            let max_toast_w = (area.width / 2).max(12).min(area.width);
            let toast_line = format_toast_line(msg, true, max_toast_w).right_aligned();
            let rw = u16::try_from(toast_line.width()).unwrap_or(0).min(area.width);
            let left_w = area.width.saturating_sub(rw.saturating_add(1));
            if left_w > 0 {
                frame.render_widget(
                    Paragraph::new(activity::render_status_line_clipped(
                        "正在连接 ACP 服务…",
                        "",
                        anim_frame,
                        Some(left_w),
                    )),
                    Rect::new(area.x, area.y, left_w, 1),
                );
            }
            if rw > 0 {
                frame.render_widget(
                    Paragraph::new(toast_line),
                    Rect::new(area.right().saturating_sub(rw), area.y, rw, 1),
                );
            }
        } else {
            frame.render_widget(
                Paragraph::new(activity::render_status_line_clipped(
                    "正在连接 ACP 服务…",
                    "",
                    anim_frame,
                    Some(area.width),
                )),
                area,
            );
        }
        return Rect::default();
    }

    let active_agents = view
        .subagents
        .iter()
        .filter(|agent| {
            matches!(
                agent.phase,
                crate::subagent::Phase::Launching | crate::subagent::Phase::Running
            )
        })
        .count();

    if view.busy {
        let waiting_timer = active_waiting_timer(view);
        let is_zh = view.tool_labels == crate::ui::rows::ToolLabelStyle::Zh;
        let (label, detail) = if let Some(timer) = waiting_timer {
            let lbl = view
                .tool_labels
                .work_status_label(crate::ui::rows::tool_labels::WorkStatusKind::WaitingTimer);
            let mut det = timer.timer_timing_detail(is_zh);
            let other_bg = view.background_tasks.len().saturating_sub(1);
            if other_bg > 0 {
                det.push_str(&format!(
                    " · {} {other_bg}",
                    view.tool_labels.background_short_label()
                ));
            }
            if active_agents > 0 {
                det.push_str(&format!(" · {} {active_agents}", view.tool_labels.subagent_label()));
            }
            if let Some(prompt) = timer.timer_prompt_summary(28) {
                det.push_str(" · ");
                det.push_str(&prompt);
            }
            (lbl, det)
        } else {
            let mut det = view
                .transcript
                .turn_started
                .map(|s| activity::format_elapsed(s.elapsed()))
                .unwrap_or_default();
            if !view.background_tasks.is_empty() {
                if !det.is_empty() {
                    det.push_str(" · ");
                }
                det.push_str(&format!(
                    "{} {}",
                    view.tool_labels.background_short_label(),
                    view.background_tasks.len()
                ));
            }
            if active_agents > 0 {
                if !det.is_empty() {
                    det.push_str(" · ");
                }
                det.push_str(&format!("{} {active_agents}", view.tool_labels.subagent_label()));
            }
            let lbl = activity::infer_work_status_styled(view.transcript, view.tool_labels);
            (lbl, det)
        };
        let anim_frame = activity::frame_at(view.started_at.elapsed());

        let btn_hovered = matches!(view.hover, HoverTarget::BottomButton);
        let (right_line, right_w, btn_hit) = if scrolled_up {
            let (btn, btn_style) = build_bottom_button_span(btn_hovered, false);
            let btn_w = u16::try_from(btn.width()).unwrap_or(0).min(area.width);
            let hit = Rect::new(area.right().saturating_sub(btn_w), area.y, btn_w, 1);
            // 生成+上滚期间若触发 Toast，优先并排展示在按钮左侧避免反馈被吞
            if let Some((msg, is_err)) = view.toast {
                let prefix = if is_err { "✕ " } else { "✓ " };
                let style = if is_err { theme::error() } else { theme::good() };
                let budget = (area.width / 2).saturating_sub(btn_w + 3).max(8);
                let clipped = linebreak::clip(&format!("{prefix}{msg}"), budget);
                let rw = u16::try_from(clipped.width() + 3 + btn.width())
                    .unwrap_or(0)
                    .min(area.width);
                let line = Line::from(vec![
                    Span::styled(clipped, style),
                    Span::styled(" · ", theme::faint()),
                    Span::styled(btn, btn_style),
                ])
                .right_aligned();
                (line, rw, hit)
            } else {
                let esc = "Esc 中断 · ";
                let rw = u16::try_from(esc.width() + btn.width())
                    .unwrap_or(0)
                    .min(area.width);
                let line = Line::from(vec![
                    Span::styled(esc, theme::faint()),
                    Span::styled(btn, btn_style),
                ])
                .right_aligned();
                (line, rw, hit)
            }
        } else if let Some((msg, is_err)) = view.toast {
            let max_toast_w = (area.width / 2).max(12).min(area.width);
            let line = format_toast_line(msg, is_err, max_toast_w).right_aligned();
            let rw = u16::try_from(line.width()).unwrap_or(0).min(area.width);
            (line, rw, Rect::default())
        } else {
            let esc = "Esc 中断";
            let rw = u16::try_from(esc.width()).unwrap_or(0).min(area.width);
            (Line::styled(esc, theme::faint()).right_aligned(), rw, Rect::default())
        };

        let left_w = area.width.saturating_sub(right_w.saturating_add(1));
        if left_w > 0 {
            let status_line =
                activity::render_status_line_clipped(label, &detail, anim_frame, Some(left_w));
            frame.render_widget(
                Paragraph::new(status_line),
                Rect::new(area.x, area.y, left_w, 1),
            );
        }
        if right_w > 0 {
            frame.render_widget(
                Paragraph::new(right_line),
                Rect::new(area.right().saturating_sub(right_w), area.y, right_w, 1),
            );
        }
        return btn_hit;
    }

    let mut btn_hit = Rect::default();
    let mut right_reserved = 0u16;
    if scrolled_up {
        let (label, style) = build_bottom_button_span(
            matches!(view.hover, HoverTarget::BottomButton),
            area.width >= 44,
        );
        let btn_w = u16::try_from(label.width()).unwrap_or(0).min(area.width);
        let hint = Line::styled(label, style).right_aligned();
        frame.render_widget(Paragraph::new(hint), area);
        btn_hit = Rect::new(area.right().saturating_sub(btn_w), area.y, btn_w, 1);
        right_reserved = btn_w.saturating_add(1);
    }

    let left_w = area.width.saturating_sub(right_reserved);
    if left_w > 0 {
        let left_area = Rect::new(area.x, area.y, left_w, 1);
        if let Some((msg, is_err)) = view.toast {
            frame.render_widget(
                Paragraph::new(format_toast_line(msg, is_err, left_w)),
                left_area,
            );
        } else if !view.background_tasks.is_empty() {
            let line = render_background_badge_line(
                view.background_tasks,
                view.started_at.elapsed(),
                view.tool_labels,
                left_w,
            );
            frame.render_widget(Paragraph::new(line), left_area);
        } else if active_agents > 0 {
            const RING: [&str; 4] = ["◐", "◓", "◑", "◒"];
            let spin = RING[((view.started_at.elapsed().as_millis() / 250) as usize) % RING.len()];
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!("{spin} "), theme::accent()),
                    Span::styled(
                        format!("{} {active_agents}", view.tool_labels.subagent_label()),
                        theme::accent(),
                    ),
                ])),
                left_area,
            );
        }
    }
    btn_hit
}

/// 构造空闲态状态行左侧的紧凑后台任务/定时器运行标记（如 `◐ 等待定时触发 · 剩余 48s / 1m 00s · ping` 或 `◐ 后台任务 1 · sleep 6 · 12s`）。
fn render_background_badge_line(
    tasks: &[BackgroundTask],
    app_elapsed: std::time::Duration,
    tool_labels: crate::ui::rows::ToolLabelStyle,
    max_w: u16,
) -> Line<'static> {
    const SPINNER: [&str; 4] = ["◐", "◓", "◑", "◒"];
    let spin = SPINNER[((app_elapsed.as_millis() / 250) as usize) % SPINNER.len()];
    let count = tasks.len();
    let is_zh = tool_labels == crate::ui::rows::ToolLabelStyle::Zh;
    if let Some(timer) = tasks.iter().find(|t| t.is_timer) {
        let timer_title = tool_labels
            .work_status_label(crate::ui::rows::tool_labels::WorkStatusKind::WaitingTimer);
        let head_badge = if count > 1 {
            format!("{spin} {timer_title} (+{})", count - 1)
        } else {
            format!("{spin} {timer_title}")
        };
        let detail = timer.timer_live_detail(is_zh);
        let head_w = head_badge.width();
        let room = usize::from(max_w);
        if room > head_w + 6 {
            let det_room = (room - head_w - 3) as u16;
            let clipped = linebreak::clip(&detail, det_room);
            return Line::from(vec![
                Span::styled(head_badge, theme::accent()),
                Span::styled(" · ", theme::faint()),
                Span::styled(clipped, theme::dim()),
            ]);
        }
        return Line::styled(linebreak::clip(&head_badge, max_w), theme::accent());
    }
    let head_badge = format!("{spin} {} {count}", tool_labels.background_tasks_label());
    let Some(first) = tasks.first() else {
        return Line::styled(linebreak::clip(&head_badge, max_w), theme::accent());
    };
    let elapsed = activity::format_elapsed(first.elapsed());
    let suffix = if count > 1 {
        format!(" 等 · {elapsed}")
    } else {
        format!(" · {elapsed}")
    };
    let head_w = head_badge.width();
    let suffix_w = suffix.width();
    let room = usize::from(max_w);

    if room > head_w + suffix_w + 6 {
        let summary_room = (room - head_w - suffix_w - 3) as u16;
        let summary = linebreak::clip(&first.label, summary_room);
        return Line::from(vec![
            Span::styled(head_badge, theme::accent()),
            Span::styled(" · ", theme::faint()),
            Span::styled(summary, theme::dim()),
            Span::styled(suffix, theme::faint()),
        ]);
    }
    let compact = format!("{head_badge} · {elapsed}");
    Line::styled(linebreak::clip(&compact, max_w), theme::accent())
}

/// 绘制单列极简竖向滚动条（`┃` 滑块 + `│` 轨道）。
pub(super) fn draw_scrollbar(
    frame: &mut Frame,
    area: Rect,
    total: usize,
    visible: usize,
    scroll: usize,
) {
    let h = usize::from(area.height);
    if h == 0 || total <= visible {
        return;
    }
    let thumb_h = ((visible * h) / total).clamp(1, h);
    let max_scroll = total - visible;
    let thumb_top = (scroll * (h - thumb_h))
        .checked_div(max_scroll)
        .unwrap_or(0);
    let lines: Vec<Line<'static>> = (0..h)
        .map(|row| {
            if row >= thumb_top && row < thumb_top + thumb_h {
                Line::styled("┃", theme::dim())
            } else {
                Line::styled("│", theme::faint())
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;
    use unicode_width::UnicodeWidthStr;

    use crate::acp::{AcpEvent, SessionUpdate};
    use crate::app::App;

    fn render_screen(app: &mut App, w: u16, h: u16) -> String {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal.draw(|f| app.render(f)).expect("draw frame");
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..h {
            let mut x = 0;
            while x < w {
                let sym = buf[(x, y)].symbol();
                out.push_str(sym);
                let step = u16::try_from(sym.width()).unwrap_or(1).max(1);
                x = x.saturating_add(step);
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn pulse_line_displays_waiting_timer_instead_of_generating_after_schedule_reply() {
        let mut app = App::new(None, "/tmp".into(), None, false, false);
        app.connecting = false;
        app.busy = true;
        app.transcript.session_id = Some("s-timer".into());
        app.transcript.push_user("60 秒后提醒我".into(), Vec::new());
        app.transcript.begin_turn();

        app.handle_acp_event(AcpEvent::Update {
            session_id: "s-timer".into(),
            update: SessionUpdate::ToolCall {
                call_id: "call_sched".into(),
                name: "schedule".into(),
                title: "Run schedule".into(),
                kind: "other".into(),
                status: "in_progress".into(),
                raw_input: Some(json!({ "DurationSeconds": 60, "Prompt": "ping" })),
                output: None,
                diffs: Vec::new(),
                images: Vec::new(),
            },
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "s-timer".into(),
            update: SessionUpdate::AgentMessageChunk("定时器已设置".into()),
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "s-timer".into(),
            update: SessionUpdate::Usage {
                used: 1200,
                size: 1048576,
            },
        });

        let screen = render_screen(&mut app, 110, 24);
        assert!(
            screen.contains("等待定时触发"),
            "pulse line should show timer waiting status, got:\n{screen}"
        );
        assert!(
            screen.contains("1m 00s") && screen.contains("ping"),
            "pulse line should include timer duration and prompt, got:\n{screen}"
        );
        assert!(
            !screen.contains("正在生成"),
            "pulse line must not mask timer status as 正在生成:\n{screen}"
        );

        // 定时器触发完结并收到新回复后，状态行应立即切回“正在生成”
        app.handle_acp_event(AcpEvent::Update {
            session_id: "s-timer".into(),
            update: SessionUpdate::ToolCallUpdate {
                call_id: "call_sched".into(),
                name: Some("schedule".into()),
                title: Some("Run schedule".into()),
                kind: Some("other".into()),
                status: Some("completed".into()),
                raw_input: None,
                output: None,
                diffs: Vec::new(),
                images: Vec::new(),
            },
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "s-timer".into(),
            update: SessionUpdate::AgentMessageChunk("\npong".into()),
        });

        let screen_after = render_screen(&mut app, 110, 24);
        assert!(
            screen_after.contains("正在生成"),
            "pulse line should switch back to 正在生成 once timer fires:\n{screen_after}"
        );
        assert!(
            !screen_after.contains("等待定时触发"),
            "completed timer should no longer show 等待定时触发:\n{screen_after}"
        );
    }
}
