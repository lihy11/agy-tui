//! 轮次级执行过程折叠模块（方案 B：整轮合并单条折叠）：
//! 当一个对话轮次完成（出现带 `done_line` 的收尾 `Assistant` 条目）且包含工具调用或多步思考/中间过渡说明时，
//! 将该轮次内的所有用户提问与中途插话（Steer）固定在轮次顶部展示，
//! 并将整轮中间产生的所有思考、工具调用、待办与过渡说明汇总为最终回答正上方的单行
//! `✓ 过程 · 思考 N 次 · 读取 M · 编辑 K (+A -R) · 执行 J ▸`；点击后按真实时间顺序原地展开。

use std::time::Duration;

use ratatui::style::Style;
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

use crate::linebreak;
use crate::theme;
use crate::transcript::{Entry, EntryKind, format_duration};

use super::read_preview::is_read_tool_call;
use super::{MdCache, RenderRow, RowAction, RowCopyMeta, SPINNER, ToolLabelStyle};

/// 判断已完成轮次中先于最终回复的条目是否属于应常驻可见的「对话/通知层」条目
/// （用户提问、中途插话、模型的所有正文回复、系统通知、向用户发起的交互式提问卡片）。
pub(super) fn is_turn_dialogue_entry(entry: &Entry) -> bool {
    match &entry.kind {
        EntryKind::User { .. } | EntryKind::Assistant { .. } | EntryKind::Notice { .. } => true,
        EntryKind::Tool { name, kind, .. } => crate::transcript::is_question_tool(name, kind),
        _ => false,
    }
}

/// 判断已完成轮次中先于最终回复的条目是否属于可收起进 `✓ 过程` 的中间执行过程条目（仅限思考、工具与待办）。
pub(super) fn is_turn_process_entry(entry: &Entry) -> bool {
    !is_turn_dialogue_entry(entry)
}

/// 判断一个已完成轮次（`pre_done = &entries[turn_start .. done_idx]`）是否应启用整轮过程折叠。
///
/// 规则：
/// - 只要包含至少 1 次普通工具调用、或至少 2 段思考（例如中途插话或异步唤醒触发多段思考），即折叠为单行 `✓ 过程 · ... ▸`；
/// - 若整轮仅有 1 段纯思考且无任何工具调用（已自动收起为带速览的 `◇ 思考 · ... ▸` 单行），则无需再套一层过程外壳。
pub(super) fn should_fold_completed_turn(pre_done: &[Entry]) -> bool {
    let mut thought_count = 0usize;
    let mut tool_count = 0usize;

    for entry in pre_done {
        if is_turn_dialogue_entry(entry) {
            continue;
        }
        match &entry.kind {
            EntryKind::Thought { .. } => thought_count += 1,
            EntryKind::Tool { name, status, .. } => {
                // 若存在仍在倒计时/运行的定时器工具，保留展开展示以便实时观察，不折叠吞掉
                if crate::background::is_schedule_tool_name(name)
                    && !matches!(
                        status.trim().to_ascii_lowercase().as_str(),
                        "completed" | "failed" | "error" | "cancelled" | "canceled" | "done" | "succeeded"
                    )
                {
                    return false;
                }
                tool_count += 1;
            }
            _ => {}
        }
    }

    tool_count >= 1 || thought_count >= 2
}

/// 单个已完成轮次内的执行过程汇总统计。
struct TurnProcessStats {
    icon: &'static str,
    icon_style: Style,
    all_failed: bool,
    failed_count: usize,
    thought_count: usize,
    thought_dur: Duration,
    read_count: usize,
    search_count: usize,
    edit_count: usize,
    added_lines: usize,
    removed_lines: usize,
    exec_count: usize,
    subagent_count: usize,
    other_tool_count: usize,
    plan_counts: Option<(usize, usize)>,
}

