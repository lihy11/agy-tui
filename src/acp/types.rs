//! ACP v1 协议数据结构（兼容 `agy acp` 与标准 Agent Client Protocol v1）。
#![allow(dead_code)]

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub session_id: String,
    pub cwd: String,
    pub title: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct SlashCommandInfo {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct ConfigChoice {
    pub value: String,
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    pub category: String,
    pub current_value: String,
    pub options: Vec<ConfigChoice>,
}

#[derive(Debug, Clone)]
pub struct ModeInfo {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone)]
pub struct PermissionRequest {
    pub rpc_id: Value,
    pub session_id: String,
    pub tool_call_id: String,
    pub title: String,
    pub kind: String,
    pub raw_input: Option<Value>,
    pub options: Vec<PermissionOption>,
}

/// Elicitation 表单单选/多选候选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElicitationOption {
    pub value: String,
    pub label: String,
    pub description: String,
}

/// Elicitation 表单字段类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElicitationFieldKind {
    SingleSelect(Vec<ElicitationOption>),
    MultiSelect {
        options: Vec<ElicitationOption>,
        min_items: Option<usize>,
        max_items: Option<usize>,
    },
    Text {
        default: String,
    },
    Boolean {
        default: bool,
    },
    Number {
        integer: bool,
        default: String,
    },
}

/// 解析后的单个 Elicitation 提问/表单字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElicitationField {
    pub key: String,
    pub title: String,
    pub description: String,
    pub required: bool,
    pub kind: ElicitationFieldKind,
    /// `agy` 为带选项问题伴随生成的自由补充字段名（如 `q0_other`）。
    pub other_key: Option<String>,
    pub other_title: String,
}

/// 服务端发起的 `elicitation/create` 提问/表单交互请求。
#[derive(Debug, Clone)]
pub struct ElicitationRequest {
    pub rpc_id: Value,
    pub session_id: String,
    pub elicitation_id: String,
    pub mode: String,
    pub message: String,
    pub url: Option<String>,
    pub fields: Vec<ElicitationField>,
}

#[derive(Debug, Clone, Default)]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_read_tokens: u64,
    pub thought_tokens: u64,
    pub total_tokens: u64,
}

/// 单个模型组的账号配额余量桶（解析自 `agy usage --json`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaBucket {
    pub id: String,
    pub group_name: String,
    pub bucket_name: String,
    pub window: String,
    pub remaining_pct: u8,
    pub reset_time: String,
    pub description: String,
}

impl QuotaBucket {
    /// 返回配额时间窗口的中文简短标签（如 `5小时限额`、`周限额`）。
    pub fn window_label(&self) -> &str {
        let win = self.window.trim().to_ascii_lowercase();
        let name = self.bucket_name.to_ascii_lowercase();
        if win == "5h" || name.contains("five hour") || name.contains("5-hour") {
            "5小时限额"
        } else if win == "weekly" || name.contains("weekly") {
            "周限额"
        } else if win == "daily" || name.contains("daily") {
            "日限额"
        } else if !self.bucket_name.trim().is_empty() {
            self.bucket_name.trim()
        } else {
            "限额"
        }
    }

    /// 返回 10 格宽度的可视化进度条字符串（如 `▰▰▰▰▰▰▰▰▱▱`）。
    pub fn progress_bar(&self) -> String {
        const WIDTH: usize = 10;
        let pct = self.remaining_pct.min(100);
        let raw_filled = ((f64::from(pct) / 100.0) * WIDTH as f64).round() as usize;
        let filled = if pct > 0 { raw_filled.max(1) } else { 0 }.min(WIDTH);
        let empty = WIDTH.saturating_sub(filled);
        format!("{}{}", "▰".repeat(filled), "▱".repeat(empty))
    }

