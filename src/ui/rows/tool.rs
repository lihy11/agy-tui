//! 工具调用卡片、Diff 展开与命令/读取工具详情行构建。

use ratatui::text::Span;
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::acp::{ToolDiff, ToolImage};
use crate::diff;
use crate::linebreak;
use crate::theme;
use crate::transcript::{FoldSection, Transcript};

use super::fold::{self, ActionBarOptions, InlineAction, InlineButton};
use super::read_preview::{
    build_read_preview, extract_read_path, file_basename, is_read_tool_call,
    push_read_preview_rows, read_header_range_badge,
};
use super::tool_image::{
    header_image_badge, push_tool_image_rows, resolve_tool_images, should_auto_preview_tool,
};
use super::tool_meta::{
    clip_highlighted_shell, extract_command_text, push_detail_lines,
    push_highlighted_command_lines,
};
use super::{BodyImageBlock, MdCache, RenderRow, RowAction, RowCopyMeta, SPINNER, ToolLabelStyle};

/// 读取工具首次点击展开时的默认预览视觉行数。
pub(super) const READ_PREVIEW_INITIAL_LINES: usize = 24;

/// 精简工具标题中的目标文件路径：剥离残留的 `File ` 前缀，并将 3 级及以上的长路径浓缩为 `…/父目录/文件名`。
fn compact_tool_target(kind: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("File ")
        .or_else(|| trimmed.strip_prefix("file "))
        .unwrap_or(trimmed)
        .trim();
    if stripped.is_empty() {
        return raw.to_string();
    }

    let (path_part, suffix) = match stripped.find(" (+") {
        Some(idx) => (&stripped[..idx], &stripped[idx..]),
        None => (stripped, ""),
    };
    let looks_like_path = matches!(kind, "edit" | "delete" | "move")
        || (!path_part.contains(' ') && (path_part.contains('/') || path_part.contains('\\')));
    if !looks_like_path {
        return stripped.to_string();
    }

    let segs: Vec<&str> = path_part
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segs.len() >= 3 {
        let parent = segs[segs.len() - 2];
        let file = segs[segs.len() - 1];
        if parent != ".." {
            return format!("…/{parent}/{file}{suffix}");
        }
    }
    stripped.to_string()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_tool(
    entry_id: u64,
    transcript: &Transcript,
    name: &str,
    title: &str,
    kind: &str,
    status: &str,
    raw_input: Option<&Value>,
    output: &str,
    diffs: &[ToolDiff],
    explicit_images: &[ToolImage],
    expanded: bool,
    image_collapsed: bool,
    width: u16,
    tick: usize,
    tool_labels: ToolLabelStyle,
    cache: &mut MdCache,
    out: &mut Vec<RenderRow>,
    inline_images: &mut Vec<BodyImageBlock>,
) {
    // 0. 向用户提问类工具（ask_question / elicitation）走专用完整问答细则卡片渲染，默认展开且不截断
    if crate::transcript::is_question_tool(name, kind) {
        super::question::build_question_tool(
            entry_id,
            transcript,
            name,
            title,
            kind,
            status,
            raw_input,
            output,
            expanded,
            width,
            tick,
            tool_labels,
            out,
        );
        return;
    }

    let (icon, icon_style) = match status {
        "completed" => ("✓", theme::good()),
        "failed" | "error" | "cancelled" => ("✕", theme::error()),
        "pending" => ("◌", theme::warn()),
        _ => (SPINNER[tick % SPINNER.len()], theme::accent()),
    };
    let kind_label = tool_labels.tool_verb(kind, name, status);
    let clean_title = crate::sanitize::sanitize_inline(title);
    let is_read_tool = is_read_tool_call(name, kind);
    let read_path = if is_read_tool {
        extract_read_path(&clean_title, raw_input)
    } else {
        None
    };
    let read_range_badge = if is_read_tool {
        read_header_range_badge(output, raw_input)
    } else {
        None
    };

    let summary = if is_read_tool {
        let display_name = read_path
            .as_deref()
            .map(file_basename)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if clean_title.eq_ignore_ascii_case(name) || clean_title.is_empty() {
                    name.to_string()
                } else {
                    clean_title.clone()
                }
            });
        format!("{kind_label} · {display_name}")
    } else if clean_title.is_empty()
        || clean_title.eq_ignore_ascii_case(kind_label)
        || (clean_title.eq_ignore_ascii_case(name)
            && (kind_label.eq_ignore_ascii_case(name)
                || crate::acp::tool_norm::is_placeholder_name(name)))
    {
        kind_label.to_string()
    } else if clean_title.eq_ignore_ascii_case(name) {
        format!("{kind_label} · {name}")
    } else {
        let target = compact_tool_target(kind, &clean_title);
        format!("{kind_label} · {target}")
    };

    // 预计算并缓存每个 diff 的统计，避免每帧对历史编辑记录重复执行 Myers Diff
    let computed_diffs: Vec<(&ToolDiff, std::sync::Arc<diff::ComputedDiff>)> = diffs
        .iter()
        .enumerate()
        .map(|(idx, d)| (d, cache.compute_diff(entry_id, idx, d)))
        .collect();
    let total_added: usize = computed_diffs.iter().map(|(_, c)| c.added).sum();
    let total_removed: usize = computed_diffs.iter().map(|(_, c)| c.removed).sum();

    let resolved_images = resolve_tool_images(explicit_images, read_path.as_deref(), output, raw_input);
    let image_badge = header_image_badge(&resolved_images, tool_labels);
    let native_graphics = crate::term_image::detect_protocol().uses_native_graphics();
    let can_auto_preview_images = should_auto_preview_tool(status, &resolved_images);
    // 仅在支持原生高清图形协议（Kitty / iTerm2 OSC 1337 / Sixel）的终端下默认展开工具内联小图；
    // 在仅支持 Halfblock 字符半块的终端下默认收起 16×8 马赛克块，改为在标题行提供「打开原图」一键弹窗预览。
    let auto_show_images = can_auto_preview_images && native_graphics && !image_collapsed;
    let show_header_expand_img =
        !expanded && can_auto_preview_images && native_graphics && image_collapsed;
    let show_header_open_img = !expanded && can_auto_preview_images && !native_graphics;

    let has_detail = !computed_diffs.is_empty()
        || !resolved_images.is_empty()
        || read_path.is_some()
        || raw_input.is_some()
        || !output.trim().is_empty();
    let fold_mark = if !has_detail {
        ""
    } else if expanded {
        " ▾"
    } else {
        " ▸"
    };
    let text_style = if status == "failed" || status == "error" {
        theme::error()
    } else {
        theme::dim()
    };

    let mut stat_spans = Vec::new();
    let mut stat_w = 0usize;
    if (total_added > 0 || total_removed > 0) && status != "failed" && status != "error" {
        let add_s = format!("+{total_added}");
        let rem_s = format!("-{total_removed}");
        stat_w = 3 + add_s.len() + 1 + rem_s.len();
        stat_spans.push(Span::styled(" · ", theme::faint()));
        stat_spans.push(Span::styled(add_s, theme::added()));
        stat_spans.push(Span::raw(" "));
        stat_spans.push(Span::styled(rem_s, theme::removed()));
    } else if let Some(badge) = &image_badge
        && status != "failed"
        && status != "error"
    {
        stat_w = 3 + badge.width();
        stat_spans.push(Span::styled(" · ", theme::faint()));
        stat_spans.push(Span::styled(badge.clone(), theme::md_image()));
    } else if let Some(range) = &read_range_badge
        && status != "failed" && status != "error" {
            stat_w = 3 + range.width();
            stat_spans.push(Span::styled(" · ", theme::faint()));
            stat_spans.push(Span::styled(range.clone(), theme::faint()));
        }

    let expand_img_extra = if show_header_expand_img || show_header_open_img {
        14
    } else {
        0
    };
    let summary_room = usize::from(width)
        .saturating_sub(5 + stat_w + expand_img_extra)
        .max(8) as u16;
    let exec_command = extract_command_text(name, kind, title, raw_input);
    let exec_used_prefix = 2 + kind_label.width() + 3 + 2;
    let exec_cmd_room = usize::from(width)
        .saturating_sub(exec_used_prefix + stat_w + fold_mark.width())
        .max(8);
    // 多行命令或单行超出标题宽度的命令在展开体中完整渲染，避免标题行与正文首行重复出现
    let exec_needs_body = exec_command.as_deref().is_some_and(|cmd| {
        let line_count = cmd.lines().filter(|l| !l.trim().is_empty()).count();
        line_count > 1 || cmd.trim().width() > exec_cmd_room
    });
    let mut header_spans = if let Some(cmd) = exec_command.as_deref() {
        let verb_style = if status == "failed" || status == "error" {
            theme::error()
        } else {
            theme::model()
        };
        if expanded && exec_needs_body {
            let line_count = cmd.lines().filter(|l| !l.trim().is_empty()).count();
            let mut spans = vec![
                Span::styled(format!("{icon} "), icon_style),
                Span::styled(kind_label.to_string(), verb_style),
            ];
            if line_count > 1 {
                spans.push(Span::styled(" · ", theme::faint()));
                spans.push(Span::styled(
                    tool_labels.multiline_command_meta(line_count),
                    theme::dim(),
                ));
            }
            spans
        } else {
            let one_line_cmd = cmd
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ; ");
            let mut spans = vec![
                Span::styled(format!("{icon} "), icon_style),
                Span::styled(kind_label.to_string(), verb_style),
                Span::styled(" · ", theme::faint()),
                Span::styled("$ ", theme::picked()),
            ];
            spans.extend(clip_highlighted_shell(&one_line_cmd, exec_cmd_room));
            spans
        }
    } else {
        // 非 Shell 工具同样分离动词权重、弱化中点与目标路径，避免 edit/write 声量被 execute 压倒
        let verb_style = if status == "failed" || status == "error" {
            theme::error()
        } else if matches!(kind, "edit" | "delete" | "move") {
            theme::model()
        } else {
            text_style
        };
        if let Some((verb, rest)) = summary.split_once(" · ") {
            let verb_w = verb.width();
            let rest_room = usize::from(summary_room).saturating_sub(verb_w + 3).max(4);
            vec![
                Span::styled(format!("{icon} "), icon_style),
                Span::styled(verb.to_string(), verb_style),
                Span::styled(" · ", theme::faint()),
                Span::styled(linebreak::clip(rest, rest_room as u16), text_style),
            ]
        } else {
            vec![
                Span::styled(format!("{icon} "), icon_style),
                Span::styled(linebreak::clip(&summary, summary_room), verb_style),
            ]
        }
    };
    header_spans.extend(stat_spans);
    let mut header_buttons = Vec::new();
    let mut header_links = Vec::new();
    if show_header_expand_img {
        let mut cur_col: usize = header_spans.iter().map(|s| s.content.width()).sum();
        let sep = " · ";
        // 省略前置三角，避免与尾部折叠指示 ` ▸` 产生双右三角碰撞
        let lbl = tool_labels.image_toggle_label(false, false);
        if cur_col + sep.width() + lbl.width() + fold_mark.width() <= usize::from(width) {
            header_spans.push(Span::styled(sep, theme::faint()));
            cur_col += sep.width();
            let lw = lbl.width();
            header_spans.push(Span::styled(lbl, theme::dim()));
            header_buttons.push(InlineButton {
                col_start: u16::try_from(cur_col).unwrap_or(u16::MAX),
                col_end: u16::try_from(cur_col + lw).unwrap_or(u16::MAX),
                action: InlineAction::ToggleToolImages,
            });
        }
    } else if show_header_open_img
        && let Some(first_img) = resolved_images.first()
    {
        let mut cur_col: usize = header_spans.iter().map(|s| s.content.width()).sum();
        let sep = " · ";
        let lbl = tool_labels.open_image_label();
        if cur_col + sep.width() + lbl.width() + fold_mark.width() <= usize::from(width) {
            header_spans.push(Span::styled(sep, theme::faint()));
            cur_col += sep.width();
            let lw = lbl.width();
            header_spans.push(Span::styled(lbl, theme::md_url()));
            let cs = u16::try_from(cur_col).unwrap_or(u16::MAX);
            let ce = u16::try_from(cur_col + lw).unwrap_or(u16::MAX);
            if let Some(path) = first_img
                .display_path
                .clone()
                .or_else(|| first_img.source.local_path().map(|p| p.to_string_lossy().into_owned()))
            {
                header_links.push((cs, ce, path));
            } else {
                header_buttons.push(InlineButton {
                    col_start: cs,
                    col_end: ce,
                    action: InlineAction::OpenToolImage {
                        image_index: first_img.explicit_index.unwrap_or(0),
                    },
                });
            }
        }
    }
    header_spans.push(Span::styled(fold_mark, theme::faint()));

    out.push(RenderRow {
        entry_id,
        spans: header_spans,
        links: header_links,
        buttons: header_buttons,
        action: if has_detail { RowAction::Toggle } else { RowAction::None },
        copy_meta: RowCopyMeta::default(),
    });

    if !expanded {
        // 生图或直接返回内联图片块的工具在完成后默认展示首张有界预览（参考 SAI tool_view/image.rs）
        if auto_show_images {
            push_tool_image_rows(
                entry_id,
                &resolved_images,
                false,
                false,
                width,
                tool_labels,
                out,
                inline_images,
            );
        }
        return;
    }

    let inner_w = usize::from(width.saturating_sub(2)).max(1);
    let limit = |section, base| transcript.fold_reveal(entry_id, section).effective_limit(base);
    let output_limit = |base| (FoldSection::ToolOutput, limit(FoldSection::ToolOutput, base));

    // 1. 若有结构化 Diff，展开后展示语法高亮 + 行内差异强调，正文行只读，底部统一提供收起条
    if !computed_diffs.is_empty() {
        let multi_file = computed_diffs.len() > 1;
        let trimmed_out = output.trim();
        let has_trailing_output = !trimmed_out.is_empty();
        let last_diff_idx = computed_diffs.len() - 1;
        for (idx, (td, computed)) in computed_diffs.iter().enumerate() {
            if idx > 0 {
                out.push(RenderRow {
                    entry_id,
                    spans: Vec::new(),
                    links: Vec::new(),
                    buttons: Vec::new(),
                    action: RowAction::Toggle,
                    copy_meta: RowCopyMeta::default(),
                });
            }
            if !td.path.is_empty() {
                let path_shown = linebreak::clip(&td.path, inner_w.saturating_sub(14) as u16);
                let path_w = u16::try_from(path_shown.width()).unwrap_or(0);
                let mut sub = vec![Span::styled(" • ", theme::faint())];
                sub.extend(crate::markdown::path_style::style_path_spans(&path_shown));
                if multi_file {
                    sub.push(Span::styled(" (", theme::faint()));
                    sub.push(Span::styled(format!("+{}", computed.added), theme::added()));
                    sub.push(Span::raw(" "));
                    sub.push(Span::styled(format!("-{}", computed.removed), theme::removed()));
                    sub.push(Span::styled(")", theme::faint()));
                }
                out.push(RenderRow {
                    entry_id,
                    spans: sub,
                    links: vec![(3, 3 + path_w, td.path.clone())],
                    buttons: Vec::new(),
                    action: RowAction::Toggle,
                    copy_meta: RowCopyMeta::default(),
                });
            }
            let is_bottom_slot = idx == last_diff_idx && !has_trailing_output;
            if computed.rows.is_empty() {
                out.push(RenderRow {
                    entry_id,
                    spans: vec![
                        Span::raw(" "),
                        Span::styled("(无文本变更)", theme::faint()),
                    ],
                    links: Vec::new(),
                    buttons: Vec::new(),
                    action: RowAction::Toggle,
                    copy_meta: RowCopyMeta::default(),
                });
                if is_bottom_slot {
                    out.push(fold::collapse_bar(entry_id, width, tool_labels));
                }
            } else {
                let section = FoldSection::ToolDiff(idx);
                // 大文件 Diff 首次展开采用渐进初窗（48 行起步，点击 +40 / 展开全部按需查看）
                let cap = limit(section, 48);
                let (diff_lines, omitted) =
                    diff::render_lines_meta_with_cap(computed, &td.path, width, true, cap);
                for dl in diff_lines {
                    out.push(RenderRow {
                        entry_id,
                        spans: dl.spans,
                        links: Vec::new(),
                        buttons: Vec::new(),
                        action: RowAction::Toggle,
                        copy_meta: RowCopyMeta {
                            content_left: dl.content_left,
                            decorative: dl.decorative,
                            join_previous: dl.join_previous,
                        },
                    });
                }
                if let Some(bar) = fold::action_bar(
                    entry_id,
                    ActionBarOptions {
                        fold: (omitted > 0).then_some((section, omitted)),
                        show_full_file: false,
                        show_collapse: is_bottom_slot,
                        width,
                        tool_labels,
                    },
                ) {
                    out.push(bar);
                }
            }
        }
        if has_trailing_output {
            push_detail_lines(
                entry_id,
                trimmed_out,
                theme::dim(),
                inner_w,
                output_limit(12),
                true,
                width,
                tool_labels,
                out,
            );
        }
        return;
    }

    // 2. 文件读取工具：图片文件直接渲染图片预览卡片；源码文件展示带行号高亮预览
    if is_read_tool {
        if !resolved_images.is_empty() {
            push_tool_image_rows(
                entry_id,
                &resolved_images,
                true,
                true,
                width,
                tool_labels,
                out,
                inline_images,
            );
            return;
        }
        let path_str = read_path.as_deref().unwrap_or("");
        if !path_str.is_empty() {
            let path_shown = linebreak::clip(path_str, inner_w.saturating_sub(4) as u16);
            let path_w = u16::try_from(path_shown.width()).unwrap_or(0);
            let mut spans = vec![Span::styled(" • ", theme::faint())];
            spans.extend(crate::markdown::path_style::style_path_spans(&path_shown));
            out.push(RenderRow {
                entry_id,
                spans,
                links: vec![(3, 3 + path_w, path_str.to_string())],
                buttons: Vec::new(),
                action: RowAction::Toggle,
                copy_meta: RowCopyMeta::default(),
            });
        }
        let full_file = transcript.is_read_full_file(entry_id);
        if let Some(preview) = build_read_preview(output, path_str, raw_input, full_file, cache) {
            push_read_preview_rows(
                entry_id,
                &preview,
                width,
                limit(FoldSection::ToolReadPreview, READ_PREVIEW_INITIAL_LINES),
                tool_labels,
                out,
            );
        } else if !output.trim().is_empty() {
            push_detail_lines(
                entry_id,
                output.trim(),
                theme::dim(),
                inner_w,
                output_limit(READ_PREVIEW_INITIAL_LINES),
                true,
                width,
                tool_labels,
                out,
            );
        } else {
            out.push(RenderRow {
                entry_id,
                spans: vec![
                    Span::raw(" "),
                    Span::styled("(无预览内容)", theme::faint()),
                ],
                links: Vec::new(),
                buttons: Vec::new(),
                action: RowAction::Toggle,
                copy_meta: RowCopyMeta::default(),
            });
            out.push(fold::collapse_bar(entry_id, width, tool_labels));
        }
        return;
    }

    // 3. 普通工具（命令执行、生图、截图、搜索等）：携带图片时优先展示图片预览卡片
    let trimmed_out = output.trim();
    let has_output = !trimmed_out.is_empty();
    let mut emitted_bottom_collapse = false;
    if !resolved_images.is_empty() {
        push_tool_image_rows(
            entry_id,
            &resolved_images,
            true,
            !has_output,
            width,
            tool_labels,
            out,
            inline_images,
        );
        emitted_bottom_collapse = !has_output;
    }
    if let Some(cmd) = exec_command {
        if exec_needs_body {
            push_highlighted_command_lines(
                entry_id,
                &cmd,
                inner_w,
                limit(FoldSection::ToolCommand, 8),
                !has_output,
                width,
                tool_labels,
                out,
            );
            emitted_bottom_collapse = !has_output;
        }
    } else if crate::background::is_schedule_tool_name(name)
        && let Some(input) = raw_input
    {
        let mut detail_lines = Vec::new();
        let mut meta_parts = Vec::new();
        if let Some(secs) = input
            .get("DurationSeconds")
            .or_else(|| input.get("duration_seconds"))
            .and_then(|n| {
                n.as_u64()
                    .or_else(|| n.as_i64().and_then(|i| u64::try_from(i).ok()))
            })
        {
            meta_parts.push(format!("等待时长：{secs}s"));
        }
        if let Some(cron) = input
            .get("CronExpression")
            .or_else(|| input.get("cron_expression"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            meta_parts.push(format!("周期规则：{cron}"));
        }
        if let Some(cond) = input
            .get("TimerCondition")
            .or_else(|| input.get("timer_condition"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            meta_parts.push(format!("提前取消条件：{cond}"));
        }
        if input
            .get("IsDaemon")
            .or_else(|| input.get("is_daemon"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            meta_parts.push("常驻任务".to_string());
        }
        if let Some(max_iter) = input
            .get("MaxIterations")
            .or_else(|| input.get("max_iterations"))
            .and_then(Value::as_u64)
        {
            meta_parts.push(format!("最多触发：{max_iter} 次"));
        }
        if !meta_parts.is_empty() {
            detail_lines.push(meta_parts.join(" · "));
        }
        if let Some(prompt) = input
            .get("Prompt")
            .or_else(|| input.get("prompt"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            detail_lines.push(format!("唤醒指令：{prompt}"));
        }
        if !detail_lines.is_empty() {
            let body = detail_lines.join("\n");
            let section = FoldSection::ToolCommand;
            push_detail_lines(
                entry_id,
                &body,
                theme::dim(),
                inner_w,
                (section, limit(section, 16)),
                !has_output,
                width,
                tool_labels,
                out,
            );
            emitted_bottom_collapse = !has_output;
        }
    } else if let Some(input) = raw_input
        && let Some(path) = input["Path"]
            .as_str()
            .or_else(|| input["path"].as_str())
            .or_else(|| input["file_path"].as_str())
            .or_else(|| input["filePath"].as_str())
    {
        let section = FoldSection::ToolPath;
        push_detail_lines(
            entry_id,
            path,
            theme::md_url(),
            inner_w,
            (section, limit(section, 2)),
            !has_output,
            width,
            tool_labels,
            out,
        );
        emitted_bottom_collapse = !has_output;
    }
    if has_output {
        push_detail_lines(
            entry_id,
            trimmed_out,
            theme::dim(),
            inner_w,
            output_limit(24),
            true,
            width,
            tool_labels,
            out,
        );
        emitted_bottom_collapse = true;
    }
    if !emitted_bottom_collapse {
        out.push(fold::collapse_bar(entry_id, width, tool_labels));
    }
}
