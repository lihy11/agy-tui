//! ACP v1 报文解析：配置选项、会话流式更新、工具 Diff/输出提取与跨平台路径解码。

use serde_json::Value;

use super::tool_images::{extract_content_images, extract_tool_images};
use super::tool_norm::{extract_locations, extract_raw_tool_name, normalize_tool_call};
use super::types::{
    ConfigChoice, ConfigOption, PlanItem, QuotaBucket, SessionUpdate, SlashCommandInfo, ToolDiff,
};

pub(super) fn parse_config_options(val: &Value) -> Vec<ConfigOption> {
    val.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|c| {
                    let id = c["id"].as_str()?.to_string();
                    let name = c["name"].as_str().unwrap_or(&id).to_string();
                    let category = c["category"].as_str().unwrap_or("").to_string();
                    let current_value = c["currentValue"].as_str().unwrap_or("").to_string();
                    let options = c["options"]
                        .as_array()
                        .map(|opts| {
                            opts.iter()
                                .filter_map(|o| {
                                    Some(ConfigChoice {
                                        value: o["value"].as_str()?.to_string(),
                                        name: o["name"].as_str().unwrap_or("").to_string(),
                                        description: o["description"]
                                            .as_str()
                                            .unwrap_or("")
                                            .to_string(),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(ConfigOption {
                        id,
                        name,
                        category,
                        current_value,
                        options,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn parse_session_update(u: &Value) -> Option<SessionUpdate> {
    let kind = u["sessionUpdate"].as_str()?;
    match kind {
        "user_message_chunk" => {
            let content = &u["content"];
            let images = extract_content_images(content);
            let text = extract_user_chunk_text(content, !images.is_empty());
            Some(SessionUpdate::UserMessageChunk { text, images })
        }
        "agent_message_chunk" => Some(SessionUpdate::AgentMessageChunk(extract_text(&u["content"]))),
        "agent_thought_chunk" => Some(SessionUpdate::AgentThoughtChunk(extract_text(&u["content"]))),
        "tool_call" => {
            let raw_input = u.get("rawInput").or_else(|| u.get("args")).cloned();
            let locations = extract_locations(u);
            let diffs = extract_tool_diffs(u, &locations);
            let raw_name = extract_raw_tool_name(u);
            let is_mcp_meta = u
                .pointer("/_meta/is_mcp_tool_call")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let norm = normalize_tool_call(
                raw_name.as_deref(),
                u["kind"].as_str(),
                u["title"].as_str(),
                raw_input.as_ref(),
                &locations,
                &diffs,
                is_mcp_meta,
            );
            Some(SessionUpdate::ToolCall {
                call_id: u["toolCallId"].as_str().unwrap_or("").to_string(),
                name: norm.name,
                title: norm.title,
                kind: norm.kind,
                status: u["status"].as_str().unwrap_or("in_progress").to_string(),
                raw_input,
                output: extract_tool_output(u),
                diffs,
                images: extract_tool_images(u),
            })
        }
        "tool_call_update" => {
            let call_id = u["toolCallId"].as_str().unwrap_or("").to_string();
            let raw_input = u.get("rawInput").or_else(|| u.get("args")).cloned();
            let locations = extract_locations(u);
            let diffs = extract_tool_diffs(u, &locations);
            let raw_name = extract_raw_tool_name(u);
            let is_mcp_meta = u
                .pointer("/_meta/is_mcp_tool_call")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let status = u["status"].as_str().map(String::from);
            let output = extract_tool_output(u);
            let images = extract_tool_images(u);

            // 1. 识别 Codex / Claude 独立的流式终端或 MCP 输出增量帧
            if let Some(delta) = extract_meta_output_delta(u)
                && status.is_none()
                && output.is_none()
                && diffs.is_empty()
                && images.is_empty()
                && raw_input.is_none()
                && u["title"].as_str().is_none()
                && u["kind"].as_str().is_none()
            {
                return Some(SessionUpdate::ToolCallOutputDelta {
                    call_id,
                    chunk: delta,
                });
            }

            let has_identity = raw_name.is_some()
                || u["kind"].as_str().is_some()
                || u["title"].as_str().is_some()
                || !locations.is_empty()
                || !diffs.is_empty()
                || is_mcp_meta;
            let (name, title, kind) = if has_identity {
                let norm = normalize_tool_call(
                    raw_name.as_deref(),
                    u["kind"].as_str(),
                    u["title"].as_str(),
                    raw_input.as_ref(),
                    &locations,
                    &diffs,
                    is_mcp_meta,
                );
                (
                    (raw_name.is_some() || is_mcp_meta).then_some(norm.name),
                    (u["title"].as_str().is_some() || !locations.is_empty() || !diffs.is_empty())
                        .then_some(norm.title),
                    (u["kind"].as_str().is_some()
                        || raw_name.is_some()
                        || is_mcp_meta
                        || !diffs.is_empty())
                    .then_some(norm.kind),
                )
            } else {
                (None, None, None)
            };
            Some(SessionUpdate::ToolCallUpdate {
                call_id,
                name,
                title,
                kind,
                status,
                raw_input,
                output: output.or_else(|| extract_meta_output_delta(u)),
                diffs,
                images,
            })
        }
        "terminal_output_chunk" => {
            let call_id = u["toolCallId"].as_str().unwrap_or("").to_string();
            let chunk = u["data"]
                .as_str()
                .or_else(|| u["text"].as_str())
                .unwrap_or("")
                .to_string();
            if call_id.is_empty() || chunk.is_empty() {
                None
            } else {
                Some(SessionUpdate::ToolCallOutputDelta { call_id, chunk })
            }
        }
        "plan" => {
            let entries = u["entries"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|e| {
                            let content = e["content"]
                                .as_str()
                                .or_else(|| e["title"].as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())?;
                            let raw_status = e["status"].as_str().unwrap_or("pending");
                            Some(PlanItem {
                                content: content.to_string(),
                                status: crate::todo::normalize_status(raw_status).to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(SessionUpdate::Plan(entries))
        }
        "available_commands_update" => {
            let cmds = u["availableCommands"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| {
                            Some(SlashCommandInfo {
                                name: c["name"].as_str()?.to_string(),
                                description: c["description"].as_str().unwrap_or("").to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(SessionUpdate::AvailableCommands(cmds))
        }
        "config_option_update" => {
            Some(SessionUpdate::ConfigOptions(parse_config_options(&u["configOptions"])))
        }
        "current_mode_update" => u["currentModeId"]
            .as_str()
            .map(|m| SessionUpdate::CurrentMode(m.to_string())),
        "session_info_update" => u["title"]
            .as_str()
            .map(|t| SessionUpdate::SessionTitle(t.to_string())),
        "usage_update" => Some(SessionUpdate::Usage {
            used: u["used"].as_u64().unwrap_or(0),
            size: u["size"].as_u64().unwrap_or(0),
        }),
        _ => None,
    }
}

/// 提取 `user_message_chunk` 正文；若已有可预览图像块，则不额外插入无数据的 `[图片]` 占位文字。
fn extract_user_chunk_text(content: &Value, has_images: bool) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if content["type"].as_str() == Some("image") {
        return if has_images {
            String::new()
        } else {
            "[图片]".to_string()
        };
    }
    if let Some(s) = content["text"].as_str() {
        return s.to_string();
    }
    if let Some(arr) = content.as_array() {
        return arr
            .iter()
            .filter_map(|item| {
                if item["type"].as_str() == Some("image") {
                    (!has_images).then_some("[图片]")
                } else {
                    item["text"].as_str()
                }
            })
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

fn extract_text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if content["type"].as_str() == Some("image") {
        return "[图片]".to_string();
    }
    if let Some(s) = content["text"].as_str() {
        return s.to_string();
    }
    if let Some(arr) = content.as_array() {
        return arr
            .iter()
            .filter_map(|item| {
                if item["type"].as_str() == Some("image") {
                    Some("[图片]")
                } else {
                    item["text"].as_str()
                }
            })
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

fn extract_tool_diffs(u: &Value, locations: &[String]) -> Vec<ToolDiff> {
    let mut out = Vec::new();
    // 1. 优先提取标准 ACP `content` 中的 `diff` 块
    if let Some(arr) = u["content"].as_array() {
        for item in arr {
            if item["type"].as_str() == Some("diff") {
                let raw_path = item["path"].as_str().unwrap_or("");
                let path = decode_acp_cwd(raw_path);
                let old_text = item["oldText"]
                    .as_str()
                    .or_else(|| item["old_text"].as_str())
                    .unwrap_or("")
                    .to_string();
                let new_text = item["newText"]
                    .as_str()
                    .or_else(|| item["new_text"].as_str())
                    .unwrap_or("")
                    .to_string();
                if !old_text.is_empty() || !new_text.is_empty() {
                    out.push(ToolDiff {
                        path,
                        old_text,
                        new_text,
                    });
                }
            }
        }
    }
    // 2. 若 content 中尚未提供 diff（如编辑进行中或 Claude/agy 仅在 rawInput 给出参数），从 rawInput 兜底构造
    if out.is_empty()
        && let Some(inp) = u.get("rawInput").or_else(|| u.get("args"))
    {
        let path = inp["Path"]
            .as_str()
            .or_else(|| inp["path"].as_str())
            .or_else(|| inp["file_path"].as_str())
            .or_else(|| inp["filePath"].as_str())
            .or_else(|| inp["target_file"].as_str())
            .or_else(|| inp["notebook_path"].as_str())
            .map(decode_acp_cwd)
            .or_else(|| locations.first().cloned())
            .unwrap_or_default();

        // 2a. 兼容 Claude `MultiEdit` 的 `edits` 数组
        if let Some(edits) = inp["edits"].as_array() {
            for edit in edits {
                let old = edit["old_string"]
                    .as_str()
                    .or_else(|| edit["old_str"].as_str())
                    .or_else(|| edit["Target"].as_str());
                let new = edit["new_string"]
                    .as_str()
                    .or_else(|| edit["new_str"].as_str())
                    .or_else(|| edit["Replacement"].as_str());
                if let (Some(o), Some(n)) = (old, new) {
                    out.push(ToolDiff {
                        path: path.clone(),
                        old_text: o.to_string(),
                        new_text: n.to_string(),
                    });
                }
            }
        }
        // 2b. 兼容单次替换（agy `Target`/`Replacement`、Claude `old_string`/`new_string`、`old_str`/`new_str`）
        if out.is_empty()
            && let (Some(old), Some(new)) = (
                inp["Target"]
                    .as_str()
                    .or_else(|| inp["old_string"].as_str())
                    .or_else(|| inp["old_str"].as_str()),
                inp["Replacement"]
                    .as_str()
                    .or_else(|| inp["new_string"].as_str())
                    .or_else(|| inp["new_str"].as_str()),
            )
        {
            out.push(ToolDiff {
                path,
                old_text: old.to_string(),
                new_text: new.to_string(),
            });
        } else if out.is_empty()
            && (u["kind"].as_str() == Some("edit")
                || inp.get("file_path").is_some()
                || inp.get("Path").is_some())
            && let Some(content) = inp["Content"].as_str().or_else(|| inp["content"].as_str())
        {
            out.push(ToolDiff {
                path,
                old_text: String::new(),
                new_text: content.to_string(),
            });
        }
    }
    out
}

/// 从 ACP `_meta` 中提取 Codex / Claude 的流式终端或 MCP 增量输出。
fn extract_meta_output_delta(u: &Value) -> Option<String> {
    let meta = u.get("_meta")?;
    for path in [
        "/terminal_output_delta/data",
        "/terminal_output_delta/text",
        "/terminal_output_delta",
        "/terminal_output/data",
        "/terminal_output/output",
        "/terminal_output/text",
        "/terminal_output",
        "/mcp_output_delta/text",
        "/mcp_output_delta/data",
        "/mcp_output_delta",
    ] {
        if let Some(s) = meta.pointer(path).and_then(Value::as_str)
            && !s.is_empty()
        {
            return Some(s.to_string());
        }
    }
    None
}

fn extract_tool_output(u: &Value) -> Option<String> {
    // 1. 优先提取标准 ACP `content` 中的文本内容块
    if let Some(arr) = u["content"].as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if item["type"].as_str() == Some("diff") {
                // diff 已由 extract_tool_diffs 结构化渲染，不再输出占位文本
                continue;
            }
            if let Some(t) = item["content"]["text"].as_str() {
                parts.push(t.to_string());
            } else if let Some(t) = item["text"].as_str() {
                parts.push(t.to_string());
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    // 2. 提取 `rawOutput`（兼容纯字符串、Claude 内容块数组与 Codex MCP `{ result, error }` 结构）
    if let Some(raw) = u.get("rawOutput")
        && let Some(extracted) = extract_raw_output_value(raw)
    {
        return Some(extracted);
    }
    None
}

fn extract_raw_output_value(raw: &Value) -> Option<String> {
    if let Some(s) = raw.as_str() {
        return (!s.is_empty()).then(|| s.to_string());
    }
    if let Some(arr) = raw.as_array() {
        let text_parts: Vec<&str> = arr
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| item["text"].as_str())
                    .or_else(|| item["content"]["text"].as_str())
            })
            .filter(|s| !s.is_empty())
            .collect();
        if !text_parts.is_empty() {
            return Some(text_parts.join("\n"));
        }
    }
    if let Some(s) = raw["output"]
        .as_str()
        .or_else(|| raw["aggregatedOutput"].as_str())
        .or_else(|| raw["content"].as_str())
        .or_else(|| raw["text"].as_str())
    {
        return (!s.is_empty()).then(|| s.to_string());
    }
    // 兼容 Codex MCP 输出 `{ result: ..., error: { message: ... } }`
    if let Some(err_msg) = raw.pointer("/error/message").and_then(Value::as_str)
        && !err_msg.trim().is_empty()
    {
        return Some(format!("error: {err_msg}"));
    }
    if let Some(res) = raw.get("result")
        && !res.is_null()
        && let Some(text) = extract_raw_output_value(res)
    {
        return Some(text);
    }
    if let Some(content) = raw.get("content")
        && content.is_array()
        && let Some(text) = extract_raw_output_value(content)
    {
        return Some(text);
    }
    if raw.as_object().is_some_and(|m| m.is_empty()) || raw.is_null() {
        return None;
    }
    Some(serde_json::to_string_pretty(raw).unwrap_or_default())
}

pub(super) fn extract_timestamp_field(s: &Value) -> String {
    for key in [
        "updatedAt",
        "updated_at",
        "lastUpdatedAt",
        "modifiedAt",
        "createdAt",
        "created_at",
        "timestamp",
    ] {
        if let Some(v) = s.get(key) {
            if let Some(str_val) = v.as_str() {
                let trimmed = str_val.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            } else if let Some(num) = v.as_i64() {
                if num > 0 {
                    return num.to_string();
                }
            } else if let Some(num) = v.as_u64()
                && num > 0 {
                    return num.to_string();
                }
        }
    }
    String::new()
}

/// 将 `agy acp` 在 Windows 下返回的 `/D:/work/11%E6%9C%88/...` 解码成干净路径 `D:\work\11月\...`。
pub fn decode_acp_cwd(raw: &str) -> String {
    let decoded = percent_decode(raw);
    let stripped = if decoded.len() >= 3
        && decoded.starts_with('/')
        && decoded.as_bytes()[2] == b':'
    {
        &decoded[1..]
    } else {
        decoded.as_str()
    };
    #[cfg(windows)]
    {
        stripped.replace('/', "\\")
    }
    #[cfg(not(windows))]
    {
        stripped.to_string()
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 解析 `agy usage --json`（或纯文本 TSV 回退）输出的账号配额桶列表。
///
/// 参数:
/// - `raw`: `agy usage --json` 标准输出文本
///
/// 返回:
/// - 解析成功且包含至少一个配额桶时返回 `Ok(Vec<QuotaBucket>)`，否则返回可读错误信息
pub fn parse_agy_usage_output(raw: &str) -> Result<Vec<QuotaBucket>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("agy usage 返回空输出".into());
    }

    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(err_msg) = val
            .get("error")
            .and_then(|e| e.as_str().or_else(|| e["message"].as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Err(err_msg.to_string());
        }

        let mut buckets = Vec::new();
        if let Some(groups) = val.pointer("/command/data/groups").and_then(Value::as_array) {
            for group in groups {
                let group_name = group["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Models")
                    .to_string();
                let Some(arr) = group["buckets"].as_array() else {
                    continue;
                };
                for item in arr {
                    let id = item["id"].as_str().unwrap_or("").trim().to_string();
                    let bucket_name = item["name"]
                        .as_str()
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let window = item["window"].as_str().unwrap_or("").trim().to_string();
                    let frac = item["remaining_fraction"]
                        .as_f64()
                        .or_else(|| item["remainingFraction"].as_f64())
                        .unwrap_or(0.0);
                    let remaining_pct = (frac.clamp(0.0, 1.0) * 100.0).round() as u8;
                    let reset_time = item["reset_time"]
                        .as_str()
                        .or_else(|| item["resetTime"].as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let description = item["description"]
                        .as_str()
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    buckets.push(QuotaBucket {
                        id,
                        group_name: group_name.clone(),
                        bucket_name,
                        window,
                        remaining_pct,
                        reset_time,
                        description,
                    });
                }
            }
        }
        if !buckets.is_empty() {
            return Ok(buckets);
        }

        if let Some(resp_text) = val["response"].as_str() {
            let fallback = parse_agy_usage_tsv(resp_text);
            if !fallback.is_empty() {
                return Ok(fallback);
            }
        }
    }

    let tsv = parse_agy_usage_tsv(trimmed);
    if !tsv.is_empty() {
        return Ok(tsv);
    }
    Err("未能解析 agy usage 配额数据".into())
}

fn parse_agy_usage_tsv(raw: &str) -> Vec<QuotaBucket> {
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
        if cols.len() < 3 {
            continue;
        }
        let group_name = cols[0];
        let bucket_name = cols[1];
        let Some(pct_str) = cols[2].strip_suffix('%') else {
            continue;
        };
        let Ok(pct) = pct_str.trim().parse::<u8>() else {
            continue;
        };
        let reset_time = cols.get(3).copied().unwrap_or("").to_string();
        let lower_name = bucket_name.to_ascii_lowercase();
        let window = if lower_name.contains("five hour") || lower_name.contains("5-hour") {
            "5h"
        } else if lower_name.contains("weekly") {
            "weekly"
        } else {
            ""
        };
        out.push(QuotaBucket {
            id: format!("tsv-{idx}"),
            group_name: group_name.to_string(),
            bucket_name: bucket_name.to_string(),
            window: window.to_string(),
            remaining_pct: pct.min(100),
            reset_time,
            description: String::new(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{SessionUpdate, decode_acp_cwd, parse_agy_usage_output, parse_session_update};

    #[test]
    fn decodes_percent_encoded_windows_acp_cwd() {
        let raw = "/D:/work/11%E6%9C%88/11.23-DEPLOYC-18352-%E6%97%A0%E9%99%90";
        let got = decode_acp_cwd(raw);
        #[cfg(windows)]
        assert_eq!(got, r"D:\work\11月\11.23-DEPLOYC-18352-无限");
        #[cfg(not(windows))]
        assert_eq!(got, "D:/work/11月/11.23-DEPLOYC-18352-无限");
    }

    #[test]
    fn parses_claude_and_codex_tool_calls_diffs_outputs_and_deltas() {
        // 1. Claude Edit 未返回 content diff 时从 old_string / new_string 与 file_path 还原 Diff
        let claude_edit = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "toolu_edit_1",
            "title": "Edit /repo/src/app.rs",
            "kind": "edit",
            "status": "pending",
            "rawInput": {
                "file_path": "/repo/src/app.rs",
                "old_string": "let a = 1;",
                "new_string": "let a = 2;"
            },
            "_meta": { "claudeCode": { "toolName": "mcp__acp__Edit" } }
        });
        match parse_session_update(&claude_edit) {
            Some(SessionUpdate::ToolCall {
                name,
                title,
                kind,
                diffs,
                ..
            }) => {
                assert_eq!(name, "edit_file");
                assert_eq!(kind, "edit");
                assert_eq!(title, "/repo/src/app.rs");
                assert_eq!(diffs.len(), 1);
                assert_eq!(diffs[0].old_text, "let a = 1;");
                assert_eq!(diffs[0].new_text, "let a = 2;");
            }
            other => panic!("expected ToolCall, got {other:?}"),
        }

        // 2. Claude rawOutput 为内容块数组时提取纯文本，不泄露原始 JSON
        let claude_result = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "toolu_edit_1",
            "status": "completed",
            "rawOutput": [
                { "type": "text", "text": "File updated successfully." }
            ]
        });
        match parse_session_update(&claude_result) {
            Some(SessionUpdate::ToolCallUpdate {
                name,
                title,
                kind,
                output,
                ..
            }) => {
                assert!(name.is_none());
                assert!(title.is_none());
                assert!(kind.is_none());
                assert_eq!(output.as_deref(), Some("File updated successfully."));
            }
            other => panic!("expected ToolCallUpdate, got {other:?}"),
        }

        // 3. Codex 独立 `_meta.terminal_output_delta` 帧解析为增量输出
        let codex_delta = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_cmd_1",
            "_meta": {
                "terminal_output_delta": { "data": "running 12 tests\n" }
            }
        });
        match parse_session_update(&codex_delta) {
            Some(SessionUpdate::ToolCallOutputDelta { call_id, chunk }) => {
                assert_eq!(call_id, "call_cmd_1");
                assert_eq!(chunk, "running 12 tests\n");
            }
            other => panic!("expected ToolCallOutputDelta, got {other:?}"),
        }
    }

    #[test]
    fn parses_agy_usage_json_and_tsv_fallback() {
        let raw_json = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.9347,
                                    "reset_time": "2026-12-23T02:59:03Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.8231,
                                    "reset_time": "2026-12-16T14:40:58Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 1.0
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;
        let buckets = parse_agy_usage_output(raw_json).expect("parse agy usage json");
        assert_eq!(buckets.len(), 3);
        assert_eq!(buckets[0].group_name, "Gemini Models");
        assert_eq!(buckets[0].window_label(), "周限额");
        assert_eq!(buckets[0].remaining_pct, 93);
        assert_eq!(buckets[1].window_label(), "5小时限额");
        assert_eq!(buckets[1].remaining_pct, 82);
        assert_eq!(buckets[2].group_name, "Claude and GPT models");
        assert_eq!(buckets[2].remaining_pct, 100);

        let raw_tsv = "Gemini Models\tWeekly Limit Remaining\t91%\t2026-12-23T02:59:03Z\nClaude and GPT models\tFive Hour Limit Remaining\t100%\t\n";
        let tsv_buckets = parse_agy_usage_output(raw_tsv).expect("parse agy usage tsv");
        assert_eq!(tsv_buckets.len(), 2);
        assert_eq!(tsv_buckets[0].remaining_pct, 91);
        assert_eq!(tsv_buckets[0].window_label(), "周限额");
        assert_eq!(tsv_buckets[1].remaining_pct, 100);
        assert_eq!(tsv_buckets[1].window_label(), "5小时限额");
    }
}