    /// 返回紧凑的重置时间说明（将 RFC3339 转为本地 `MM-DD HH:MM` 重置时间）。
    pub fn compact_reset_label(&self) -> String {
        let trimmed = self.reset_time.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
            let local = dt.with_timezone(&chrono::Local);
            return format!("重置 {}", local.format("%m-%d %H:%M"));
        }
        format!("重置 {trimmed}")
    }
}

#[derive(Debug, Clone)]
pub struct PlanItem {
    pub content: String,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct ToolDiff {
    pub path: String,
    pub old_text: String,
    pub new_text: String,
}

/// 工具调用产出的图片附件（支持本地文件路径与 ACP 内联 Base64 图像块）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolImage {
    pub path: Option<String>,
    pub mime_type: Option<String>,
    pub base64_data: Option<String>,
}

#[derive(Debug, Clone)]
pub enum SessionUpdate {
    UserMessageChunk {
        text: String,
        images: Vec<ToolImage>,
    },
    AgentMessageChunk(String),
    AgentThoughtChunk(String),
    ToolCall {
        call_id: String,
        name: String,
        title: String,
        kind: String,
        status: String,
        raw_input: Option<Value>,
        output: Option<String>,
        diffs: Vec<ToolDiff>,
        images: Vec<ToolImage>,
    },
    ToolCallUpdate {
        call_id: String,
        name: Option<String>,
        title: Option<String>,
        kind: Option<String>,
        status: Option<String>,
        raw_input: Option<Value>,
        output: Option<String>,
        diffs: Vec<ToolDiff>,
        images: Vec<ToolImage>,
    },
    /// 工具流式输出增量片段（兼容 Codex `_meta.terminal_output_delta` / `_meta.mcp_output_delta` 与 Claude `_meta.terminal_output`）
    ToolCallOutputDelta {
        call_id: String,
        chunk: String,
    },
    Plan(Vec<PlanItem>),
    AvailableCommands(Vec<SlashCommandInfo>),
    ConfigOptions(Vec<ConfigOption>),
    CurrentMode(String),
    SessionTitle(String),
    Usage {
        used: u64,
        size: u64,
    },
}

#[derive(Debug, Clone)]
pub struct ImagePayload {
    pub mime_type: String,
    pub base64_data: String,
}

#[derive(Debug)]
pub enum AcpCommand {
    NewSession {
        cwd: String,
    },
    LoadSession {
        session_id: String,
        cwd: String,
    },
    ListSessions {
        cwd: Option<String>,
    },
    Prompt {
        prompt_id: u64,
        session_id: String,
        text: String,
        images: Vec<ImagePayload>,
    },
    Cancel {
        session_id: String,
    },
    SetConfigOption {
        session_id: String,
        config_id: String,
        value: String,
    },
    SetMode {
        session_id: String,
        mode_id: String,
    },
    AnswerPermission {
        rpc_id: Value,
        option_id: Option<String>,
    },
    AnswerElicitation {
        rpc_id: Value,
        action: String,
        content: Option<Value>,
    },
    FetchQuotaUsage,
    Shutdown,
}

#[derive(Debug)]
pub enum AcpEvent {
    Initialized {
        agent_name: String,
        agent_version: String,
    },
    SessionReady {
        session_id: String,
        config_options: Vec<ConfigOption>,
        modes: Vec<ModeInfo>,
        current_mode: Option<String>,
        current_model_name: Option<String>,
        tier: Option<String>,
        is_load: bool,
    },
    SessionsListed(Vec<SessionSummary>),
    Update {
        session_id: String,
        update: SessionUpdate,
    },
    PermissionRequested(PermissionRequest),
    ElicitationRequested(ElicitationRequest),
    PromptFinished {
        prompt_id: u64,
        stop_reason: String,
        usage: Option<TurnUsage>,
    },
    PromptRejected {
        prompt_id: u64,
        message: String,
    },
    ConfigUpdated(Vec<ConfigOption>),
    QuotaUsageUpdated(Result<Vec<QuotaBucket>, String>),
    UpdateAvailable {
        latest_version: String,
    },
    Error(String),
    Disconnected(String),
}
