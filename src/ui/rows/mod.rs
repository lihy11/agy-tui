//! 正文时间线行构建器与 Markdown 宽度缓存。

use std::collections::HashMap;

use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::linebreak;
use crate::theme;
use crate::transcript::{
    Entry, EntryKind, FoldSection, ThoughtDisplay, Transcript, format_duration, format_short,
};

mod cache;
mod fold;
mod plan;
mod question;
mod read_group;
mod read_preview;
mod subagent;
mod tool;
mod tool_image;
pub mod tool_labels;
mod tool_labels_ui;
mod tool_meta;
mod turn_group;
mod user_image;

pub use cache::MdCache;
pub use fold::{InlineAction, InlineButton};
pub use tool_labels::ToolLabelStyle;
use tool::build_tool;

pub(super) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Debug, Clone, Copy, Default)]
pub struct RowCopyMeta {
    /// 正文起始列偏移（相对 `body_area.x`，划词复制时自动跳过左侧装饰列）
    pub content_left: u16,
    /// 纯装饰行（如代码块语言标签行、用户消息上下空边框），多行框选时自动跳过
    pub decorative: bool,
    /// 软折行产生的续行，复制时无缝拼接到上一行
    pub join_previous: bool,
}

#[derive(Debug, Clone)]
pub struct RenderRow {
    pub entry_id: u64,
    pub spans: Vec<Span<'static>>,
    pub links: Vec<(u16, u16, String)>,
    pub buttons: Vec<InlineButton>,
    pub action: RowAction,
    pub copy_meta: RowCopyMeta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    None,
    Toggle,
    ToggleReadGroup,
    ToggleTurnProcess,
    Fold(FoldSection),
}

/// 正文时间线中的内联图片占位块（当整块完整落入视口且无弹窗遮挡时，叠加高清图形协议绘制）。
#[derive(Debug, Clone)]
pub struct BodyImageBlock {
    pub slot_key: String,
    pub row_index: usize,
    pub col_offset: u16,
    pub cols: u16,
    pub rows: u16,
    pub content_hash: u64,
    pub source: crate::term_image::ImageSource,
    /// 为 `true` 时在原生图形叠绘前清空该行半块占位像素；行内/表格公式本身已用透明空格占位，置 `false` 保护同行文本与表格竖线
    pub clear_halfblocks: bool,
    pub placement_kind: crate::term_image::PlacementKind,
}

pub struct BuiltBody {
    pub rows: Vec<RenderRow>,
    pub entry_starts: HashMap<u64, usize>,
    pub inline_images: Vec<BodyImageBlock>,
}

/// 带帧间缓存的正文构建入口：当上下滚动或鼠标悬停移动且对话内容、宽度、折叠状态均未变化时，
/// 直接以 `O(1)` 返回上一帧构建好的 `Arc<BuiltBody>`，消除滚动时的全量 `Span` 克隆与 JSON/文件探测开销。
pub fn build_body_cached(
    transcript: &Transcript,
    subagents: &[crate::subagent::Agent],
    width: u16,
    busy: bool,
    tick: usize,
    tool_labels: ToolLabelStyle,
    cache: &mut MdCache,
) -> std::sync::Arc<BuiltBody> {
    if !transcript.has_full_file_reads() {
        let fp = compute_body_fingerprint(transcript, subagents, width, busy, tick, tool_labels);
        if let Some((cached_fp, body)) = &cache.last_body
            && *cached_fp == fp
        {
            return std::sync::Arc::clone(body);
        }
        let built = std::sync::Arc::new(build_body(
            transcript,
            subagents,
            width,
            busy,
            tick,
            tool_labels,
            cache,
        ));
        cache.last_body = Some((fp, std::sync::Arc::clone(&built)));
        return built;
    }
    let built = std::sync::Arc::new(build_body(
        transcript,
        subagents,
        width,
        busy,
        tick,
        tool_labels,
        cache,
    ));
    cache.last_body = None;
    built
}