impl TurnProcessStats {
    fn collect(process_entries: &[&Entry], tick: usize, cache: &mut MdCache) -> Self {
        let mut any_running = false;
        let mut any_pending = false;
        let mut failed_count = 0usize;
        let mut total_tools = 0usize;

        let mut thought_count = 0usize;
        let mut thought_dur = Duration::ZERO;
        let mut read_count = 0usize;
        let mut search_count = 0usize;
        let mut edit_count = 0usize;
        let mut added_lines = 0usize;
        let mut removed_lines = 0usize;
        let mut exec_count = 0usize;
        let mut subagent_count = 0usize;
        let mut other_tool_count = 0usize;
        let mut plan_counts = None;

        for entry in process_entries {
            match &entry.kind {
                EntryKind::Thought {
                    started, elapsed, ..
                } => {
                    thought_count += 1;
                    thought_dur =
                        thought_dur.saturating_add(elapsed.unwrap_or_else(|| started.elapsed()));
                    if elapsed.is_none() {
                        any_running = true;
                    }
                }
                EntryKind::Plan { items, .. } => {
                    if !items.is_empty() {
                        let counts = crate::todo::count_items(items);
                        plan_counts = Some((counts.completed, counts.total));
                    }
                }
                EntryKind::Tool {
                    name,
                    kind,
                    status,
                    diffs,
                    ..
                } => {
                    total_tools += 1;
                    match status.as_str() {
                        "completed" => {}
                        "failed" | "error" | "cancelled" => failed_count += 1,
                        "pending" => any_pending = true,
                        _ => any_running = true,
                    }

                    if crate::subagent::is_subagent_family_tool(name) || kind == "subagent" {
                        subagent_count += 1;
                    } else if is_read_tool_call(name, kind) || kind == "read" {
                        read_count += 1;
                    } else if matches!(kind.as_str(), "search" | "fetch") {
                        search_count += 1;
                    } else if matches!(kind.as_str(), "edit" | "delete" | "move")
                        || !diffs.is_empty()
                    {
                        edit_count += 1;
                        for (idx, d) in diffs.iter().enumerate() {
                            let comp = cache.compute_diff(entry.id, idx, d);
                            added_lines = added_lines.saturating_add(comp.added);
                            removed_lines = removed_lines.saturating_add(comp.removed);
                        }
                    } else if kind == "execute" {
                        exec_count += 1;
                    } else {
                        other_tool_count += 1;
                    }
                }
                _ => {}
            }
        }

        let all_failed = total_tools > 0 && failed_count == total_tools;
        let (icon, icon_style) = if any_running {
            (SPINNER[tick % SPINNER.len()], theme::accent())
        } else if all_failed {
            ("✕", theme::error())
        } else if failed_count > 0 {
            ("△", theme::warn())
        } else if any_pending {
            ("◌", theme::warn())
        } else {
            ("✓", theme::good())
        };

        Self {
            icon,
            icon_style,
            all_failed,
            failed_count,
            thought_count,
            thought_dur,
            read_count,
            search_count,
            edit_count,
            added_lines,
            removed_lines,
            exec_count,
            subagent_count,
            other_tool_count,
            plan_counts,
        }
    }
}

