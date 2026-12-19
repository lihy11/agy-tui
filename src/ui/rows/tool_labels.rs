//! 工具调用展示风格配置与中英文语义动词映射。
//! 支持在传统中文标签（执行 / 读取 / 编辑 / 探索）与按执行状态区分时态的语义英文标签
//! （Running / Ran、Reading / Read、Editing / Edited、Exploring / Explored 等）之间实时切换。

use serde::{Deserialize, Serialize};

/// 工具调用标题栏的语言与语义风格。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolLabelStyle {
    /// 传统中文简短标签（执行 / 读取 / 编辑 / 搜索 / 探索）
    #[default]
    #[serde(alias = "cn", alias = "chinese")]
    Zh,
    /// 语义英文动词标签（按进行中/已完成区分 Running/Ran、Reading/Read、Editing/Edited、Exploring/Explored）
    #[serde(rename = "en", alias = "semantic", alias = "english")]
    Semantic,
}

impl ToolLabelStyle {
    /// 返回用于在选择器与提示中展示的完整名称。
    ///
    /// 返回:
    /// - 当前风格的中文展示名称与标识
    pub const fn label(self) -> &'static str {
        match self {
            Self::Zh => "中文标签 (zh)",
            Self::Semantic => "语义英文 (en)",
        }
    }

    /// 返回配置标识字符串（用于序列化说明与选择器 ID）。
    ///
    /// 返回:
    /// - `"zh"` 或 `"en"`
    pub const fn id(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::Semantic => "en",
        }
    }

    /// 在中文标签与语义英文之间翻转切换。
    ///
    /// 返回:
    /// - 切换后的目标 `ToolLabelStyle`
    pub const fn toggled(self) -> Self {
        match self {
            Self::Zh => Self::Semantic,
            Self::Semantic => Self::Zh,
        }
    }

    /// 解析命令行参数或 `/tools` 命令子参数。
    ///
    /// 参数:
    /// - `raw`: 用户输入的风格标识字符串
    ///
    /// 返回:
    /// - 匹配时返回对应 `ToolLabelStyle`，无法识别返回 `None`
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "zh" | "cn" | "zh-cn" | "chinese" | "中文" => Some(Self::Zh),
            "en" | "eng" | "english" | "semantic" | "英文" | "语义" => Some(Self::Semantic),
            _ => None,
        }
    }

    /// 根据工具类别、工具名称与运行状态生成标题动词标签。
    ///
    /// 参数:
    /// - `kind`: ACP 工具类别（如 `read`、`edit`、`execute`、`search`、`fetch`）
    /// - `name`: 原始工具名（用于细化 `write_file`、`ask_question` 及兜底展示）
    /// - `status`: 工具当前状态（如 `in_progress`、`pending`、`completed`、`failed`）
    ///
    /// 返回:
    /// - 用于单条工具卡片标题栏的动词标签
    pub fn tool_verb<'a>(self, kind: &str, name: &'a str, status: &str) -> &'a str {
        let lower = name.trim().to_ascii_lowercase();
        let in_progress = is_in_progress_status(status);
        match self {
            Self::Zh => match kind {
                "read" => "读取",
                "edit" => {
                    if is_write_tool_name(&lower) {
                        "写入"
                    } else {
                        "编辑"
                    }
                }
                "execute" => "执行",
                "search" => "搜索",
                "fetch" => "网络",
                "delete" => "删除",
                "move" => "移动",
                "think" => "思考",
                "switch_mode" => "切换模式",
                "mcp" => "MCP",
                "subagent" => "子代理",
                "question" => "提问",
                "skill" => "技能",
                _ if lower == "ask_question" || lower == "askuserquestion" => "提问",
                _ if lower == "kill_shell" || lower == "killshell" => "终止进程",
                _ if lower == "bash_output" || lower == "bashoutput" => "终端输出",
                _ if crate::background::is_schedule_tool_name(name) => "定时",
                _ if crate::acp::tool_norm::is_placeholder_name(name) => "工具",
                _ => name,
            },
            Self::Semantic => {
                // 1. 优先按标准 ACP 及归一化语义类别区分进行中与已完成时态
                match kind {
                    "read" => {
                        if in_progress {
                            "Reading"
                        } else {
                            "Read"
                        }
                    }
                    "edit" => {
                        if is_write_tool_name(&lower) {
                            if in_progress { "Writing" } else { "Wrote" }
                        } else if in_progress {
                            "Editing"
                        } else {
                            "Edited"
                        }
                    }
                    "execute" => {
                        if in_progress {
                            "Running"
                        } else {
                            "Ran"
                        }
                    }
                    "search" => {
                        if in_progress {
                            "Searching"
                        } else {
                            "Searched"
                        }
                    }
                    "fetch" => {
                        if in_progress {
                            "Fetching"
                        } else {
                            "Fetched"
                        }
                    }
                    "delete" => {
                        if in_progress {
                            "Deleting"
                        } else {
                            "Deleted"
                        }
                    }
                    "move" => {
                        if in_progress {
                            "Moving"
                        } else {
                            "Moved"
                        }
                    }
                    "think" => {
                        if in_progress {
                            "Thinking"
                        } else {
                            "Thought"
                        }
                    }
                    "switch_mode" => {
                        if in_progress {
                            "Switching mode"
                        } else {
                            "Switched mode"
                        }
                    }
                    "mcp" => {
                        if in_progress {
                            "Calling MCP"
                        } else {
                            "Called MCP"
                        }
                    }
                    "subagent" => {
                        if in_progress {
                            "Delegating"
                        } else {
                            "Delegated"
                        }
                    }
                    "question" => {
                        if in_progress {
                            "Asking"
                        } else {
                            "Asked"
                        }
                    }
                    "skill" => {
                        if in_progress {
                            "Running skill"
                        } else {
                            "Ran skill"
                        }
                    }
                    _ if lower == "ask_question" || lower == "askuserquestion" => {
                        if in_progress {
                            "Asking"
                        } else {
                            "Asked"
                        }
                    }
                    _ if lower == "kill_shell" || lower == "killshell" => {
                        if in_progress {
                            "Stopping"
                        } else {
                            "Stopped"
                        }
                    }
                    _ if crate::background::is_schedule_tool_name(name) => {
                        if in_progress {
                            "Scheduling"
                        } else {
                            "Scheduled"
                        }
                    }
                    _ if lower == "bash_output" || lower == "bashoutput" => {
                        if in_progress {
                            "Reading output"
                        } else {
                            "Read output"
                        }
                    }
                    _ if crate::acp::tool_norm::is_placeholder_name(name) => "Tool",
                    // 2. 其他未归类工具按原名透出，避免丢失自定义工具语义
                    _ => name,
                }
            }
        }
    }

    /// 生成多行命令展开态的标题副文案（如 `3 行命令` / `3 lines`）。
    ///
    /// 参数:
    /// - `line_count`: 非空命令总行数
    ///
    /// 返回:
    /// - 格式化后的行数说明
    pub fn multiline_command_meta(self, line_count: usize) -> String {
        match self {
            Self::Zh => format!("{line_count} 行命令"),
            Self::Semantic => {
                if line_count == 1 {
                    "1 line".to_string()
                } else {
                    format!("{line_count} lines")
                }
            }
        }
    }

    /// 返回连续纯文本读取折叠条的前缀标签（含尾部空格）。
    ///
    /// 参数:
    /// - `any_running`: 分组内是否存在仍在执行中的读取调用
    ///
    /// 返回:
    /// - 如 `"探索 "`、`"Exploring "` 或 `"Explored "`
    pub const fn read_group_prefix(self, any_running: bool) -> &'static str {
        match self {
            Self::Zh => "探索 ",
            Self::Semantic => {
                if any_running {
                    "Exploring "
                } else {
                    "Explored "
                }
            }
        }
    }

    /// 返回连续读取去重合并后的总次数后缀（如 ` · 4 次` / ` · 4 reads`）。
    ///
    /// 参数:
    /// - `total_reads`: 原始读取工具条数
    ///
    /// 返回:
    /// - 格式化后的次数后缀
    pub fn read_group_count_suffix(self, total_reads: usize) -> String {
        match self {
            Self::Zh => format!(" · {total_reads} 次"),
            Self::Semantic => format!(" · {total_reads} reads"),
        }
    }

    /// 返回已展开连续读取组的顶部控制行文案（如 `探索 · 3 次读取` / `Explored · 3 reads`）。
    ///
    /// 参数:
    /// - `total_reads`: 分组包含的读取工具条数
    /// - `any_running`: 分组内是否存在仍在执行中的读取调用
    ///
    /// 返回:
    /// - 格式化后的分组头标题
    pub fn read_group_expanded_header(self, total_reads: usize, any_running: bool) -> String {
        match self {
            Self::Zh => format!("探索 · {total_reads} 次读取"),
            Self::Semantic => {
                let verb = if any_running { "Exploring" } else { "Explored" };
                format!("{verb} · {total_reads} reads")
            }
        }
    }

    /// 返回子代理正文卡片与状态栏前缀标签。
    ///
    /// 返回:
    /// - `"子代理"` 或 `"Subagent"`
    pub const fn subagent_label(self) -> &'static str {
        match self {
            Self::Zh => "子代理",
            Self::Semantic => "Subagent",
        }
    }

    /// 返回思考块标题动词标签（按进行中与已完成区分时态）。
    ///
    /// 参数:
    /// - `busy`: 当前思考块是否仍在流式生成中
    ///
    /// 返回:
    /// - `"思考中"` / `"思考"` 或 `"Thinking"` / `"Thought"`
    pub const fn thought_label(self, busy: bool) -> &'static str {
        match self {
            Self::Zh => {
                if busy {
                    "思考中"
                } else {
                    "思考"
                }
            }
            Self::Semantic => {
                if busy {
                    "Thinking"
                } else {
                    "Thought"
                }
            }
        }
    }

    /// 返回时间线待办卡片与侧边栏待办区标题标签。
    ///
    /// 返回:
    /// - `"待办"` 或 `"Todos"`
    pub const fn plan_title(self) -> &'static str {
        match self {
            Self::Zh => "待办",
            Self::Semantic => "Todos",
        }
    }

    /// 返回底部停靠待办条左侧计数徽标（如 `待办 2/3` / `Todos 2/3`）。
    ///
    /// 参数:
    /// - `finished`: 已完成待办条数
    /// - `total`: 待办总条数
    ///
    /// 返回:
    /// - 格式化后的待办进度徽标
    pub fn todo_bar_badge(self, finished: usize, total: usize) -> String {
        match self {
            Self::Zh => format!("待办 {finished}/{total}"),
            Self::Semantic => format!("Todos {finished}/{total}"),
        }
    }

    /// 返回底部停靠待办条右侧快捷键展开/收起提示。
    ///
    /// 参数:
    /// - `expanded`: 当前是否处于展开态
    ///
    /// 返回:
    /// - 快捷键提示文案
    pub const fn todo_bar_toggle_hint(self, expanded: bool) -> &'static str {
        match (self, expanded) {
            (Self::Zh, true) => "▴ Ctrl+T 收起",
            (Self::Zh, false) => "▸ Ctrl+T 展开",
            (Self::Semantic, true) => "▴ Ctrl+T Hide",
            (Self::Semantic, false) => "▸ Ctrl+T Show",
        }
    }

    /// 返回待办清单上方省略条数提示（统一使用纵向省略符 `⋮`）。
    ///
    /// 参数:
    /// - `count`: 上方被折叠的待办数
    /// - `compact`: 是否为窄侧边栏紧凑文案
    ///
    /// 返回:
    /// - 格式化后的省略提示行
    pub fn todo_omitted_above(self, count: usize, compact: bool) -> String {
        match self {
            Self::Zh => {
                if compact {
                    format!("  ⋮ 上方 {count} 项")
                } else {
                    format!("  ⋮ 上方还有 {count} 项")
                }
            }
            Self::Semantic => format!("  ⋮ {count} more above"),
        }
    }

    /// 返回待办清单下方省略条数提示（统一使用纵向省略符 `⋮`）。
    ///
    /// 参数:
    /// - `count`: 其余被折叠的待办数
    ///
    /// 返回:
    /// - 格式化后的省略提示行
    pub fn todo_omitted_below(self, count: usize) -> String {
        match self {
            Self::Zh => format!("  ⋮ 其余 {count} 项"),
            Self::Semantic => format!("  ⋮ {count} more"),
        }
    }

    /// 返回后台任务标题标签（供侧边栏与空闲态状态行使用）。
    ///
    /// 返回:
    /// - `"后台任务"` 或 `"Background"`
    pub const fn background_tasks_label(self) -> &'static str {
        match self {
            Self::Zh => "后台任务",
            Self::Semantic => "Background",
        }
    }

    /// 返回运行中底行紧凑后台任务前缀标签。
    ///
    /// 返回:
    /// - `"后台"` 或 `"Bg"`
    pub const fn background_short_label(self) -> &'static str {
        match self {
            Self::Zh => "后台",
            Self::Semantic => "Bg",
        }
    }

    /// 返回侧边栏超出 3 项后台任务时的省略提示。
    ///
    /// 参数:
    /// - `more`: 超出的后台任务数
    ///
    /// 返回:
    /// - 格式化后的省略提示
    pub fn background_more_label(self, more: usize) -> String {
        match self {
            Self::Zh => format!("  +{more} 项后台运行中"),
            Self::Semantic => format!("  +{more} more running"),
        }
    }

    /// 返回底部状态行在空闲或生成态的语义工作状态文案。
    ///
    /// 参数:
    /// - `state`: 抽象工作状态类别
    ///
    /// 返回:
    /// - 对应语言的简短状态标签
    pub const fn work_status_label(self, state: WorkStatusKind) -> &'static str {
        match (self, state) {
            (Self::Zh, WorkStatusKind::Thinking) => "思考中",
            (Self::Zh, WorkStatusKind::Generating) => "正在生成",
            (Self::Zh, WorkStatusKind::Waiting) => "等待响应",
            (Self::Zh, WorkStatusKind::WaitingTimer) => "等待定时触发",
            (Self::Zh, WorkStatusKind::Compacting) => "压缩上下文",
            (Self::Zh, WorkStatusKind::Editing) => "正在编辑",
            (Self::Zh, WorkStatusKind::Reading) => "正在读取",
            (Self::Zh, WorkStatusKind::Running) => "正在执行",
            (Self::Zh, WorkStatusKind::Searching) => "正在搜索",
            (Self::Zh, WorkStatusKind::Fetching) => "正在获取",
            (Self::Zh, WorkStatusKind::Working) => "正在处理",
            (Self::Semantic, WorkStatusKind::Thinking) => "Thinking",
            (Self::Semantic, WorkStatusKind::Generating) => "Generating",
            (Self::Semantic, WorkStatusKind::Waiting) => "Waiting",
            (Self::Semantic, WorkStatusKind::WaitingTimer) => "Waiting for timer",
            (Self::Semantic, WorkStatusKind::Compacting) => "Compacting",
            (Self::Semantic, WorkStatusKind::Editing) => "Editing",
            (Self::Semantic, WorkStatusKind::Reading) => "Reading",
            (Self::Semantic, WorkStatusKind::Running) => "Running",
            (Self::Semantic, WorkStatusKind::Searching) => "Searching",
            (Self::Semantic, WorkStatusKind::Fetching) => "Fetching",
            (Self::Semantic, WorkStatusKind::Working) => "Working",
        }
    }
}