fn compute_body_fingerprint(
    transcript: &Transcript,
    subagents: &[crate::subagent::Agent],
    width: u16,
    busy: bool,
    tick: usize,
    tool_labels: ToolLabelStyle,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    width.hash(&mut h);
    busy.hash(&mut h);
    tool_labels.hash(&mut h);
    theme::revision().hash(&mut h);
    crate::term_image::detect_protocol().hash(&mut h);
    crate::term_image::probe::cell_pixel_size().hash(&mut h);
    (transcript.default_thought_display as u8).hash(&mut h);
    transcript.default_plan_expanded.hash(&mut h);
    transcript.history_loaded.hash(&mut h);
    transcript.hash_ui_state(&mut h);

    let mut has_active_spinner = busy || subagents.iter().any(|a| !a.phase.finished());
    transcript.entries.len().hash(&mut h);
    for (idx, e) in transcript.entries.iter().enumerate() {
        e.id.hash(&mut h);
        e.text.len().hash(&mut h);
        if idx + 2 >= transcript.entries.len() {
            e.text.hash(&mut h);
        }
        match &e.kind {
            EntryKind::User { images } => {
                1u8.hash(&mut h);
                images.len().hash(&mut h);
                for img in images {
                    img.expanded.hash(&mut h);
                }
            }
            EntryKind::Thought {
                elapsed, display, ..
            } => {
                2u8.hash(&mut h);
                elapsed.is_some().hash(&mut h);
                (*display as u8).hash(&mut h);
                if elapsed.is_none() {
                    has_active_spinner = true;
                }
            }
            EntryKind::Tool {
                status,
                title,
                output,
                diffs,
                images,
                expanded,
                image_collapsed,
                ..
            } => {
                3u8.hash(&mut h);
                status.hash(&mut h);
                title.hash(&mut h);
                output.len().hash(&mut h);
                if idx + 2 >= transcript.entries.len() {
                    output.hash(&mut h);
                }
                diffs.len().hash(&mut h);
                images.len().hash(&mut h);
                expanded.hash(&mut h);
                image_collapsed.hash(&mut h);
                if !matches!(
                    status.as_str(),
                    "completed" | "failed" | "error" | "cancelled" | "pending"
                ) {
                    has_active_spinner = true;
                }
            }
            EntryKind::Assistant { done_line } => {
                4u8.hash(&mut h);
                done_line.hash(&mut h);
            }
            EntryKind::Plan { items, expanded } => {
                5u8.hash(&mut h);
                items.len().hash(&mut h);
                expanded.hash(&mut h);
                for it in items {
                    it.content.hash(&mut h);
                    it.status.hash(&mut h);
                }
            }
            EntryKind::Notice { is_error } => {
                6u8.hash(&mut h);
                is_error.hash(&mut h);
            }
        }
    }

    subagents.len().hash(&mut h);
    for a in subagents {
        a.entry_id.hash(&mut h);
        (a.phase as u8).hash(&mut h);
        a.role_label().hash(&mut h);
        a.elapsed_label().hash(&mut h);
    }

    if has_active_spinner {
        (tick % SPINNER.len()).hash(&mut h);
    }
    h.finish()
}