/// 构造轮次过程折叠行（`expanded == false` 时尾部为 `▸`，`expanded == true` 时作为顶部控制行尾部为 `▾`）。
pub(super) fn build_turn_group_row(
    group_id: u64,
    process_entries: &[&Entry],
    expanded: bool,
    width: u16,
    tick: usize,
    tool_labels: ToolLabelStyle,
    cache: &mut MdCache,
    out: &mut Vec<RenderRow>,
) {
    let stats = TurnProcessStats::collect(process_entries, tick, cache);
    let prefix = match tool_labels {
        ToolLabelStyle::Zh => "过程",
        ToolLabelStyle::Semantic => "Process",
    };
    let failed_suffix = if stats.failed_count > 0 {
        tool_labels.read_group_failed_suffix(stats.failed_count)
    } else {
        String::new()
    };
    let fold_mark = if expanded { " ▾" } else { " ▸" };

    // 1. 生成各分类统计片段（每个片段是一组 Span，编辑片段自带红绿增删行数着色）
    let mut segments: Vec<Vec<Span<'static>>> = Vec::new();

    if stats.thought_count > 0 {
        let text = match tool_labels {
            ToolLabelStyle::Zh => {
                if stats.thought_dur >= Duration::from_secs(1) {
                    format!(
                        "思考 {} 次 ({})",
                        stats.thought_count,
                        format_duration(stats.thought_dur)
                    )
                } else {
                    format!("思考 {} 次", stats.thought_count)
                }
            }
            ToolLabelStyle::Semantic => {
                if stats.thought_dur >= Duration::from_secs(1) {
                    format!(
                        "Thought {} ({})",
                        stats.thought_count,
                        format_duration(stats.thought_dur)
                    )
                } else {
                    format!("Thought {}", stats.thought_count)
                }
            }
        };
        segments.push(vec![Span::styled(text, theme::dim())]);
    }

    if stats.read_count > 0 {
        let text = match tool_labels {
            ToolLabelStyle::Zh => format!("读取 {}", stats.read_count),
            ToolLabelStyle::Semantic => format!("Read {}", stats.read_count),
        };
        segments.push(vec![Span::styled(text, theme::dim())]);
    }

    if stats.search_count > 0 {
        let text = match tool_labels {
            ToolLabelStyle::Zh => format!("搜索 {}", stats.search_count),
            ToolLabelStyle::Semantic => format!("Searched {}", stats.search_count),
        };
        segments.push(vec![Span::styled(text, theme::dim())]);
    }

    if stats.edit_count > 0 {
        let base = match tool_labels {
            ToolLabelStyle::Zh => format!("编辑 {}", stats.edit_count),
            ToolLabelStyle::Semantic => format!("Edited {}", stats.edit_count),
        };
        let mut seg = vec![Span::styled(base, theme::dim())];
        if stats.added_lines > 0 || stats.removed_lines > 0 {
            seg.push(Span::styled(" (", theme::faint()));
            seg.push(Span::styled(format!("+{}", stats.added_lines), theme::good()));
            seg.push(Span::styled(" ", theme::faint()));
            seg.push(Span::styled(
                format!("-{}", stats.removed_lines),
                theme::error(),
            ));
            seg.push(Span::styled(")", theme::faint()));
        }
        segments.push(seg);
    }

    if stats.exec_count > 0 {
        let text = match tool_labels {
            ToolLabelStyle::Zh => format!("执行 {}", stats.exec_count),
            ToolLabelStyle::Semantic => format!("Ran {}", stats.exec_count),
        };
        segments.push(vec![Span::styled(text, theme::dim())]);
    }

    if stats.subagent_count > 0 {
        let text = match tool_labels {
            ToolLabelStyle::Zh => format!("子代理 {}", stats.subagent_count),
            ToolLabelStyle::Semantic => format!("Subagent {}", stats.subagent_count),
        };
        segments.push(vec![Span::styled(text, theme::dim())]);
    }

    if stats.other_tool_count > 0 {
        let text = match tool_labels {
            ToolLabelStyle::Zh => format!("工具 {}", stats.other_tool_count),
            ToolLabelStyle::Semantic => format!("Tools {}", stats.other_tool_count),
        };
        segments.push(vec![Span::styled(text, theme::dim())]);
    }

    if let Some((done, total)) = stats.plan_counts {
        let text = match tool_labels {
            ToolLabelStyle::Zh => format!("待办 {done}/{total}"),
            ToolLabelStyle::Semantic => format!("Todos {done}/{total}"),
        };
        segments.push(vec![Span::styled(text, theme::dim())]);
    }

    // 2. 按可用列宽拼装 Span，保证右侧失败计数与折叠箭头永不溢出
    let fixed_w = 2 + prefix.width() + failed_suffix.width() + fold_mark.width();
    let budget = usize::from(width).saturating_sub(fixed_w);

    let mut spans = vec![
        Span::styled(format!("{} ", stats.icon), stats.icon_style),
        Span::styled(prefix, theme::dim()),
    ];
    let mut used = 0usize;
    for seg in segments {
        let seg_w: usize = seg.iter().map(|s| s.content.width()).sum();
        let sep_w = 3; // " · "
        if used + sep_w + seg_w <= budget {
            spans.push(Span::styled(" · ", theme::faint()));
            spans.extend(seg);
            used += sep_w + seg_w;
        } else if used == 0 && budget > sep_w + 4 {
            let plain: String = seg.iter().map(|s| s.content.as_ref()).collect();
            let clipped = linebreak::clip(&plain, (budget - sep_w) as u16);
            spans.push(Span::styled(" · ", theme::faint()));
            spans.push(Span::styled(clipped, theme::dim()));
            break;
        } else {
            break;
        }
    }

    if !failed_suffix.is_empty() {
        spans.push(Span::styled(
            failed_suffix,
            if stats.all_failed {
                theme::error()
            } else {
                theme::warn()
            },
        ));
    }
    spans.push(Span::styled(fold_mark, theme::faint()));

    out.push(RenderRow {
        entry_id: group_id,
        spans,
        links: Vec::new(),
        buttons: Vec::new(),
        action: RowAction::ToggleTurnProcess,
        copy_meta: RowCopyMeta {
            content_left: 0,
            decorative: expanded,
            join_previous: false,
        },
    });
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use unicode_width::UnicodeWidthStr;

    use crate::acp::ToolDiff;
    use crate::app::App;
    use crate::theme::{self, ThemePreset};

    fn read_screen(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let mut s = String::new();
        for y in 0..buf.area.height {
            let mut x = 0u16;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                s.push_str(sym);
                x += u16::try_from(sym.width()).unwrap_or(1).max(1);
            }
            s.push('\n');
        }
        s
    }

    #[test]
    fn scheme_b_merges_multi_steer_turn_into_single_process_row_and_expands_chronologically() {
        theme::init(ThemePreset::CatppuccinMocha, true);
        let mut app = App::new(None, "/tmp/agy-tui".into(), None, false, false);
        app.connecting = false;
        app.busy = true;

        // 1. 初始提问 + 第一波思考与读取/执行
        app.transcript
            .push_user("请帮我补齐 12 道测试并输出合并后的五维评测报告".into(), Vec::new());
        app.transcript.append_thought("先读取现有测试文件并运行基准");
        app.transcript.finish_open_thoughts();
        app.transcript.upsert_tool(
            "t_read_1".into(),
            Some("read_file".into()),
            Some("src/eval.rs".into()),
            Some("read".into()),
            Some("completed".into()),
            Some(serde_json::json!({ "Path": "src/eval.rs" })),
            Some("1: fn eval() {}".into()),
            Vec::new(),
        );
        app.transcript.upsert_tool(
            "t_cmd_1".into(),
            Some("run_command".into()),
            Some("cargo test".into()),
            Some("execute".into()),
            Some("completed".into()),
            Some(serde_json::json!({ "CommandLine": "cargo test" })),
            Some("ok".into()),
            Vec::new(),
        );

        // 2. 用户连续插话 2 次（Steer）+ 第二波思考与编辑/执行
        app.transcript
            .push_user("顺便把超时改成 60s".into(), Vec::new());
        app.transcript
            .push_user("再加一下异常重试日志".into(), Vec::new());
        app.transcript
            .append_thought("收到用户两次插话，补充 60s 超时与异常重试日志");
        app.transcript.finish_open_thoughts();
        app.transcript.upsert_tool(
            "t_edit_1".into(),
            Some("edit_file".into()),
            Some("src/config.rs".into()),
            Some("edit".into()),
            Some("completed".into()),
            Some(serde_json::json!({ "Path": "src/config.rs" })),
            None,
            vec![ToolDiff {
                path: "src/config.rs".into(),
                old_text: "const TIMEOUT: u64 = 30;\n".into(),
                new_text: "const TIMEOUT: u64 = 60;\nconst RETRY_LOG: bool = true;\n".into(),
            }],
        );
        app.transcript.upsert_tool(
            "t_cmd_2".into(),
            Some("run_command".into()),
            Some("cargo test --all".into()),
            Some("execute".into()),
            Some("completed".into()),
            Some(serde_json::json!({ "CommandLine": "cargo test --all" })),
            Some("ok".into()),
            Vec::new(),
        );

        // 3. 轮次进行中（未调用 finish_turn）：各工具行仍实时可见，尚未归并为「✓ 过程」
        let mut term = Terminal::new(TestBackend::new(96, 32)).unwrap();
        term.draw(|f| app.render(f)).unwrap();
        let active_screen = read_screen(&term);
        assert!(
            !active_screen.contains("✓ 过程 · "),
            "in-progress turn must not fold before finish_turn:\n{active_screen}"
        );
        assert!(
            active_screen.contains("读取 · eval.rs") && active_screen.contains("编辑 · src/config.rs"),
            "in-progress turn should show individual tool rows:\n{active_screen}"
        );

        // 4. 轮次结束（产出最终结论并调用 finish_turn）：
        //    按方案 B，主提问与 2 条插话全部保留在上方，整轮所有思考与工具合并为唯一一条「✓ 过程 · ... ▸」
        app.transcript
            .append_assistant("已完成 60s 超时与重试日志修改，90 题合并评测报告如下：准确率 96.7%。");
        app.transcript
            .finish_turn("Gemini 4 Argon (High)", "end_turn", None);
        app.busy = false;

        term.draw(|f| app.render(f)).unwrap();
        let folded_screen = read_screen(&term);
        assert!(
            folded_screen.contains("请帮我补齐 12 道测试")
                && folded_screen.contains("顺便把超时改成 60s")
                && folded_screen.contains("再加一下异常重试日志"),
            "all user prompts and mid-turn steers must remain visible when folded:\n{folded_screen}"
        );
        let process_line_count = folded_screen
            .lines()
            .filter(|l| l.contains("✓ 过程 · "))
            .count();
        assert_eq!(
            process_line_count, 1,
            "Scheme B must emit exactly 1 folded process row for the whole turn:\n{folded_screen}"
        );
        assert!(
            folded_screen.contains("✓ 过程 · 思考 2 次")
                && folded_screen.contains("读取 1")
                && folded_screen.contains("编辑 1 (+2 -1)")
                && folded_screen.contains("执行 2 ▸"),
            "folded process row should aggregate all thoughts and tools across steers:\n{folded_screen}"
        );
        assert!(
            !folded_screen.contains("读取 · eval.rs")
                && !folded_screen.contains("编辑 · src/config.rs"),
            "individual tool rows must be hidden while turn is folded:\n{folded_screen}"
        );
        assert!(
            folded_screen.contains("已完成 60s 超时与重试日志修改") && folded_screen.contains("▣"),
            "final assistant answer and done line must stay visible below process bar:\n{folded_screen}"
        );

        // 校验顺序：主提问 -> 插话 1 -> 插话 2 -> ✓ 过程 -> 最终结论
        let pos_q0 = folded_screen.find("请帮我补齐 12 道测试").unwrap();
        let pos_s1 = folded_screen.find("顺便把超时改成 60s").unwrap();
        let pos_s2 = folded_screen.find("再加一下异常重试日志").unwrap();
        let pos_proc = folded_screen.find("✓ 过程 · ").unwrap();
        let pos_ans = folded_screen.find("已完成 60s 超时与重试日志修改").unwrap();
        assert!(pos_q0 < pos_s1 && pos_s1 < pos_s2 && pos_s2 < pos_proc && pos_proc < pos_ans);

        // 5. 点击「✓ 过程 · ... ▸」：原地按真实时间顺序展开（第一波工具 -> 插话 1/2 -> 第二波工具 -> 最终结论）
        let (&proc_row, _) = app
            .last_hits
            .turn_group_rows
            .iter()
            .next()
            .expect("folded turn process row should register hitbox");
        let click_col = app.last_hits.body.x + 3;
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: click_col,
            row: proc_row,
            modifiers: KeyModifiers::NONE,
        });
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: click_col,
            row: proc_row,
            modifiers: KeyModifiers::NONE,
        });

        term.draw(|f| app.render(f)).unwrap();
        let expanded_screen = read_screen(&term);
        assert!(
            expanded_screen.contains("✓ 过程 · 思考 2 次") && expanded_screen.contains("执行 2 ▾"),
            "expanded process header should end with ▾:\n{expanded_screen}"
        );
        assert!(
            expanded_screen.contains("│ ✓ 读取 · eval.rs")
                && expanded_screen.contains("│ ✓ 编辑 · src/config.rs"),
            "expanded process items should render with left rail │ :\n{expanded_screen}"
        );
        // 展开态下，第一波读取应出现在插话「顺便把超时改成 60s」之前，第二波编辑出现在插话之后
        let exp_read = expanded_screen.find("读取 · eval.rs").unwrap();
        let exp_steer = expanded_screen.find("顺便把超时改成 60s").unwrap();
        let exp_edit = expanded_screen.find("编辑 · src/config.rs").unwrap();
        assert!(
            exp_read < exp_steer && exp_steer < exp_edit,
            "expanded view must restore true chronological order around steers:\n{expanded_screen}"
        );

        // 6. 再次点击「✓ 过程 · ... ▾」控制头：重新收起为单行
        let (&hdr_row, _) = app
            .last_hits
            .turn_group_rows
            .iter()
            .next()
            .expect("expanded turn process header should register hitbox");
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: click_col,
            row: hdr_row,
            modifiers: KeyModifiers::NONE,
        });
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: click_col,
            row: hdr_row,
            modifiers: KeyModifiers::NONE,
        });

        term.draw(|f| app.render(f)).unwrap();
        let recollapsed = read_screen(&term);
        assert!(recollapsed.contains("执行 2 ▸"));
        assert!(!recollapsed.contains("读取 · eval.rs"));
    }

    #[test]
    fn resumed_historical_session_folds_all_past_turns_without_prompt_finished() {
        use crate::acp::{AcpEvent, SessionUpdate};

        theme::init(ThemePreset::CatppuccinMocha, true);
        let mut app = App::new(None, "/tmp/agy-tui".into(), None, false, false);
        app.connecting = true;
        app.pending_resume = Some("hist-sess-1".into());

        // 模拟 session/load 历史回放（无 PromptFinished 事件，因此无 done_line）：
        // 第 1 轮：用户提问 -> 思考 -> 读取 + 执行 -> 助手结论
        app.handle_acp_event(AcpEvent::Update {
            session_id: "hist-sess-1".into(),
            update: SessionUpdate::UserMessageChunk {
                text: "第一轮历史提问".into(),
                images: Vec::new(),
            },
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "hist-sess-1".into(),
            update: SessionUpdate::AgentThoughtChunk("第一轮历史思考".into()),
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "hist-sess-1".into(),
            update: SessionUpdate::ToolCall {
                call_id: "h_r1".into(),
                name: "read_file".into(),
                title: "src/lib.rs".into(),
                kind: "read".into(),
                status: "completed".into(),
                raw_input: Some(serde_json::json!({ "Path": "src/lib.rs" })),
                output: Some("1: pub mod a;".into()),
                diffs: Vec::new(),
                images: Vec::new(),
            },
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "hist-sess-1".into(),
            update: SessionUpdate::AgentMessageChunk("第一轮历史回答完毕。".into()),
        });

        // 第 2 轮：用户提问 -> 思考 -> 编辑 -> 助手结论
        app.handle_acp_event(AcpEvent::Update {
            session_id: "hist-sess-1".into(),
            update: SessionUpdate::UserMessageChunk {
                text: "第二轮历史提问".into(),
                images: Vec::new(),
            },
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "hist-sess-1".into(),
            update: SessionUpdate::AgentThoughtChunk("第二轮历史思考".into()),
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "hist-sess-1".into(),
            update: SessionUpdate::ToolCall {
                call_id: "h_e1".into(),
                name: "edit_file".into(),
                title: "src/lib.rs".into(),
                kind: "edit".into(),
                status: "completed".into(),
                raw_input: Some(serde_json::json!({ "Path": "src/lib.rs" })),
                output: None,
                diffs: Vec::new(),
                images: Vec::new(),
            },
        });
        app.handle_acp_event(AcpEvent::Update {
            session_id: "hist-sess-1".into(),
            update: SessionUpdate::AgentMessageChunk("第二轮历史回答完毕。".into()),
        });

        // 触发 SessionReady { is_load: true } 收尾
        app.handle_acp_event(AcpEvent::SessionReady {
            session_id: "hist-sess-1".into(),
            config_options: Vec::new(),
            modes: Vec::new(),
            current_mode: None,
            current_model_name: None,
            tier: None,
            is_load: true,
        });

        let mut term = Terminal::new(TestBackend::new(96, 30)).unwrap();
        term.draw(|f| app.render(f)).unwrap();
        let screen = read_screen(&term);
        assert!(
            screen.contains("✓ 过程 · 思考 1 次 · 读取 1 ▸"),
            "first historical turn should fold into process bar:\n{screen}"
        );
        assert!(
            screen.contains("✓ 过程 · 思考 1 次 · 编辑 1 ▸"),
            "second historical turn should fold into process bar:\n{screen}"
        );
        assert!(
            !screen.contains("读取 · lib.rs") && !screen.contains("编辑 · src/lib.rs"),
            "historical tools must be folded by default on session load:\n{screen}"
        );
    }

    #[test]
    fn all_intermediate_assistant_messages_stay_visible_while_only_thoughts_and_tools_fold() {
        theme::init(ThemePreset::CatppuccinMocha, true);
        let mut app = App::new(None, "/tmp/agy-tui".into(), None, false, false);
        app.connecting = false;
        app.busy = true;

        // 1. 用户设置 30 秒定时器，模型调用 schedule 并给出简短回复
        app.transcript
            .push_user("设置一个 30 秒定时器，触发后提醒我喝水".into(), Vec::new());
        app.transcript.append_thought("先创建 30 秒定时器");
        app.transcript.finish_open_thoughts();
        app.transcript.upsert_tool(
            "t_sched_1".into(),
            Some("schedule".into()),
            Some("30s timer".into()),
            Some("execute".into()),
            Some("completed".into()),
            Some(serde_json::json!({
                "DurationSeconds": 30,
                "Prompt": "30秒到了，请提醒用户喝水"
            })),
            Some("scheduled".into()),
            Vec::new(),
        );
        app.transcript
            .append_assistant("已启动 30 秒定时器，倒计时结束后我会提醒你！");

        // 2. 定时器等待期间用户中途追问，模型进行回答（无论长短）并继续工具调用
        app.transcript
            .push_user("等待期间顺便给我讲讲 Rust 所有权的核心规则".into(), Vec::new());
        app.transcript.append_thought("用户中途追问 Rust 所有权规则，直接解答");
        app.transcript.finish_open_thoughts();
        app.transcript
            .append_assistant("Rust 中的每个值都有唯一的所有者，当所有者离开作用域时值会被自动释放。");
        app.transcript.upsert_tool(
            "t_read_note".into(),
            Some("read_file".into()),
            Some("src/lib.rs".into()),
            Some("read".into()),
            Some("completed".into()),
            Some(serde_json::json!({ "Path": "src/lib.rs" })),
            Some("1: pub fn ok() {}".into()),
            Vec::new(),
        );

        // 3. 随后 30 秒定时器触发，模型经过思考后给出最终提醒并结束整个任务
        app.transcript.append_thought("30 秒定时器已触发，向用户发送喝水提醒");
        app.transcript.finish_open_thoughts();
        app.transcript
            .append_assistant("⏰ 30 秒时间到啦，记得喝水！");
        app.transcript
            .finish_turn("Gemini 4 Argon (High)", "end_turn", None);
        app.busy = false;

        let mut term = Terminal::new(TestBackend::new(100, 36)).unwrap();
        term.draw(|f| app.render(f)).unwrap();
        let screen = read_screen(&term);

        // 4. 任务结束后，所有 Assistant 正文回答必须完整保留，只有思考与工具被折叠进「✓ 过程」
        assert!(
            screen.contains("已启动 30 秒定时器，倒计时结束后我会提醒你！"),
            "initial assistant reply must remain visible:\n{screen}"
        );
        assert!(
            screen.contains("等待期间顺便给我讲讲 Rust 所有权的核心规则"),
            "mid-turn user follow-up must remain visible:\n{screen}"
        );
        assert!(
            screen.contains("Rust 中的每个值都有唯一的所有者"),
            "mid-turn assistant answer must never be folded into process row:\n{screen}"
        );
        assert!(
            !screen.contains("读取 · lib.rs"),
            "tool calls must be folded into process row:\n{screen}"
        );
        assert!(
            screen.contains("✓ 过程 · 思考 2 次 · 读取 1 ▸"),
            "thoughts and tools must fold into process summary row:\n{screen}"
        );
        assert!(
            screen.contains("⏰ 30 秒时间到啦，记得喝水！"),
            "final timer completion answer must remain visible:\n{screen}"
        );
    }
}