/// 底部实时状态行对应的抽象工作状态类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkStatusKind {
    Thinking,
    Generating,
    Waiting,
    WaitingTimer,
    Compacting,
    Editing,
    Reading,
    Running,
    Searching,
    Fetching,
    Working,
}

/// 判断工具状态是否属于未完成/进行中态（用于语义英文选择进行时动词）。
fn is_in_progress_status(status: &str) -> bool {
    !matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "completed" | "failed" | "error" | "cancelled" | "canceled" | "done" | "succeeded"
    )
}

/// 判断编辑类工具名称是否语义偏向整文件写入/创建（展示 Writing / Wrote）。
fn is_write_tool_name(lower_name: &str) -> bool {
    lower_name.starts_with("write") || lower_name.starts_with("create")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_serializes_tool_label_styles() {
        assert_eq!(ToolLabelStyle::default(), ToolLabelStyle::Zh);
        assert_eq!(ToolLabelStyle::parse("zh"), Some(ToolLabelStyle::Zh));
        assert_eq!(ToolLabelStyle::parse("中文"), Some(ToolLabelStyle::Zh));
        assert_eq!(ToolLabelStyle::parse("en"), Some(ToolLabelStyle::Semantic));
        assert_eq!(ToolLabelStyle::parse("semantic"), Some(ToolLabelStyle::Semantic));
        assert_eq!(ToolLabelStyle::parse("语义"), Some(ToolLabelStyle::Semantic));
        assert_eq!(ToolLabelStyle::parse("unknown"), None);

        assert_eq!(serde_json::to_string(&ToolLabelStyle::Zh).unwrap(), "\"zh\"");
        assert_eq!(serde_json::to_string(&ToolLabelStyle::Semantic).unwrap(), "\"en\"");
        assert_eq!(
            serde_json::from_str::<ToolLabelStyle>("\"semantic\"").unwrap(),
            ToolLabelStyle::Semantic
        );
        assert_eq!(
            serde_json::from_str::<ToolLabelStyle>("\"chinese\"").unwrap(),
            ToolLabelStyle::Zh
        );
    }

    #[test]
    fn semantic_verbs_reflect_tool_kind_and_tense() {
        let s = ToolLabelStyle::Semantic;
        assert_eq!(s.tool_verb("execute", "run_command", "in_progress"), "Running");
        assert_eq!(s.tool_verb("execute", "run_command", "completed"), "Ran");
        assert_eq!(s.tool_verb("read", "read_file", "in_progress"), "Reading");
        assert_eq!(s.tool_verb("read", "read_file", "completed"), "Read");
        assert_eq!(s.tool_verb("edit", "edit_file", "in_progress"), "Editing");
        assert_eq!(s.tool_verb("edit", "edit_file", "completed"), "Edited");
        assert_eq!(s.tool_verb("edit", "write_file", "in_progress"), "Writing");
        assert_eq!(s.tool_verb("edit", "write_file", "completed"), "Wrote");
        assert_eq!(s.tool_verb("search", "grep_search", "completed"), "Searched");
        assert_eq!(s.tool_verb("fetch", "web_fetch", "completed"), "Fetched");
        assert_eq!(s.tool_verb("other", "ask_question", "completed"), "Asked");
        assert_eq!(s.tool_verb("other", "custom_mcp", "completed"), "custom_mcp");
        assert_eq!(s.read_group_prefix(true), "Exploring ");
        assert_eq!(s.read_group_prefix(false), "Explored ");
        assert_eq!(s.read_group_expanded_header(3, false), "Explored · 3 reads");
        assert_eq!(s.thought_label(true), "Thinking");
        assert_eq!(s.thought_label(false), "Thought");
        assert_eq!(s.plan_title(), "Todos");
        assert_eq!(s.todo_bar_badge(2, 3), "Todos 2/3");
        assert_eq!(s.todo_bar_toggle_hint(true), "▴ Ctrl+T Hide");
        assert_eq!(s.todo_bar_toggle_hint(false), "▸ Ctrl+T Show");
        assert_eq!(s.work_status_label(WorkStatusKind::Thinking), "Thinking");
        assert_eq!(s.work_status_label(WorkStatusKind::Running), "Running");
        assert_eq!(s.work_status_label(WorkStatusKind::Generating), "Generating");
        assert_eq!(ToolLabelStyle::Zh.work_status_label(WorkStatusKind::Editing), "正在编辑");
        assert_eq!(ToolLabelStyle::Zh.work_status_label(WorkStatusKind::Working), "正在处理");
    }

    #[test]
    fn switching_tool_labels_updates_thought_bottom_pulse_and_tasks_live() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use unicode_width::UnicodeWidthStr;

        use crate::acp::PlanItem;
        use crate::app::App;
        use crate::theme::{self, ThemePreset};

        fn screen_text(term: &Terminal<TestBackend>) -> String {
            let buf = term.backend().buffer();
            let mut out = String::new();
            for y in 0..buf.area.height {
                let mut x = 0u16;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    out.push_str(sym);
                    x += u16::try_from(sym.width()).unwrap_or(1).max(1);
                }
                out.push('\n');
            }
            out
        }

        theme::init(ThemePreset::CatppuccinMocha, true);
        let mut app = App::new(None, "/tmp/agy-tui".into(), None, true, false);
        app.connecting = false;
        app.busy = true;
        app.transcript.push_user("分析并推进任务".into(), Vec::new());
        app.transcript.update_plan(vec![
            PlanItem {
                content: "检查思考渲染".into(),
                status: "completed".into(),
            },
            PlanItem {
                content: "检查任务条渲染".into(),
                status: "in_progress".into(),
            },
        ]);
        // 保持一个正在流式生成的思考块在末尾，同时触发正文思考标题与底部流光「思考中 / Thinking」动效
        app.transcript.append_thought("正在排查标签状态");

        let mut term = Terminal::new(TestBackend::new(120, 32)).unwrap();

        // 1. 中文风格下应显示「思考中」「待办」（Todos 默认单行收起）
        term.draw(|f| app.render(f)).unwrap();
        let zh = screen_text(&term);
        assert!(zh.contains("思考中"), "expected zh thought/pulse:\n{zh}");
        assert!(zh.contains("待办 · 1/2"), "expected zh timeline todos card:\n{zh}");
        assert!(zh.lines().any(|l| l.contains("待办") && l.trim_end().ends_with("1/2")), "expected zh sidebar todos:\n{zh}");

        // 2. 切换 /tools en 后，思考块、底部流光动效、时间线待办卡与侧边栏同步切换为英文 Todos
        app.submit_text("/tools en".into());
        term.draw(|f| app.render(f)).unwrap();
        let en = screen_text(&term);
        assert!(en.contains("Thinking"), "expected en Thinking thought & pulse:\n{en}");
        assert!(!en.contains("思考中"), "unexpected zh 思考中 in en mode:\n{en}");
        assert!(en.contains("Todos · 1/2"), "expected en timeline todos card:\n{en}");
        assert!(en.lines().any(|l| l.contains("Todos") && l.trim_end().ends_with("1/2")), "expected en sidebar todos:\n{en}");
        assert!(!en.contains("待办"), "unexpected zh 待办 in en mode:\n{en}");

        // 2.5 手动展开底栏 Todos（Ctrl+T / /todos expand）后应显示底部 Todos 条与英文切换提示
        app.todo_bar_expanded = true;
        term.draw(|f| app.render(f)).unwrap();
        let en_exp = screen_text(&term);
        assert!(en_exp.contains("Todos 1/2"), "expected en bottom todo bar:\n{en_exp}");
        assert!(en_exp.contains("Ctrl+T Hide"), "expected en todo bar toggle hint:\n{en_exp}");

        // 3. 思考完成后应由 Thinking 切换为 Thought
        app.transcript.append_assistant("已完成排查。");
        app.busy = false;
        term.draw(|f| app.render(f)).unwrap();
        let done_en = screen_text(&term);
        assert!(done_en.contains("Thought"), "expected completed en Thought:\n{done_en}");
    }

    #[test]
    fn switching_tool_labels_command_and_picker_updates_rendered_rows_live() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use unicode_width::UnicodeWidthStr;

        use crate::app::{App, UserPrefs};
        use crate::theme::{self, ThemePreset};
        use crate::ui::overlay::PickerKind;

        fn screen_text(term: &Terminal<TestBackend>) -> String {
            let buf = term.backend().buffer();
            let mut out = String::new();
            for y in 0..buf.area.height {
                let mut x = 0u16;
                while x < buf.area.width {
                    let sym = buf[(x, y)].symbol();
                    out.push_str(sym);
                    x += u16::try_from(sym.width()).unwrap_or(1).max(1);
                }
                out.push('\n');
            }
            out
        }

        theme::init(ThemePreset::CatppuccinMocha, true);
        let mut app = App::new(None, "/tmp/agy-tui".into(), None, false, false);
        app.connecting = false;
        app.transcript.push_user("检查并修复代码".into(), Vec::new());

        // 1. 构造连续读取组、命令执行与编辑工具
        for (cid, path) in [("r1", "src/a.rs"), ("r2", "src/b.rs")] {
            app.transcript.upsert_tool(
                cid.into(),
                Some("read_file".into()),
                Some(path.into()),
                Some("read".into()),
                Some("completed".into()),
                Some(serde_json::json!({ "Path": path })),
                Some("1: fn demo() {}".into()),
                Vec::new(),
            );
        }
        app.transcript.upsert_tool(
            "c_run".into(),
            Some("run_command".into()),
            Some("cargo test".into()),
            Some("execute".into()),
            Some("completed".into()),
            Some(serde_json::json!({ "CommandLine": "cargo test" })),
            Some("ok".into()),
            Vec::new(),
        );
        app.transcript.upsert_tool(
            "c_edit".into(),
            Some("edit_file".into()),
            Some("src/a.rs".into()),
            Some("edit".into()),
            Some("completed".into()),
            None,
            None,
            Vec::new(),
        );

        let mut term = Terminal::new(TestBackend::new(90, 26)).unwrap();

        // 2. 默认中文风格渲染
        term.draw(|f| app.render(f)).unwrap();
        let zh = screen_text(&term);
        assert!(zh.contains("探索 a.rs b.rs ▸"), "expected zh explore group:\n{zh}");
        assert!(zh.contains("执行 · $ cargo test"), "expected zh execute row:\n{zh}");
        assert!(zh.contains("编辑 · src/a.rs"), "expected zh edit row:\n{zh}");

        // 3. 通过 /tools en 实时切换为语义英文风格
        app.submit_text("/tools en".into());
        assert_eq!(app.tool_labels, ToolLabelStyle::Semantic);
        term.draw(|f| app.render(f)).unwrap();
        let en = screen_text(&term);
        assert!(en.contains("Explored a.rs b.rs ▸"), "expected en explored group:\n{en}");
        assert!(en.contains("Ran · $ cargo test"), "expected en ran row:\n{en}");
        assert!(en.contains("Edited · src/a.rs"), "expected en edited row:\n{en}");

        // 4. 通过无参 /tools 打开选择器并回车切回中文
        app.submit_text("/tools".into());
        assert!(app.picker.as_ref().is_some_and(|p| p.kind == PickerKind::ToolLabels));
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.picker.is_none());
        assert_eq!(app.tool_labels, ToolLabelStyle::Zh);

        // 5. 旧版缺少 tool_labels 字段的 prefs.json 反序列化应平滑回退默认值 Zh
        let legacy: UserPrefs = serde_json::from_str(r#"{"theme":"nord"}"#).unwrap();
        assert_eq!(legacy.tool_labels, ToolLabelStyle::Zh);
        let semantic: UserPrefs =
            serde_json::from_str(r#"{"theme":"nord","tool_labels":"en"}"#).unwrap();
        assert_eq!(semantic.tool_labels, ToolLabelStyle::Semantic);
    }
}