pub fn build_body(
    transcript: &Transcript,
    subagents: &[crate::subagent::Agent],
    width: u16,
    busy: bool,
    tick: usize,
    tool_labels: ToolLabelStyle,
    cache: &mut MdCache,
) -> BuiltBody {
    let width = width.max(16);
    let mut rows = Vec::new();
    let mut entry_starts = HashMap::new();
    let mut inline_images = Vec::new();

    let entries = &transcript.entries;
    let mut turn_start = 0usize;
    while turn_start < entries.len() {
        let done_pos = find_completed_turn_end(entries, turn_start, busy);

        if let Some(done_idx) = done_pos {
            let pre_done = &entries[turn_start..done_idx];
            let done_entry = &entries[done_idx];
            let has_done_content = !done_entry.text.trim().is_empty()
                || matches!(&done_entry.kind, EntryKind::Assistant { done_line: Some(_) });
            if turn_group::should_fold_completed_turn(pre_done) {
                let process_entries: Vec<&Entry> = pre_done
                    .iter()
                    .filter(|e| turn_group::is_turn_process_entry(e))
                    .collect();
                if let Some(&first_proc) = process_entries.first() {
                    let group_id = first_proc.id;
                    if !transcript.is_turn_group_expanded(group_id) {
                        // 方案 B（整轮合并单条折叠）：
                        // 1. 将本轮所有用户提问、中途插话（Steer）、通知与提问卡置于顶部
                        for e in pre_done {
                            if turn_group::is_turn_dialogue_entry(e) {
                                build_entry_range(
                                    transcript,
                                    std::slice::from_ref(e),
                                    subagents,
                                    width,
                                    busy,
                                    tick,
                                    tool_labels,
                                    cache,
                                    &mut rows,
                                    &mut entry_starts,
                                    &mut inline_images,
                                    false,
                                );
                            }
                        }
                        // 2. 将整轮全部思考、工具调用、待办与中间过渡说明合并为最终结论正上方的唯一一条 `✓ 过程 · ... ▸`
                        if !rows.is_empty() {
                            rows.push(blank_row(group_id));
                        }
                        let proc_row_start = rows.len();
                        for pe in &process_entries {
                            entry_starts.insert(pe.id, proc_row_start);
                        }
                        turn_group::build_turn_group_row(
                            group_id,
                            &process_entries,
                            false,
                            width,
                            tick,
                            tool_labels,
                            cache,
                            &mut rows,
                        );
                        // 3. 紧接渲染本轮最终回复与 ▣ 结束行（若为历史会话纯工具尾轮则无额外空行）
                        if !done_entry.text.trim().is_empty() || rows.is_empty() {
                            build_entry_range(
                                transcript,
                                std::slice::from_ref(done_entry),
                                subagents,
                                width,
                                busy,
                                tick,
                                tool_labels,
                                cache,
                                &mut rows,
                                &mut entry_starts,
                                &mut inline_images,
                                false,
                            );
                        } else {
                            entry_starts.insert(done_entry.id, rows.len());
                            if let EntryKind::Assistant { done_line } = &done_entry.kind
                                && done_line.is_some()
                            {
                                build_assistant(
                                    done_entry,
                                    done_line.as_deref(),
                                    width,
                                    cache,
                                    &mut rows,
                                    &mut inline_images,
                                );
                            }
                        }
                        turn_start = done_idx + 1;
                        continue;
                    }

                    // 已展开态：先渲染首条过程项之前的起始用户提问，再输出 `✓ 过程 · ... ▾` 控制头，
                    // 下方按真实时间顺序展开全部过程条目与中途插话（过程项左侧带 `│ ` 导轨）。
                    let first_proc_rel = pre_done
                        .iter()
                        .position(turn_group::is_turn_process_entry)
                        .unwrap_or(0);
                    if first_proc_rel > 0 {
                        build_entry_range(
                            transcript,
                            &pre_done[..first_proc_rel],
                            subagents,
                            width,
                            busy,
                            tick,
                            tool_labels,
                            cache,
                            &mut rows,
                            &mut entry_starts,
                            &mut inline_images,
                            false,
                        );
                    }
                    if !rows.is_empty() {
                        rows.push(blank_row(group_id));
                    }
                    turn_group::build_turn_group_row(
                        group_id,
                        &process_entries,
                        true,
                        width,
                        tick,
                        tool_labels,
                        cache,
                        &mut rows,
                    );
                    build_entry_range(
                        transcript,
                        &pre_done[first_proc_rel..],
                        subagents,
                        width,
                        busy,
                        tick,
                        tool_labels,
                        cache,
                        &mut rows,
                        &mut entry_starts,
                        &mut inline_images,
                        true,
                    );
                    if has_done_content {
                        build_entry_range(
                            transcript,
                            std::slice::from_ref(done_entry),
                            subagents,
                            width,
                            busy,
                            tick,
                            tool_labels,
                            cache,
                            &mut rows,
                            &mut entry_starts,
                            &mut inline_images,
                            false,
                        );
                    } else {
                        entry_starts.insert(done_entry.id, rows.len());
                    }
                    turn_start = done_idx + 1;
                    continue;
                }
            }

            let slice_end = if has_done_content { done_idx + 1 } else { done_idx };
            if turn_start < slice_end {
                build_entry_range(
                    transcript,
                    &entries[turn_start..slice_end],
                    subagents,
                    width,
                    busy,
                    tick,
                    tool_labels,
                    cache,
                    &mut rows,
                    &mut entry_starts,
                    &mut inline_images,
                    false,
                );
            }
            if !has_done_content {
                entry_starts.insert(done_entry.id, rows.len());
            }
            turn_start = done_idx + 1;
        } else {
            build_entry_range(
                transcript,
                &entries[turn_start..],
                subagents,
                width,
                busy,
                tick,
                tool_labels,
                cache,
                &mut rows,
                &mut entry_starts,
                &mut inline_images,
                false,
            );
            break;
        }
    }

    BuiltBody {
        rows,
        entry_starts,
        inline_images,
    }
}

