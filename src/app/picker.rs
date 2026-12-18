//! 权限审批抽屉与模态选择器（模型/思考等级/模式/历史会话/主题/状态/帮助）交互。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::acp::{AcpCommand, SessionSummary};
use crate::clipboard;
use crate::theme;
use crate::transcript::short_id;
use crate::ui::overlay::{
    PickerItem, PickerKind, PickerState, ResumeScope, format_relative_time, parse_timestamp_secs,
    same_directory,
};
use crate::ui::rows::ToolLabelStyle;

use super::{App, QueuedMode};

impl App {
    pub(super) fn handle_permission_key(&mut self, key: KeyEvent) {
        let Some((req, sel)) = &mut self.permission else {
            return;
        };
        let len = req.options.len();
        match key.code {
            KeyCode::Up => {
                if len > 0 {
                    *sel = if *sel == 0 { len - 1 } else { *sel - 1 };
                }
            }
            KeyCode::Down => {
                if len > 0 {
                    *sel = (*sel + 1) % len;
                }
            }
            KeyCode::Enter => {
                let opt_id = req.options.get(*sel).map(|o| o.option_id.clone());
                self.answer_permission(opt_id);
            }
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                let opt_id = req
                    .options
                    .iter()
                    .find(|o| o.kind.contains("allow"))
                    .or_else(|| req.options.first())
                    .map(|o| o.option_id.clone());
                self.answer_permission(opt_id);
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                let opt_id = req
                    .options
                    .iter()
                    .find(|o| o.kind.contains("reject"))
                    .map(|o| o.option_id.clone());
                self.answer_permission(opt_id);
            }
            KeyCode::Char(c) if ('1'..='9').contains(&c) => {
                let idx = (c as usize) - ('1' as usize);
                if let Some(opt) = req.options.get(idx) {
                    let id = opt.option_id.clone();
                    self.answer_permission(Some(id));
                }
            }
            _ => {}
        }
    }

    pub(super) fn answer_permission(&mut self, option_id: Option<String>) {
        if let Some((req, _)) = self.permission.take()
            && let Some(client) = self.active_client()
        {
            client.send(AcpCommand::AnswerPermission {
                rpc_id: req.rpc_id,
                option_id,
            });
        }
        self.sync_wechat_state();
    }

    pub(super) fn handle_picker_key(&mut self, key: KeyEvent) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let mut selection_moved = false;
        match key.code {
            KeyCode::Esc => {
                self.dismiss_picker();
                return;
            }
            KeyCode::Tab | KeyCode::BackTab if picker.kind == PickerKind::Resume => {
                picker.toggle_scope();
            }
            KeyCode::Up => {
                picker.move_up();
                selection_moved = true;
            }
            KeyCode::Down => {
                picker.move_down();
                selection_moved = true;
            }
            KeyCode::PageUp => {
                picker.page_up(5);
                selection_moved = true;
            }
            KeyCode::PageDown => {
                picker.page_down(5);
                selection_moved = true;
            }
            KeyCode::Backspace
                if !matches!(
                    picker.kind,
                    PickerKind::Help
                        | PickerKind::Status
                        | PickerKind::Usage
                        | PickerKind::Queue
                        | PickerKind::ToolLabels
                        | PickerKind::ThoughtDisplay
                        | PickerKind::TodosDisplay
                        | PickerKind::Wechat
                ) =>
            {
                picker.query.pop();
                picker.selected = 0;
                selection_moved = true;
            }
            KeyCode::Char(c)
                if !matches!(
                    picker.kind,
                    PickerKind::Help
                        | PickerKind::Status
                        | PickerKind::Usage
                        | PickerKind::Queue
                        | PickerKind::ToolLabels
                        | PickerKind::ThoughtDisplay
                        | PickerKind::TodosDisplay
                        | PickerKind::Wechat
                )
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                picker.query.push(c);
                picker.selected = 0;
                selection_moved = true;
            }
            KeyCode::Enter => {
                self.confirm_picker_selection();
                return;
            }
            _ => {}
        }
        if selection_moved {
            self.preview_selected_theme();
        }
    }

    /// 取消并关闭当前模态选择器；若处于主题实时预览状态则还原原主题与背景设置。
    pub(super) fn dismiss_picker(&mut self) {
        self.picker = None;
        if let Some((orig_id, orig_paint_bg)) = self.theme_preview_origin.take() {
            theme::restore_state(&orig_id, orig_paint_bg);
        }
    }

    /// 在主题选择器中实时预览当前高亮条目，不写入用户偏好文件。
    pub(super) fn preview_selected_theme(&mut self) {
        let Some(picker) = &self.picker else {
            return;
        };
        if picker.kind != PickerKind::Theme {
            return;
        }
        let Some((_, orig_paint_bg)) = &self.theme_preview_origin else {
            return;
        };
        if let Some(item) = picker.selected_item() {
            let _ = theme::preview_by_id(&item.id, *orig_paint_bg);
        }
    }

    /// 确认并执行当前模态选择器中的高亮条目，随后关闭弹窗。
    pub(super) fn confirm_picker_selection(&mut self) {
        let Some(picker) = self.picker.take() else {
            return;
        };
        let kind = picker.kind;
        if let Some(item) = picker.selected_item().cloned() {
            self.theme_preview_origin = None;
            self.apply_picker_choice(kind, item);
        } else if let Some((orig_id, orig_paint_bg)) = self.theme_preview_origin.take() {
            theme::restore_state(&orig_id, orig_paint_bg);
        }
    }

    pub(super) fn apply_picker_choice(&mut self, kind: PickerKind, item: PickerItem) {
        match kind {
            PickerKind::Model => {
                self.set_config_option("model", &item.id);
                self.toast(format!("已切换模型：{}", item.label), false);
            }
            PickerKind::Effort => {
                self.set_config_option("thought_level", &item.id);
                self.toast(format!("已切换思考等级：{}", item.label), false);
            }
            PickerKind::Mode => {
                self.set_mode(&item.id);
                self.toast(format!("已切换模式：{}", item.label), false);
            }
            PickerKind::Resume => {
                self.load_session(item.id);
            }
            PickerKind::UserMessages => {
                if let Ok(eid) = item.id.parse::<u64>()
                    && let Some(&target_row) = self.last_hits.entry_starts.get(&eid)
                {
                    self.auto_follow = false;
                    self.scroll = target_row;
                }
            }
            PickerKind::Theme => {
                if let Some(label) = theme::set_by_id(&item.id) {
                    self.save_prefs();
                    self.toast(format!("已切换主题：{label}"), false);
                }
            }
            PickerKind::Status => match item.id.as_str() {
                "compact" => self.submit_text("/compact".into()),
                "copy_id" => {
                    if let Some(sid) = self.transcript.session_id.clone() {
                        clipboard::copy_text(&sid);
                        self.toast(format!("已复制会话 ID：{sid}"), false);
                    }
                }
                "model" => self.open_config_picker("model", "选择模型", PickerKind::Model),
                _ => {}
            },
            PickerKind::Usage => {
                self.request_quota_usage();
                self.open_usage_picker();
                self.toast("正在刷新账号配额余量…", false);
            }
            PickerKind::Diff => {
                if item.id == "expand_all" {
                    for e in &mut self.transcript.entries {
                        if let crate::transcript::EntryKind::Tool {
                            diffs, expanded, ..
                        } = &mut e.kind
                            && !diffs.is_empty()
                        {
                            *expanded = true;
                            self.transcript.expanded_turn_groups.insert(e.id);
                        }
                    }
                    self.toast("已展开当前会话全部文件 Diff 详情", false);
                } else if let Some(eid_str) = item.id.strip_prefix("entry:")
                    && let Ok(eid) = eid_str.parse::<u64>()
                {
                    self.transcript.set_entry_expanded(eid, true);
                    if let Some(&target_row) = self.last_hits.entry_starts.get(&eid) {
                        self.auto_follow = false;
                        self.scroll = target_row;
                    }
                    self.toast(format!("已定位并展开变更：{}", item.label), false);
                } else if let Some(path) = item.id.strip_prefix("git:") {
                    clipboard::copy_text(path);
                    self.toast(format!("已复制文件路径：{path}"), false);
                }
            }
            PickerKind::Skills => {
                if item.id == "reload" {
                    self.completion_cache.invalidate();
                    let count = self.completion_cache.skills_for(&self.cwd).len();
                    self.toast(format!("已重新扫描加载 Skills（共 {count} 个）"), false);
                } else if let Some(skill_name) = item.id.strip_prefix("skill:") {
                    let token = format!("#{skill_name} ");
                    for ch in token.chars() {
                        self.editor.insert_char(ch);
                    }
                    self.toast(format!("已插入 #{skill_name}，可继续输入指令后发送"), false);
                }
            }
            PickerKind::Agents => {
                if let Some(eid_str) = item.id.strip_prefix("subagent:")
                    && let Ok(eid) = eid_str.parse::<u64>()
                {
                    self.transcript.set_entry_expanded(eid, true);
                    if let Some(&target_row) = self.last_hits.entry_starts.get(&eid) {
                        self.auto_follow = false;
                        self.scroll = target_row;
                    }
                    self.toast(format!("已跳转到子代理：{}", item.label), false);
                } else if let Some(slot_key) = item.id.strip_prefix("worker:") {
                    self.switch_or_load_session(slot_key.to_string());
                } else if let Some(agent_name) = item.id.strip_prefix("builtin:") {
                    clipboard::copy_text(agent_name);
                    self.toast(format!("已复制 Agent 名称：{agent_name}"), false);
                }
            }
            PickerKind::Mcp => {
                if item.id == "refresh" {
                    self.open_mcp_picker();
                } else if let Some(server_name) = item.id.strip_prefix("mcp:") {
                    clipboard::copy_text(server_name);
                    self.toast(format!("已复制 MCP 服务名：{server_name}"), false);
                }
            }
            PickerKind::Queue => match item.id.as_str() {
                "mode:queue" => self.set_queued_mode(QueuedMode::Queue),
                "mode:steer" => self.set_queued_mode(QueuedMode::SendImmediately),
                "send_next" => {
                    if !self.send_queued_head_immediately() {
                        self.toast("当前待发队列为空", false);
                    }
                }
                "recall_last" => {
                    if !self.recall_last_queued_to_editor() {
                        self.toast("当前待发队列为空", false);
                    }
                }
                "clear" => {
                    let cleared = self.clear_queued_messages();
                    self.toast(format!("已清空 {cleared} 条待发队列消息"), false);
                }
                _ => {}
            },
            PickerKind::ToolLabels => {
                if let Some(style) = ToolLabelStyle::parse(&item.id) {
                    self.set_tool_labels_style(style);
                }
            }
            PickerKind::ThoughtDisplay => match item.id.as_str() {
                "compact" => self.set_thought_compact(true),
                "preview" => self.set_thought_compact(false),
                "expanded" => {
                    self.thought_compact = false;
                    self.transcript
                        .apply_thought_display_all(crate::transcript::ThoughtDisplay::Expanded);
                    self.save_prefs();
                    self.toast("思考展示已切换为展开全部", false);
                }
                _ => {}
            },
            PickerKind::TodosDisplay => match item.id.as_str() {
                "compact" => self.set_todos_compact(true),
                "expand" => self.set_todos_compact(false),
                _ => {}
            },
            PickerKind::Wechat => match item.id.as_str() {
                "session_toggle" => self.set_wechat_session_enabled(!self.wechat.enabled),
                "default_toggle" => self.set_wechat_default_enabled(!self.wechat.persisted_enabled),
                "login" => self.open_wechat_login_overlay(),
                "logout" => self.logout_wechat(),
                _ => {}
            },
            PickerKind::Help => {}
        }
    }


    pub(super) fn open_config_picker(&mut self, config_id: &str, title: &str, kind: PickerKind) {
        let Some(opt) = self
            .config_options
            .iter()
            .find(|c| c.id == config_id || c.category == config_id)
        else {
            self.toast(format!("当前 ACP 后端未提供 {title} 选项"), true);
            return;
        };
        let items: Vec<PickerItem> = opt
            .options
            .iter()
            .map(|o| {
                PickerItem::simple(
                    o.value.clone(),
                    o.name.clone(),
                    if o.description.is_empty() {
                        o.value.clone()
                    } else {
                        o.description.clone()
                    },
                    o.value == opt.current_value,
                )
            })
            .collect();
        let selected = items.iter().position(|i| i.active).unwrap_or(0);
        self.picker = Some(PickerState::new(kind, title, items, selected));
    }

    pub(super) fn open_mode_picker(&mut self) {
        if self
            .config_options
            .iter()
            .any(|c| c.id == "mode" || c.category == "mode")
        {
            self.open_config_picker("mode", "切换执行模式", PickerKind::Mode);
            return;
        }
        let items: Vec<PickerItem> = self
            .modes
            .iter()
            .map(|m| {
                PickerItem::simple(
                    m.id.clone(),
                    m.name.clone(),
                    m.description.clone(),
                    m.id == self.current_mode,
                )
            })
            .collect();
        if items.is_empty() {
            self.toast("当前 ACP 后端未提供模式列表", true);
            return;
        }
        let selected = items.iter().position(|i| i.active).unwrap_or(0);
        self.picker = Some(PickerState::new(
            PickerKind::Mode,
            "切换执行模式",
            items,
            selected,
        ));
    }

    fn build_resume_items(&self) -> Vec<PickerItem> {
        let cur = self.transcript.session_id.as_deref();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();

        // 1. 优先置顶展示并行池中活跃的会话（含新建后尚未被 ListSessions 返回的会话）
        for slot in self.parallel_sessions.values() {
            seen.insert(slot.session_id.clone());
            let st = slot.live_status();
            let rel = format_relative_time(&slot.updated_at);
            let meta = if rel.is_empty() {
                format!("[{}]", st.badge_label())
            } else {
                format!("[{}] {rel}", st.badge_label())
            };
            out.push(PickerItem {
                id: slot.session_id.clone(),
                label: slot.display_title(),
                detail: slot.cwd.clone(),
                meta,
                same_cwd: same_directory(&slot.cwd, &self.cwd),
                active: false,
            });
        }

        // 2. 合入历史会话列表，并为每条标注实时状态（运行中 / 待输入 / 已激活 / 未激活）
        let mut sessions: Vec<&SessionSummary> = self.recent_sessions.iter().collect();
        sessions.sort_by(|a, b| {
            let ta = parse_timestamp_secs(&a.updated_at).unwrap_or(0);
            let tb = parse_timestamp_secs(&b.updated_at).unwrap_or(0);
            tb.cmp(&ta)
        });
        for s in sessions {
            if !seen.insert(s.session_id.clone()) {
                continue;
            }
            let title = if s.title.trim().is_empty() {
                format!("未命名会话 #{}", short_id(&s.session_id))
            } else {
                s.title.clone()
            };
            let st = self.session_live_status_for(&s.session_id);
            let rel = format_relative_time(&s.updated_at);
            let meta = if rel.is_empty() {
                format!("[{}]", st.badge_label())
            } else {
                format!("[{}] {rel}", st.badge_label())
            };
            out.push(PickerItem {
                id: s.session_id.clone(),
                label: title,
                detail: s.cwd.clone(),
                meta,
                same_cwd: same_directory(&s.cwd, &self.cwd),
                active: cur == Some(s.session_id.as_str()),
            });
        }
        out
    }

    pub(super) fn refresh_resume_picker_items(&mut self) {
        let is_resume_open = self
            .picker
            .as_ref()
            .is_some_and(|p| p.kind == PickerKind::Resume);
        if !is_resume_open {
            return;
        }
        let items = self.build_resume_items();
        if let Some(picker) = &mut self.picker {
            let prev_empty_cur = picker.current_dir_count() == 0;
            picker.items = items;
            if prev_empty_cur && picker.current_dir_count() > 0 && picker.query.is_empty() {
                picker.scope = ResumeScope::CurrentDir;
            }
            let len = picker.filtered().len();
            if len == 0 {
                picker.selected = 0;
            } else {
                picker.selected = picker.selected.min(len - 1);
            }
        }
    }

    pub(super) fn open_resume_picker(&mut self) {
        if let Some(client) = &self.client {
            client.send(AcpCommand::ListSessions { cwd: None });
        }
        let items = self.build_resume_items();
        let has_current_dir = items.iter().any(|i| i.same_cwd);
        let scope = if has_current_dir {
            ResumeScope::CurrentDir
        } else {
            ResumeScope::All
        };
        let mut picker = PickerState::new(PickerKind::Resume, "恢复历史会话", items, 0);
        picker.scope = scope;
        picker.current_cwd = self.cwd.clone();
        if let Some(pos) = picker.filtered().iter().position(|(_, item)| item.active) {
            picker.selected = pos;
        }
        self.picker = Some(picker);
    }

    pub(super) fn open_theme_picker(&mut self) {
        // 1. 每次打开时自动扫描自定义主题目录，保证新增/编辑的 JSON 即刻可见
        let custom_count = theme::reload_custom_themes();
        let cur_id = theme::current_theme_id();
        self.theme_preview_origin = Some((cur_id.clone(), theme::paint_bg()));
        let list = theme::list_themes();
        let items: Vec<PickerItem> = list
            .into_iter()
            .map(|t| {
                let active = t.id.eq_ignore_ascii_case(&cur_id);
                PickerItem::simple(t.id, t.label, t.detail, active)
            })
            .collect();
        let selected = items.iter().position(|i| i.active).unwrap_or(0);
        let title = if custom_count > 0 {
            format!("选择配色主题（含 {custom_count} 套自定义 · 上下实时预览）")
        } else {
            "选择配色主题（上下实时预览 · /theme export 导出自定义模板）".to_string()
        };
        self.picker = Some(PickerState::new(PickerKind::Theme, title, items, selected));
    }

    /// 向主 ACP 客户端请求异步刷新 `agy usage --json` 账号配额余量。
    pub(super) fn request_quota_usage(&mut self) {
        if let Some(client) = &self.client {
            self.quota_loading = true;
            self.quota_error = None;
            client.send(AcpCommand::FetchQuotaUsage);
        }
    }

    pub(super) fn open_status_picker(&mut self) {
        use crate::transcript::format_short;
        let used = self.transcript.context_used;
        let win = self.transcript.context_window;
        let pct = if win > 0 {
            (used as f64 / win as f64) * 100.0
        } else {
            0.0
        };
        let denom = self.transcript.total_input + self.transcript.total_cached_read;
        let hit = (self.transcript.total_cached_read * 100)
            .checked_div(denom)
            .unwrap_or(0);
        let sid = self
            .transcript
            .session_id
            .as_deref()
            .unwrap_or("未连接")
            .to_string();

        let items = vec![
            PickerItem::simple(
                "compact",
                "压缩上下文 (/compact)",
                format!(
                    "当前 {}/{} ({:.1}%) | 回车立即压缩释放上下文",
                    format_short(used),
                    format_short(win),
                    pct
                ),
                true,
            ),
            PickerItem::simple(
                "model",
                format!("切换模型（当前 {}）", self.model_label()),
                format!(
                    "累计 输入 {} / 输出 {} / 缓存命中 {}%",
                    format_short(self.transcript.total_input),
                    format_short(self.transcript.total_output),
                    hit
                ),
                false,
            ),
            PickerItem::simple("copy_id", "复制完整会话 ID", sid, false),
        ];
        self.picker = Some(PickerState::new(
            PickerKind::Status,
            "上下文与会话状态",
            items,
            0,
        ));
    }

    /// 打开独立的账号配额与会话 Token 用量弹窗（`/usage`）。
    pub(super) fn open_usage_picker(&mut self) {
        let items = self.build_usage_picker_items();
        let title = self.usage_picker_title();
        self.picker = Some(PickerState::new(PickerKind::Usage, title, items, 0));
    }

    /// 在收到异步配额回包后原地刷新已打开的 `/usage` 弹窗条目，保留当前高亮行。
    pub(super) fn refresh_usage_picker(&mut self) {
        let prev_sel = self.picker.as_ref().map_or(0, |p| p.selected);
        let items = self.build_usage_picker_items();
        let sel = prev_sel.min(items.len().saturating_sub(1));
        let title = self.usage_picker_title();
        self.picker = Some(PickerState::new(PickerKind::Usage, title, items, sel));
    }

    fn usage_picker_title(&self) -> String {
        match self.tier.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(tier) => format!("账号配额与会话用量 (/usage) | {tier}"),
            None => "账号配额与会话用量 (/usage)".to_string(),
        }
    }

    fn build_usage_picker_items(&self) -> Vec<PickerItem> {
        use crate::transcript::format_short;
        let mut items = Vec::new();

        for (idx, b) in self.quota_buckets.iter().enumerate() {
            let id = if b.id.is_empty() {
                format!("quota:{idx}")
            } else {
                format!("quota:{}", b.id)
            };
            let label = format!(
                "{} ({})  {} {}%",
                b.group_name,
                b.window_label(),
                b.progress_bar(),
                b.remaining_pct
            );
            let reset = b.compact_reset_label();
            let detail = if self.quota_loading {
                "正在刷新配额…".to_string()
            } else if !reset.is_empty() {
                format!("{reset} | 回车刷新")
            } else {
                "额度充足 | 回车刷新".to_string()
            };
            items.push(PickerItem::simple(id, label, detail, false));
        }

        if self.quota_buckets.is_empty() {
            if self.quota_loading {
                items.push(PickerItem::simple(
                    "refresh_usage",
                    "正在查询账号配额余量…",
                    "正在执行 agy usage 获取最新模型额度",
                    false,
                ));
            } else if let Some(err) = &self.quota_error {
                items.push(PickerItem::simple(
                    "refresh_usage",
                    "查询账号配额失败（回车重试）",
                    err.clone(),
                    false,
                ));
            } else {
                items.push(PickerItem::simple(
                    "refresh_usage",
                    "查询账号配额余量（回车刷新）",
                    "点击或按 Enter 获取最新 5 小时 / 周限额余量",
                    false,
                ));
            }
        }

        let used = self.transcript.context_used;
        let win = self.transcript.context_window;
        let pct = if win > 0 {
            (used as f64 / win as f64) * 100.0
        } else {
            0.0
        };
        let denom = self.transcript.total_input + self.transcript.total_cached_read;
        let hit = (self.transcript.total_cached_read * 100)
            .checked_div(denom)
            .unwrap_or(0);
        items.push(PickerItem::simple(
            "session_tokens",
            format!(
                "当前会话 Token  输入 {} / 输出 {} / 缓存 {}%",
                format_short(self.transcript.total_input),
                format_short(self.transcript.total_output),
                hit
            ),
            format!(
                "上下文 {}/{} ({:.1}%) | 模型 {}",
                format_short(used),
                format_short(win),
                pct,
                self.model_label()
            ),
            false,
        ));

        items
    }


    /// 打开工具描述风格选择弹窗（中文标签 vs 语义英文动词）。
    pub(super) fn open_tool_labels_picker(&mut self) {
        let items = vec![
            PickerItem::simple(
                ToolLabelStyle::Zh.id(),
                ToolLabelStyle::Zh.label(),
                "执行 · 读取 · 编辑 · 搜索 · 探索",
                self.tool_labels == ToolLabelStyle::Zh,
            ),
            PickerItem::simple(
                ToolLabelStyle::Semantic.id(),
                ToolLabelStyle::Semantic.label(),
                "Ran / Running · Read / Reading · Edited · Explored",
                self.tool_labels == ToolLabelStyle::Semantic,
            ),
        ];
        let selected = items.iter().position(|i| i.active).unwrap_or(0);
        self.picker = Some(PickerState::new(
            PickerKind::ToolLabels,
            "工具描述风格 (/tools)",
            items,
            selected,
        ));
    }

    /// 打开思考块展示形态选择弹窗（单行收起 / 末尾 3 行预览 / 展开全部）。
    pub(super) fn open_thought_picker(&mut self) {
        let cur = self.transcript.default_thought_display;
        let items = vec![
            PickerItem::simple(
                "compact",
                "单行收起 (compact)",
                "思考块默认折叠为单行摘要，点击可展开查看",
                self.thought_compact || cur == crate::transcript::ThoughtDisplay::Collapsed,
            ),
            PickerItem::simple(
                "preview",
                "末尾 3 行预览 (preview·默认)",
                "流式与完成后默认展示末尾 3 行思考，上方可步进展开",
                !self.thought_compact && cur == crate::transcript::ThoughtDisplay::Preview,
            ),
            PickerItem::simple(
                "expanded",
                "展开全部 (expanded)",
                "完整展示全部思考正文",
                !self.thought_compact && cur == crate::transcript::ThoughtDisplay::Expanded,
            ),
        ];
        let selected = items.iter().position(|i| i.active).unwrap_or(0);
        self.picker = Some(PickerState::new(
            PickerKind::ThoughtDisplay,
            "思考展示形态 (/thought)",
            items,
            selected,
        ));
    }

    /// 打开待办 Todos 展示形态选择弹窗（默认单行收起 vs 展开清单）。
    pub(super) fn open_todos_picker(&mut self) {
        let items = vec![
            PickerItem::simple(
                "compact",
                "单行收起 (compact·默认)",
                "时间线与底部停靠待办条默认收为单行摘要，右侧边栏始终保持多行清单",
                self.todos_compact,
            ),
            PickerItem::simple(
                "expand",
                "展开清单 (expand)",
                "时间线与底部停靠待办条默认展开步骤列表与实时进度",
                !self.todos_compact,
            ),
        ];
        let selected = items.iter().position(|i| i.active).unwrap_or(0);
        self.picker = Some(PickerState::new(
            PickerKind::TodosDisplay,
            "待办 Todos 展示形态 (/todos)",
            items,
            selected,
        ));
    }

    /// 打开用户消息跳转弹窗（列出当前会话全部用户消息并支持搜索定位）。
    pub(super) fn open_user_messages_picker(&mut self) {
        let prompts: Vec<(u64, String)> = self
            .transcript
            .user_prompts(usize::MAX)
            .into_iter()
            .filter(|(_, text)| !text.is_empty())
            .collect();
        if prompts.is_empty() {
            self.toast("当前会话暂无用户消息", false);
            return;
        }
        // 标记当前视口顶部附近对应的用户消息为活跃项
        let active_eid = if self.auto_follow {
            prompts.last().map(|(id, _)| *id)
        } else {
            prompts
                .iter()
                .rev()
                .find(|(id, _)| {
                    self.last_hits
                        .entry_starts
                        .get(id)
                        .is_some_and(|&start| start <= self.scroll)
                })
                .map(|(id, _)| *id)
                .or_else(|| prompts.first().map(|(id, _)| *id))
        };
        let total = prompts.len();
        let items: Vec<PickerItem> = prompts
            .into_iter()
            .enumerate()
            .rev()
            .map(|(idx, (eid, text))| {
                let mut item = PickerItem::simple(
                    eid.to_string(),
                    text,
                    format!("#{} / {}", idx + 1, total),
                    active_eid == Some(eid),
                );
                item.meta = format!("#{}", idx + 1);
                item
            })
            .collect();
        let selected = items.iter().position(|i| i.active).unwrap_or(0);
        let title = match self.tool_labels {
            ToolLabelStyle::Zh => "跳转用户消息",
            ToolLabelStyle::Semantic => "Jump to User Message",
        };
        self.picker = Some(PickerState::new(
            PickerKind::UserMessages,
            title,
            items,
            selected,
        ));
    }

    /// 打开微信接入控制弹窗（当前会话按需接入、启动默认策略、扫码登录二维码、注销凭证）。
    pub(super) fn open_wechat_picker(&mut self) {
        let state_label = self.wechat.state.label();
        let session_toggle_label = if self.wechat.enabled {
            "当前会话断开微信守护"
        } else {
            "当前会话接入微信守护（异步连接或拉起）"
        };
        let default_toggle_label = if self.wechat.persisted_enabled {
            "启动默认自动接入：已开启（点击改为按需手动）"
        } else {
            "启动默认自动接入：已关闭（点击改为启动自动接入）"
        };
        let items = vec![
            PickerItem::simple(
                "session_toggle",
                session_toggle_label,
                format!("当前状态：{state_label}（未接入的会话不参与微信路由）"),
                self.wechat.enabled,
            ),
            PickerItem::simple(
                "default_toggle",
                default_toggle_label,
                "配置新启动 agy-tui 是否自动接入；也可通过 --wechat / --no-wechat 按次覆盖",
                self.wechat.persisted_enabled,
            ),
            PickerItem::simple(
                "login",
                "扫码登录 / 刷新微信二维码",
                "在终端弹窗渲染二维码接入微信；微信端支持 /help、/model、/new、/ws、/resume、/ls、/use",
                false,
            ),
            PickerItem::simple(
                "logout",
                "退出登录并清除微信凭证",
                "断开当前会话并删除本地 account.json / context.json",
                false,
            ),
        ];
        self.picker = Some(PickerState::new(
            PickerKind::Wechat,
            format!("微信接入 (/wechat) · {state_label}"),
            items,
            0,
        ));
    }

    pub(super) fn open_help_picker(&mut self) {
        let rows = [
            ("Enter / Shift+Enter", "发送消息 / 输入换行（亦支持 Ctrl+J、Alt+Enter）"),
            ("Ctrl+S / ↑(空输入框)", "运行中立即并发插话发送（或发出队首） / 撤回排队消息到输入框"),
            ("/queue [queue|steer]", "切换生成期消息策略（排队等待 / 即时插话）或管理待发队列"),
            ("Ctrl+A / Ctrl+E", "光标移至输入框最开头 / 最末尾（Home/End 移至当前行首尾）"),
            ("Ctrl+G (Alt+G)", "用 $EDITOR / notepad.exe 打开输入框正文，保存退出后替换"),
            ("Ctrl+V / Alt+V / 拖拽", "粘贴截图/图片或大段文本（自动折叠为原子块，退格一键删除）"),
            ("/image [路径]", "手动粘贴剪贴板图片或附加指定本地图片"),
            ("Shift + Tab", "快速循环切换执行模式 (default / accept-edits / plan)"),
            ("Ctrl + B", "显示 / 隐藏右侧边栏"),
            ("Ctrl + T / /todos", "展开 / 收起待办 Todos（/todos [compact|expand] 默认单行）"),
            ("/thought [compact|preview]", "配置思考展示形态：单行收起 / 末尾 3 行预览 / 展开全部"),
            ("Ctrl + O", "展开 / 折叠全部思考过程与长 Diff / 工具详情"),
            ("PgUp / PgDn / 滚轮", "滚动对话内容；End 回到底部恢复跟随"),
            ("Esc", "中断当前生成 / 关闭浮层 / 清空输入框"),
            ("/model · /effort · /mode", "交互式切换模型、思考等级、执行模式"),
            ("/resume · /new", "按当前目录/全部与最近时间搜索恢复会话（Tab 切换范围）"),
            ("/theme · /bg", "14 套内置配色 + 自定义 JSON (/theme export|reload|dir) / 透明背景"),
            ("/tools [zh|en|toggle]", "切换工具描述风格：中文标签 / 语义英文 (Ran · Read · Edited · Explored)"),
            ("/usage · /status", "查看会话上下文、Token 统计与账号 5 小时/周配额余量"),
            ("/wechat [on|off|login]", "微信扫码接入、开关异步守护与状态查询（发图暂存，/end 提交）"),
            ("/copy [n|all] · /mouse", "复制回答原文 / 开关鼠标捕获；直接左键拖选松手自动复制"),
            ("鼠标拖拽 / 点击", "左键拖选正文或侧边栏松手即复制（不串栏）；点击展开或开链接"),
        ];
        let items = rows
            .iter()
            .map(|(k, v)| PickerItem::simple(*k, format!("{k:<24}"), *v, false))
            .collect();
        self.picker = Some(PickerState::new(
            PickerKind::Help,
            "agy-tui 快捷键与命令帮助",
            items,
            0,
        ));
    }

    /// 打开 `/diff` 文件变更汇总弹窗：列出当前会话所有工具修改及工作区未提交 Git 变更，回车直接跳转并展开对应 Diff。
    pub(super) fn open_diff_picker(&mut self) {
        let mut items = Vec::new();
        let mut total_added = 0usize;
        let mut total_removed = 0usize;
        let mut tool_diff_count = 0usize;

        for e in self.transcript.entries.iter().rev() {
            if let crate::transcript::EntryKind::Tool {
                title,
                diffs,
                expanded,
                ..
            } = &e.kind
                && !diffs.is_empty()
            {
                let mut entry_add = 0usize;
                let mut entry_rem = 0usize;
                for (idx, d) in diffs.iter().enumerate() {
                    let comp = self.md_cache.compute_diff(e.id, idx, d);
                    entry_add += comp.added;
                    entry_rem += comp.removed;
                }
                total_added += entry_add;
                total_removed += entry_rem;
                tool_diff_count += 1;

                let first_path = diffs
                    .first()
                    .map(|d| d.path.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(title.as_str());
                let short_name = std::path::Path::new(first_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(first_path);
                let label = if diffs.len() > 1 {
                    format!("{short_name} 等 {} 个文件  (+{entry_add} -{entry_rem})", diffs.len())
                } else {
                    format!("{short_name}  (+{entry_add} -{entry_rem})")
                };
                let state_tag = if *expanded { "已展开" } else { "Enter 跳转并展开" };
                let detail = format!("{first_path} · {state_tag}");
                items.push(PickerItem::simple(
                    format!("entry:{}", e.id),
                    label,
                    detail,
                    *expanded,
                ));
            }
        }

        if tool_diff_count > 1 {
            items.insert(
                0,
                PickerItem::simple(
                    "expand_all",
                    format!("展开全部 {tool_diff_count} 处工具 Diff 明细"),
                    format!("当前会话累计变更：+{total_added} -{total_removed} 行"),
                    false,
                ),
            );
        }

        // 补充读取当前工作区 git status --short 未提交变更
        if let Ok(out) = std::process::Command::new("git")
            .args(["-C", &self.cwd, "status", "--short", "--untracked-files=no"])
            .stdin(std::process::Stdio::null())
            .output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines().take(24) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let status_code = trimmed.get(..2).unwrap_or("M").trim();
                let rel_path = trimmed.get(2..).unwrap_or(trimmed).trim();
                items.push(PickerItem::simple(
                    format!("git:{rel_path}"),
                    format!("[Git {status_code}] {rel_path}"),
                    "工作区未提交文件变更（Enter 复制路径）".to_string(),
                    false,
                ));
            }
        }

        if items.is_empty() {
            self.toast("当前会话与 Git 工作区暂无文件变更记录", false);
            return;
        }

        let title = if tool_diff_count > 0 {
            format!(
                "文件变更汇总 (/diff) · {tool_diff_count} 处修改 (+{total_added} -{total_removed})"
            )
        } else {
            "Git 工作区文件变更 (/diff)".to_string()
        };
        self.picker = Some(PickerState::new(PickerKind::Diff, title, items, 0));
    }

    /// 打开 `/skills` 浏览与调用弹窗：展示本地工作区、插件与内置的全部 Skills，回车直接插入 `#skill`。
    pub(super) fn open_skills_picker(&mut self, initial_query: &str) {
        let discovered = self.completion_cache.skills_for(&self.cwd).to_vec();
        let mut items = Vec::with_capacity(discovered.len() + 1);
        for sk in &discovered {
            let path_str = sk.path.to_string_lossy();
            let scope = if path_str.contains("/builtin/skills/") {
                "内置"
            } else if path_str.contains("/plugins/") {
                "插件"
            } else if path_str.starts_with(&self.cwd) {
                "工作区"
            } else {
                "全局"
            };
            let desc = if sk.description.is_empty() {
                path_str.into_owned()
            } else {
                sk.description.clone()
            };
            items.push(PickerItem::simple(
                format!("skill:{}", sk.name),
                format!("#{}  [{scope}]", sk.name),
                desc,
                false,
            ));
        }
        items.push(PickerItem::simple(
            "reload",
            "重新扫描加载磁盘 Skills (/skills reload)",
            "清除 30 秒缓存并立即重扫工作区与全局 Skills 目录",
            false,
        ));
        let mut state = PickerState::new(
            PickerKind::Skills,
            format!("可用 Skills (/skills) · 共 {} 项（Enter 插入到输入框）", discovered.len()),
            items,
            0,
        );
        if !initial_query.is_empty() {
            state.query = initial_query.to_string();
        }
        self.picker = Some(state);
    }

    /// 打开 `/agents` 弹窗：汇总展示当前会话活跃/已完成子代理、并行 Worker 与内置可用子代理类型。
    pub(super) fn open_agents_picker(&mut self) {
        let mut items = Vec::new();

        // 1. 当前会话中的子代理调用记录
        for agent in self.subagents.agents.iter().rev() {
            let phase_lbl = agent.phase.label_styled(self.tool_labels);
            let elapsed = agent.elapsed_label();
            let label = if elapsed.is_empty() {
                format!("[{phase_lbl}] {}", agent.role_label())
            } else {
                format!("[{phase_lbl} · {elapsed}] {}", agent.role_label())
            };
            let detail = {
                let d = agent.details();
                if d.is_empty() {
                    "按 Enter 跳转到时间线对应子代理卡片并展开详情".to_string()
                } else {
                    format!("{} · Enter 跳转展开", d.join(" · "))
                }
            };
            items.push(PickerItem::simple(
                format!("subagent:{}", agent.entry_id),
                label,
                detail,
                !agent.phase.finished(),
            ));
        }

        // 2. 并行 Worker 会话
        for w in self.build_sidebar_workers() {
            let badge = if w.closed {
                "已关闭"
            } else {
                w.status.badge_label()
            };
            let role_tag = w
                .role
                .as_deref()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default();
            let action_desc = w
                .current_action
                .as_deref()
                .unwrap_or("空闲就绪");
            items.push(PickerItem::simple(
                format!("worker:{}", w.slot_key),
                format!("[Worker · {badge}] {}{role_tag}", w.name),
                format!("{} · {} · {action_desc} · Enter 切换到该 Worker 会话", w.acp_label, w.model_label),
                w.is_current,
            ));
        }

        // 3. 内置标准子代理类型说明
        for (name, role, desc) in [
            (
                "self",
                "内置全功能子代理 (self)",
                "继承主 Agent 完整工具、系统提示词与模型的独立上下文子代理",
            ),
            (
                "research",
                "只读研究子代理 (research)",
                "只读沙箱子代理，专用于大规模代码检索、文件阅读与调研汇总",
            ),
            (
                "image-generator",
                "图像生成与编辑子代理 (image-generator)",
                "由 Nano Banana 驱动的图像生成/修改子代理，返回生成的本地图片路径",
            ),
        ] {
            items.push(PickerItem::simple(
                format!("builtin:{name}"),
                role,
                desc,
                false,
            ));
        }

        let active_count = self
            .subagents
            .agents
            .iter()
            .filter(|a| !a.phase.finished())
            .count();
        let title = if active_count > 0 {
            format!("Agent 与子代理监控 (/agents) · {active_count} 个运行中")
        } else {
            format!(
                "Agent 与子代理列表 (/agents) · 本轮共 {} 条子代理记录",
                self.subagents.agents.len()
            )
        };
        self.picker = Some(PickerState::new(PickerKind::Agents, title, items, 0));
    }

    /// 打开 `/mcp` 弹窗：汇总展示 `~/.gemini/antigravity-cli/mcp` 已挂载的 MCP 服务及工具清单，以及 `agy mcp list` 配置项。
    pub(super) fn open_mcp_picker(&mut self) {
        let mut items = Vec::new();

        // 1. 扫描 ~/.gemini/antigravity-cli/mcp/<serverName>/*.json 已挂载的活跃 MCP 工具集
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            let mcp_root = std::path::PathBuf::from(home)
                .join(".gemini")
                .join("antigravity-cli")
                .join("mcp");
            if let Ok(entries) = std::fs::read_dir(&mcp_root) {
                let mut dirs: Vec<_> = entries
                    .filter_map(Result::ok)
                    .filter(|e| e.path().is_dir())
                    .collect();
                dirs.sort_by_key(|e| e.file_name());
                for dir in dirs {
                    let server_name = dir.file_name().to_string_lossy().into_owned();
                    let mut tools = Vec::new();
                    if let Ok(files) = std::fs::read_dir(dir.path()) {
                        for f in files.filter_map(Result::ok) {
                            let p = f.path();
                            if p.extension().and_then(|s| s.to_str()) == Some("json")
                                && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                            {
                                tools.push(stem.to_string());
                            }
                        }
                    }
                    tools.sort();
                    let tool_summary = if tools.is_empty() {
                        "已挂载（无工具 Schema）".to_string()
                    } else {
                        format!("{} 个工具：{}", tools.len(), tools.join(", "))
                    };
                    items.push(PickerItem::simple(
                        format!("mcp:{server_name}"),
                        format!("{server_name}  [已挂载]"),
                        tool_summary,
                        true,
                    ));
                }
            }
        }

        // 2. 补充读取 `agy mcp list` 输出的独立配置项
        if let Ok(out) = std::process::Command::new("agy")
            .args(["mcp", "list"])
            .stdin(std::process::Stdio::null())
            .output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty()
                    || trimmed.eq_ignore_ascii_case("No MCP servers configured.")
                {
                    continue;
                }
                items.push(PickerItem::simple(
                    format!("mcp:{trimmed}"),
                    trimmed.to_string(),
                    "agy mcp 配置项（可用 /mcp enable|disable <名称> 切换）".to_string(),
                    false,
                ));
            }
        }

        if items.is_empty() {
            items.push(PickerItem::simple(
                "refresh",
                "当前未检测到已配置的 MCP 服务器",
                "可通过插件或 `agy mcp add` 添加 MCP 服务器（Enter 刷新）",
                false,
            ));
        }

        let count = items.iter().filter(|i| i.id.starts_with("mcp:")).count();
        self.picker = Some(PickerState::new(
            PickerKind::Mcp,
            format!("MCP 服务器 (/mcp) · 共 {count} 个服务（Enter 复制服务名）"),
            items,
            0,
        ));
    }
}