/// 在 `entries[turn_start..]` 中寻找当前已完成轮次的收尾 `Assistant` 条目下标：
/// 1. 优先匹配显式带有 `done_line: Some(_)` 的收尾 `Assistant`（实时回合 `finish_turn` 产出）；
/// 2. 兼容历史恢复会话（`session/load` 回放不发送 `PromptFinished`，故无 `done_line`）：
///    当某条 `Assistant` 之后紧跟下一轮 `User` 提问，或位于时间线末尾且当前非流式生成态（`!busy`）时，
///    同样判定为该历史轮次的最终回复，触发整轮 `✓ 过程 ▸` 折叠。
fn find_completed_turn_end(entries: &[Entry], turn_start: usize, busy: bool) -> Option<usize> {
    for (rel, entry) in entries[turn_start..].iter().enumerate() {
        let idx = turn_start + rel;
        if let EntryKind::Assistant { done_line } = &entry.kind {
            if done_line.is_some() {
                return Some(idx);
            }
            let next_is_user = entries
                .get(idx + 1)
                .is_some_and(|next| matches!(next.kind, EntryKind::User { .. }));
            let is_idle_tail = idx + 1 == entries.len() && !busy;
            if next_is_user || is_idle_tail {
                return Some(idx);
            }
        }
    }
    None
}

/// 为展开态过程组子行统一添加左侧 `│ ` 柔和导轨，并同步右移所有链接、按钮、图片与复制偏移 2 列。
fn prepend_process_rail(rows: &mut [RenderRow], images: &mut [BodyImageBlock]) {
    for row in rows {
        row.spans.insert(0, Span::styled("│ ", theme::faint()));
        for (a, b, _) in &mut row.links {
            *a = a.saturating_add(2);
            *b = b.saturating_add(2);
        }
        for btn in &mut row.buttons {
            btn.col_start = btn.col_start.saturating_add(2);
            btn.col_end = btn.col_end.saturating_add(2);
        }
        row.copy_meta.content_left = row.copy_meta.content_left.saturating_add(2);
    }
    for img in images {
        img.col_offset = img.col_offset.saturating_add(2);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_entry_range(
    transcript: &Transcript,
    entries: &[Entry],
    subagents: &[crate::subagent::Agent],
    width: u16,
    busy: bool,
    tick: usize,
    tool_labels: ToolLabelStyle,
    cache: &mut MdCache,
    rows: &mut Vec<RenderRow>,
    entry_starts: &mut HashMap<u64, usize>,
    inline_images: &mut Vec<BodyImageBlock>,
    indent_rail: bool,
) {
    let mut idx = 0usize;
    while idx < entries.len() {
        let is_dialogue = turn_group::is_turn_dialogue_entry(&entries[idx]);
        let use_rail = indent_rail && !is_dialogue;
        let item_width = if use_rail {
            width.saturating_sub(2).max(8)
        } else {
            width
        };

        if idx == 0 {
            if !indent_rail && !rows.is_empty() {
                rows.push(blank_row(entries[idx].id));
            }
        } else {
            let prev_compact = is_compact_process_entry(&entries[idx - 1], transcript);
            let curr_compact = is_compact_process_entry(&entries[idx], transcript);
            let need_gap = !(prev_compact && curr_compact);
            if need_gap {
                if use_rail && !turn_group::is_turn_dialogue_entry(&entries[idx - 1]) {
                    let mut gap = blank_row(entries[idx].id);
                    gap.spans.push(Span::styled("│ ", theme::faint()));
                    gap.copy_meta.decorative = true;
                    rows.push(gap);
                } else {
                    rows.push(blank_row(entries[idx].id));
                }
            }
        }

        // 连续 2 条及以上纯文本读取归并为紧凑「探索 aa bb cc」；展开后原地展示逐条「读取 ...」
        if read_group::is_groupable_read_entry(&entries[idx], subagents) {
            let mut end = idx + 1;
            while end < entries.len()
                && read_group::is_groupable_read_entry(&entries[end], subagents)
            {
                end += 1;
            }
            if end - idx >= 2 {
                let group = &entries[idx..end];
                let group_id = group[0].id;
                let group_row_start = rows.len();
                let group_img_start = inline_images.len();
                if !transcript.is_read_group_expanded(group_id) {
                    for e in group {
                        entry_starts.insert(e.id, group_row_start);
                    }
                    read_group::build_collapsed_read_group(
                        group,
                        item_width,
                        tick,
                        tool_labels,
                        rows,
                    );
                    if use_rail {
                        prepend_process_rail(
                            &mut rows[group_row_start..],
                            &mut inline_images[group_img_start..],
                        );
                    }
                    idx = end;
                    continue;
                }
                read_group::build_expanded_read_group_header(
                    group,
                    item_width,
                    tick,
                    tool_labels,
                    rows,
                );
                let child_width = item_width.saturating_sub(2).max(8);
                for entry in group {
                    let child_start = rows.len();
                    let child_img_start = inline_images.len();
                    entry_starts.insert(entry.id, child_start);
                    if let EntryKind::Tool {
                        name,
                        title,
                        kind,
                        status,
                        raw_input,
                        output,
                        diffs,
                        images,
                        expanded,
                        image_collapsed,
                        ..
                    } = &entry.kind
                    {
                        build_tool(
                            entry.id,
                            transcript,
                            name,
                            title,
                            kind,
                            status,
                            raw_input.as_ref(),
                            output,
                            diffs,
                            images,
                            *expanded,
                            *image_collapsed,
                            child_width,
                            tick,
                            tool_labels,
                            cache,
                            rows,
                            inline_images,
                        );
                        // 为展开的探索组子项添加柔和左侧导轨 `│ `，清晰标示层级归属
                        prepend_process_rail(
                            &mut rows[child_start..],
                            &mut inline_images[child_img_start..],
                        );
                    }
                }
                if use_rail {
                    prepend_process_rail(
                        &mut rows[group_row_start..],
                        &mut inline_images[group_img_start..],
                    );
                }
                idx = end;
                continue;
            }
        }

        let entry = &entries[idx];
        let entry_row_start = rows.len();
        let entry_img_start = inline_images.len();
        entry_starts.insert(entry.id, entry_row_start);
        match &entry.kind {
            EntryKind::User { images } => build_user(
                entry,
                images,
                transcript
                    .fold_reveal(entry.id, FoldSection::UserText)
                    .effective_limit(USER_TEXT_FOLD_LIMIT),
                item_width,
                tool_labels,
                rows,
                inline_images,
            ),
            EntryKind::Thought {
                started,
                elapsed,
                display,
            } => build_thought(
                entry,
                transcript
                    .fold_reveal(entry.id, FoldSection::Thought)
                    .effective_limit(3),
                *started,
                *elapsed,
                *display,
                item_width,
                tick,
                tool_labels,
                cache,
                rows,
            ),
            EntryKind::Tool { expanded, name, .. }
                if crate::subagent::is_subagent_family_tool(name)
                    && subagents.iter().any(|agent| agent.entry_id == entry.id) =>
            {
                subagent::append(entry.id, subagents, *expanded, item_width, tool_labels, rows);
            }
            EntryKind::Tool {
                name,
                title,
                kind,
                status,
                raw_input,
                output,
                diffs,
                images,
                expanded,
                image_collapsed,
                ..
            } => build_tool(
                entry.id,
                transcript,
                name,
                title,
                kind,
                status,
                raw_input.as_ref(),
                output,
                diffs,
                images,
                *expanded,
                *image_collapsed,
                item_width,
                tick,
                tool_labels,
                cache,
                rows,
                inline_images,
            ),
            EntryKind::Assistant { done_line } => build_assistant(
                entry,
                done_line.as_deref(),
                item_width,
                cache,
                rows,
                inline_images,
            ),
            EntryKind::Plan { items, expanded } => plan::build_plan(
                entry.id,
                items,
                *expanded,
                item_width,
                busy,
                tick,
                tool_labels,
                rows,
            ),
            EntryKind::Notice { is_error } => build_notice(entry, *is_error, item_width, rows),
        }
        if use_rail {
            prepend_process_rail(
                &mut rows[entry_row_start..],
                &mut inline_images[entry_img_start..],
            );
        }
        idx += 1;
    }
}

/// 用户消息文字区默认最多展示的视觉行数，超出后折叠并提供步进/全文展开与收起入口。
const USER_TEXT_FOLD_LIMIT: usize = 8;

/// 为折叠操作条补齐用户消息左侧 `┃ ` 竖条并平移内部行内按钮的列范围。
fn wrap_user_bar_row(mut row: RenderRow, bar: &Span<'static>) -> RenderRow {
    row.spans.insert(0, bar.clone());
    for (a, b, _) in &mut row.links {
        *a = a.saturating_add(2);
        *b = b.saturating_add(2);
    }
    for btn in &mut row.buttons {
        btn.col_start = btn.col_start.saturating_add(2);
        btn.col_end = btn.col_end.saturating_add(2);
    }
    row.copy_meta.content_left = 2;
    row.copy_meta.decorative = true;
    row
}

fn build_user(
    entry: &Entry,
    images: &[crate::transcript::ImageChip],
    text_limit: usize,
    width: u16,
    tool_labels: ToolLabelStyle,
    out: &mut Vec<RenderRow>,
    inline_images: &mut Vec<BodyImageBlock>,
) {
    let bar = Span::styled("┃ ", theme::user_bar());
    let inner_w = usize::from(width.saturating_sub(2)).max(1);
    let chip_style = theme::md_image().bg(theme::palette().surface);

    out.push(RenderRow {
        entry_id: entry.id,
        spans: vec![bar.clone()],
        links: Vec::new(),
        buttons: Vec::new(),
        action: RowAction::None,
        copy_meta: RowCopyMeta {
            content_left: 2,
            decorative: true,
            join_previous: false,
        },
    });
    let fallback_labels = (entry.text.trim().is_empty() && !images.is_empty()).then(|| {
        images
            .iter()
            .map(|c| c.label.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    });
    let display_text = fallback_labels
        .as_deref()
        .unwrap_or_else(|| entry.text.trim_matches('\n'));

    // 1. 先按可用宽度折出全部文字视觉行，超过 8 行时自动折叠并提供展开/收起条
    let clean_display = crate::sanitize::sanitize_multiline(display_text, 4);
    let mut text_rows = Vec::new();
    for raw_line in clean_display.split('\n') {
        let cells: Vec<&str> = raw_line.graphemes(true).collect();
        for (wrap_idx, range) in linebreak::lines(&cells, inner_w).into_iter().enumerate() {
            let text = cells[range].concat();
            let (styled_spans, line_buttons, line_links) =
                user_image::style_user_image_chips(&text, images, chip_style, 2);
            let mut spans = Vec::with_capacity(1 + styled_spans.len());
            spans.push(bar.clone());
            spans.extend(styled_spans);
            text_rows.push(RenderRow {
                entry_id: entry.id,
                spans,
                links: line_links,
                buttons: line_buttons,
                action: RowAction::None,
                copy_meta: RowCopyMeta {
                    content_left: 2,
                    decorative: false,
                    join_previous: wrap_idx > 0,
                },
            });
        }
    }

    let total_text_rows = text_rows.len();
    let omitted = total_text_rows.saturating_sub(text_limit);
    out.extend(text_rows.into_iter().take(text_limit));

    let inner_bar_w = width.saturating_sub(2).max(10);
    if omitted > 0 {
        if let Some(fold_row) = fold::action_bar(
            entry.id,
            fold::ActionBarOptions {
                fold: Some((FoldSection::UserText, omitted)),
                show_full_file: false,
                show_collapse: text_limit > USER_TEXT_FOLD_LIMIT,
                width: inner_bar_w,
                tool_labels,
            },
        ) {
            out.push(wrap_user_bar_row(fold_row, &bar));
        }
    } else if total_text_rows > USER_TEXT_FOLD_LIMIT {
        out.push(wrap_user_bar_row(
            fold::collapse_bar(entry.id, inner_bar_w, tool_labels),
            &bar,
        ));
    }

    user_image::push_user_image_controls_and_previews(
        entry.id,
        images,
        &bar,
        width,
        tool_labels,
        out,
        inline_images,
    );
    out.push(RenderRow {
        entry_id: entry.id,
        spans: vec![bar],
        links: Vec::new(),
        buttons: Vec::new(),
        action: RowAction::None,
        copy_meta: RowCopyMeta {
            content_left: 2,
            decorative: true,
            join_previous: false,
        },
    });
}

/// 构建思考块渲染行：常态展示末尾 3 行，支持点击完全收起为单行或展开全部正文。
#[allow(clippy::too_many_arguments)]
fn build_thought(
    entry: &Entry,
    preview_limit: usize,
    started: std::time::Instant,
    elapsed: Option<std::time::Duration>,
    display: ThoughtDisplay,
    width: u16,
    tick: usize,
    tool_labels: ToolLabelStyle,
    cache: &mut MdCache,
    out: &mut Vec<RenderRow>,
) {
    let busy = elapsed.is_none();
    let dur = elapsed.unwrap_or_else(|| started.elapsed());
    let icon = if busy {
        SPINNER[tick % SPINNER.len()]
    } else {
        "◇"
    };
    let word = tool_labels.thought_label(busy);
    let trimmed = entry.text.trim();
    let has_body = !trimmed.is_empty();
    let is_collapsed = display == ThoughtDisplay::Collapsed;
    let is_expanded = display == ThoughtDisplay::Expanded;
    let est_tokens = trimmed.chars().count() as u64 / 3;
    let mut header = format!("{icon} {word} · {}", format_duration(dur));
    if est_tokens > 0 {
        header.push_str(&format!(" · {}", format_short(est_tokens)));
    }
    let hint = if !has_body {
        ""
    } else if is_collapsed {
        " ▸"
    } else {
        " ▾"
    };
    let header_style = if busy { theme::accent() } else { theme::dim() };

    // 1. 拼装单行标题；思考处于单行收起态时，无论流式思考中还是已完成，均在同行右侧保留一行暗色内容速览（预留 1 列右呼吸安全距防贴边溢出）
    let hint_w = hint.width();
    let max_header_w = usize::from(width).saturating_sub(hint_w + 1).max(6);
    let header_clipped = linebreak::clip(&header, u16::try_from(max_header_w).unwrap_or(u16::MAX));
    let mut header_spans = vec![Span::styled(header_clipped.clone(), header_style)];
    if is_collapsed && has_body {
        let used_w = header_clipped.width();
        let preview_room = max_header_w.saturating_sub(used_w + 3);
        if preview_room >= 8
            && let Some(preview_line) = extract_thought_inline_preview(trimmed, busy)
        {
            let clean_preview =
                linebreak::clip(&preview_line, u16::try_from(preview_room).unwrap_or(u16::MAX));
            if !clean_preview.is_empty() {
                header_spans.push(Span::styled(" · ", theme::faint()));
                header_spans.push(Span::styled(clean_preview, theme::thought()));
            }
        }
    }
    if !hint.is_empty() {
        header_spans.push(Span::styled(hint, theme::faint()));
    }

    out.push(RenderRow {
        entry_id: entry.id,
        spans: header_spans,
        links: Vec::new(),
        buttons: Vec::new(),
        action: if has_body { RowAction::Toggle } else { RowAction::None },
        copy_meta: RowCopyMeta::default(),
    });

    // 2. 完全收起态或无正文时到此结束，严格只占 1 行
    if is_collapsed || !has_body {
        return;
    }

    // 3. 流式预览态展示最新末尾 3 行滚动块（无冗余折叠按钮条）；展开态展示完整正文并在底部提供收起按钮
    let inner_w = usize::from(width.saturating_sub(2)).max(1);
    let wrapped = cache.wrap_thought(entry.id, trimmed, inner_w);
    let shown: &[String] = if is_expanded || wrapped.len() <= preview_limit {
        wrapped
    } else {
        &wrapped[wrapped.len() - preview_limit..]
    };

    for line in shown {
        out.push(RenderRow {
            entry_id: entry.id,
            spans: vec![
                Span::styled("│ ", theme::faint()),
                Span::styled(line.clone(), theme::thought()),
            ],
            links: Vec::new(),
            buttons: Vec::new(),
            action: RowAction::Toggle,
            copy_meta: RowCopyMeta {
                content_left: 2,
                decorative: false,
                join_previous: false,
            },
        });
    }

    // 展开态且内容超过 3 行时，在底部提供收起按钮（点击标题行或正文任意行同样可收起回单行）
    if is_expanded && wrapped.len() > 3 {
        out.push(fold::collapse_bar(entry.id, width, tool_labels));
    }
}

/// 判断条目是否属于已收起为单行的执行过程项（已完成并收起的思考、未展开的工具或未展开的探索组），
/// 连续的单行过程项之间不插入空行，保持紧凑并列；底部正在生成的流式 3 行思考块则保留空行独立展示。
fn is_compact_process_entry(entry: &Entry, transcript: &Transcript) -> bool {
    match &entry.kind {
        EntryKind::Thought { display, .. } => *display == ThoughtDisplay::Collapsed,
        EntryKind::Plan { expanded, .. } => !*expanded,
        EntryKind::Tool {
            name,
            kind,
            expanded,
            images,
            image_collapsed,
            ..
        } => {
            let native_graphics = crate::term_image::detect_protocol().uses_native_graphics();
            !crate::transcript::is_question_tool(name, kind)
                && !*expanded
                && !transcript.is_read_group_expanded(entry.id)
                && (!native_graphics || images.is_empty() || *image_collapsed)
        }
        _ => false,
    }
}

/// 提取思考块单行收起时的同行速览文本：流式思考中取最新非空行，完成后取首条有效语义行并剥离前导 Markdown 符号。
///
/// 参数:
/// - `trimmed`: 已去除首尾空白的思考正文
/// - `busy`: 当前是否仍在流式思考中
///
/// 返回:
/// - 清洗后的单行速览文本；无可读正文时返回 `None`
fn extract_thought_inline_preview(trimmed: &str, busy: bool) -> Option<String> {
    let pick = |line: &str| -> Option<String> {
        let stripped = line
            .trim()
            .trim_start_matches(['#', '>', '-', '*', '+'])
            .trim()
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        let clean = crate::sanitize::sanitize_inline(&stripped);
        let clean = clean.trim();
        if clean.is_empty() {
            None
        } else {
            Some(clean.to_string())
        }
    };
    if busy {
        trimmed.lines().rev().find_map(pick)
    } else {
        trimmed.lines().find_map(pick)
    }
}

fn build_assistant(
    entry: &Entry,
    done_line: Option<&str>,
    width: u16,
    cache: &mut MdCache,
    out: &mut Vec<RenderRow>,
    inline_images: &mut Vec<BodyImageBlock>,
) {
    let base_row = out.len();
    let md = cache.render(entry.id, &entry.text, width);
    for line in &md.lines {
        let lead_w: u16 = line
            .lead
            .iter()
            .map(|s| u16::try_from(s.content.width()).unwrap_or(0))
            .sum();
        let links = line
            .folded
            .links
            .iter()
            .map(|(a, b, url)| (a.saturating_add(lead_w), b.saturating_add(lead_w), url.clone()))
            .collect();
        out.push(RenderRow {
            entry_id: entry.id,
            spans: line.to_spans(),
            links,
            buttons: Vec::new(),
            action: RowAction::None,
            copy_meta: RowCopyMeta {
                content_left: line.content_offset,
                decorative: line.decorative,
                join_previous: line.folded.joined,
            },
        });
    }
    for (idx, img) in md.images.iter().enumerate() {
        inline_images.push(BodyImageBlock {
            slot_key: format!("md:{}:{}:{idx}", entry.id, img.kind_label),
            row_index: base_row.saturating_add(img.row_index),
            col_offset: img.col_offset,
            cols: img.cols,
            rows: img.rows,
            content_hash: img.content_hash,
            source: img.source.clone(),
            clear_halfblocks: img.clear_halfblocks,
            placement_kind: img.placement_kind,
        });
    }

    if let Some(meta) = done_line {
        if !entry.text.trim().is_empty() {
            out.push(blank_row(entry.id));
        }
        out.push(RenderRow {
            entry_id: entry.id,
            spans: vec![Span::styled(
                linebreak::clip(meta, width),
                theme::faint(),
            )],
            links: Vec::new(),
            buttons: Vec::new(),
            action: RowAction::None,
            copy_meta: RowCopyMeta {
                decorative: true,
                ..Default::default()
            },
        });
    }
}

fn build_notice(entry: &Entry, is_error: bool, width: u16, out: &mut Vec<RenderRow>) {
    let style = if is_error { theme::error() } else { theme::dim() };
    let prefix = if is_error { "✕ " } else { "• " };
    let inner_w = usize::from(width.saturating_sub(2)).max(1);
    let clean = crate::sanitize::sanitize_multiline(&entry.text, 4);
    for (i, raw) in clean.lines().enumerate() {
        let cells: Vec<&str> = raw.graphemes(true).collect();
        for (j, r) in linebreak::lines(&cells, inner_w).into_iter().enumerate() {
            let lead = if i == 0 && j == 0 { prefix } else { "  " };
            out.push(RenderRow {
                entry_id: entry.id,
                spans: vec![
                    Span::styled(lead, style),
                    Span::styled(cells[r].concat(), style),
                ],
                links: Vec::new(),
                buttons: Vec::new(),
                action: RowAction::None,
                copy_meta: RowCopyMeta {
                    content_left: 2,
                    decorative: false,
                    join_previous: j > 0,
                },
            });
        }
    }
}

fn blank_row(entry_id: u64) -> RenderRow {
    RenderRow {
        entry_id,
        spans: Vec::new(),
        links: Vec::new(),
        buttons: Vec::new(),
        action: RowAction::None,
        copy_meta: RowCopyMeta::default(),
    }
}

pub fn row_to_line(row: &RenderRow) -> Line<'static> {
    Line::from(row.spans.clone())
}
