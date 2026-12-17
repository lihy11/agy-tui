# agy-tui

[![CI](https://github.com/jswysnemc/agy-tui/actions/workflows/ci.yml/badge.svg)](https://github.com/jswysnemc/agy-tui/actions/workflows/ci.yml)
[![Release](https://github.com/jswysnemc/agy-tui/actions/workflows/release.yml/badge.svg)](https://github.com/jswysnemc/agy-tui/releases)

`agy-tui` 是面向 **Antigravity CLI（`agy`）** 打造的纯 Rust 轻量终端界面客户端，基于标准 **ACP v1（[Agent Client Protocol](https://agentclientprotocol.com)）** 构建。默认零配置直连 `agy acp`，支持多会话并行、跨 ACP 异构 Worker 编排、微信远程桥接以及终端富媒体排版渲染，并兼容其他基于 `stdio` 的标准 ACP v1 后端。

> 视觉体系参考 [LiteMiyu](https://github.com/miyu-agent/litemiyu)，交互形态借鉴 [sai](https://github.com/jswysnemc/sai)。

---

## 目录

- [核心能力](#核心能力)
- [安装与快速开始](#安装与快速开始)
- [CLI 参数与子命令](#cli-参数与子命令)
- [TUI 快捷键与内置命令](#tui-快捷键与内置命令)
- [多 ACP 异构 Worker 编排](#多-acp-异构-worker-编排)
- [微信双向桥接](#微信双向桥接)
- [主题系统与自定义配色](#主题系统与自定义配色)
- [第三方 ACP v1 后端兼容](#第三方-acp-v1-后端兼容)
- [配置与数据路径](#配置与数据路径)
- [更新日志与开源许可](#更新日志与开源许可)

---

## 核心能力

| 能力域 | 核心特性 |
| --- | --- |
| **Agy 深度适配与多会话并行** | 零配置直连 `agy acp` 并复用本地凭据；支持多会话后台并行运行、侧边栏毫秒级热切换与实时状态徽标；集成模型、持久化思考等级、执行模式切换与紧凑上下文/缓存统计。 |
| **多 ACP 异构 Worker 编排** | 提供 `agy-tui worker` 子命令与独立 ACP 后端池，支持派发 `agy` / `codex` / `claude` 或自定义 ACP Worker，涵盖角色模板、Fan-in 聚合等待、Git Worktree 隔离与合并、权限/路径/超时护栏以及侧栏总览与 `Alt+1..9` 快捷切入。 |
| **微信双向桥接与远程操控** | 多实例共享后台守护进程，具备长轮询自愈与心跳重连能力，支持终端二维码扫码登录、多实例定向路由、权限与提问表单远程审批、纯文本配置菜单以及图文/视频/文件双向传输。 |
| **终端富媒体与专业排版** | 支持 Box-drawing 自适应表格、Unicode/光栅化 Mermaid 图表、LaTeX 公式、独立 SVG 与终端内联图片预览（Kitty / iTerm2 / Sixel / 半块字符回退）、20+ 语言语法高亮、词级 Diff 折叠、长用户消息折叠以及完整折行展开的交互式问答卡片。 |
| **跨后端语义归一化** | 统一归一化 Codex ACP 与 Claude ACP 工具名称、类别、路径、Diff 与流式输出；支持 `/tools` 切换中文标签或语义英文动词（`Ran` / `Read` / `Edited` / `Explored`）。 |
| **多平台输入与低延迟渲染** | 支持 `Shift+Enter` 换行、外部编辑器（`Ctrl+G`）、`/` `#` `@` 三触发符悬浮补全、Windows/Linux 剪贴板截图粘贴、划词自动复制与 DEC Mode 2026 同步帧刷新。 |

---

## 安装与快速开始

### 下载预编译包

前往 [GitHub Releases](https://github.com/jswysnemc/agy-tui/releases) 获取对应平台的归档包及 `SHA256SUMS.txt` 校验文件：

- Windows：`x86_64`（`.zip`）
- Linux：`x86_64`、`aarch64`（`.tar.gz`）
- macOS：`arm64`、`x86_64`（`.tar.gz`）

### 从源码构建

需要 Rust Stable 工具链：

```bash
cargo install --path .
```

### 快速启动

```bash
# 在当前目录直连 agy acp
agy-tui

# 透传后端启动参数（例如沙箱模式）
agy-tui --cmd "agy acp --sandbox"

# 指定工作区或直接恢复指定会话
agy-tui --cwd /path/to/workspace
agy-tui --resume <session-id>

# 指定主题、透明背景、工具标签风格或启用微信桥接
agy-tui --theme catppuccin-mocha --transparent
agy-tui --tool-labels en --wechat

# 离线预览表格、代码块、Diff、思考折叠与富媒体排版
agy-tui --demo
```

---

## CLI 参数与子命令

### 主程序启动参数

| 参数 | 说明 |
| --- | --- |
| `--cmd <COMMAND>` | ACP 后端启动命令，默认 `"agy acp"` |
| `--cwd <DIR>` | 会话工作目录，默认当前目录 |
| `-r, --resume <SESSION_ID>` | 启动时直接恢复指定会话 ID |
| `--theme <ID>` | 指定内置或自定义主题 ID |
| `--transparent` | 启用透明背景，继承宿主终端底色 |
| `--no-sidebar` | 启动时隐藏右侧边栏 |
| `--tool-labels <zh\|en>` | 设置工具调用与状态描述风格（中文 / 语义英文） |
| `--wechat` / `--no-wechat` | 仅在本次会话强制启用或禁用微信接入（覆盖默认配置） |
| `--demo` | 离线渲染预览模式，不启动后端进程 |

### 顶层子命令

- `agy-tui update [--check] [--force]`：自动检查 GitHub Releases 最新版本，下载当前系统/架构安装包并原地更新可执行文件。
- `agy-tui worker <spawn|send|wait|backends|merge|list|status|cancel|close>`：供运行中的 Agent 编排并行 Worker 会话。
- `agy-tui wechat <login|send-file|send-text|status|daemon>`：微信扫码登录、消息/媒体发送与守护进程管理。

---

## TUI 快捷键与内置命令

### 输入与消息调度

| 快捷键 / 命令 | 功能说明 |
| --- | --- |
| `Enter` / `Shift+Enter` (`Ctrl+J`) | 发送消息 / 输入换行（多行输入支持 `↑`/`↓` 跨行移动） |
| `Ctrl+S` / `↑`（空输入框） | 生成中立即并发插话（或发送队首） / 撤回排队消息至输入框 |
| `/queue [queue\|steer\|toggle\|send\|pop\|clear]` | 切换「排队等待」与「即时插话」模式，或管理待发队列 |
| `Ctrl+A` / `Ctrl+E` | 光标移至输入框开头 / 末尾（`Home`/`End` 移至当前行首尾） |
| `Ctrl+G`（别名 `Alt+G`） | 调用 `$VISUAL` / `$EDITOR`（Windows 默认 `notepad.exe`）编辑正文并自动回写 |
| `/` · `#` · `@` | 触发命令、Skills（`SKILL.md`）与工作区文件悬浮补全（`Tab` 补全，`Enter` 确认） |
| `Ctrl+V` / `Alt+V` / 拖拽图片 | 粘贴剪贴板截图、图片文件或路径（原子芯片支持一键删除） |
| `/image [路径]`（别名 `/img`、`/paste`） | 从剪贴板或指定本地路径附加图片 |

### 会话、导航与信息观测

| 快捷键 / 命令 | 功能说明 |
| --- | --- |
| `/resume` · `/new [目录]` · `/clear` | 检索恢复历史会话（`Tab` 切换当前目录与全部会话） / 新建并行会话（支持指定目录） |
| `/model` · `/effort` · `/mode` | 交互式切换模型、思考等级与执行模式（思考等级偏好自动持久化并在恢复会话或切换模型后自动应用） |
| `Shift+Tab` | 循环切换执行模式（`default` / `accept-edits` / `plan`） |
| `Ctrl+B` / `/sidebar` / 右上角 `[◂]` `[▸]` | 显示或隐藏右侧边栏（含项目身份、子代理、待办、上下文与用量、Worker 与最近会话）并持久化 |
| `Alt+1..9` | 一键切入右侧边栏中按优先级排序的第 1 至第 9 个 Worker 会话 |
| 右上角 `[more (N) ▾]` | 打开当前会话全部用户消息跳转弹窗，选择后直达对应提问位置 |
| `/usage`（别名 `/status`、`/quota`） | 查看当前会话上下文、累计 Token/缓存命中以及 `agy` 账号 5 小时/周配额余量 |
| `Ctrl+T` / `/todos [compact\|expand\|toggle]` | 切换底部待办清单停靠条，或配置待办默认单行收起 / 展开（别名 `/todo`、`/tasks`） |
| `/thought [compact\|preview\|expanded\|toggle]` | 配置思考块展示为单行收起（附单行速览）、末尾 3 行预览或全部展开 |
| `Ctrl+O` | 展开或折叠全部思考过程与工具详情（长用户消息超出 8 行自动折叠，可按需步进或全文展开；提问卡片回答后默认展开完整问答细则） |
| `PgUp` / `PgDn` / 滚轮 / `End` | 滚动时间线或超长提问抽屉（正文滚动条悬停时自动显示） / 返回底部并恢复自动跟随 |
| `Esc` | 中断当前生成 / 关闭浮层 / 清空输入 |

### 外观、复制与微信管理

| 快捷键 / 命令 | 功能说明 |
| --- | --- |
| `/theme [id\|reload\|export\|dir]` | 切换主题、热重载自定义配色、导出 44 色模板或查看主题目录 |
| `/bg` | 切换主题铺底色与透明背景 |
| `/tools [zh\|en\|semantic\|toggle]` | 切换工具与状态栏的中英文语义标签 |
| `/wechat [on\|off\|toggle\|auto on\|auto off\|login\|status\|logout]` | 管理当前会话与全局微信接入开关、打开扫码浮层或注销账号（别名 `/wx`） |
| 鼠标左键拖拽 / `/copy [n\|all]` | 拖拽划词松手自动复制（剔除装饰符与软折行） / 复制倒数第 `n` 条或全部对话 Markdown |
| `/mouse` | 开关鼠标捕获（关闭后或按住 `Shift` 可使用宿主终端原生划词） |
| `/help` · `/quit` | 查看内置帮助 / 退出 `agy-tui` |

---

## 多 ACP 异构 Worker 编排

`agy-tui` 启动时会在本机回环地址监听带随机令牌鉴权的本地控制端口，并向宿主会话注入控制环境变量。运行中的 Agent 可直接通过 `agy-tui worker` 派生并管理多个独立 ACP 后端进程，在右侧边栏的独立 Worker 分区中可实时查看状态并点击切入交互。

### 常用子命令

```bash
# 派生默认 agy Worker 并同步等待首轮结果
agy-tui worker spawn --name reviewer --wait --prompt "审查当前分支变更风险"

# 派生异构 ACP Worker（支持内置别名 agy/codex/claude 或完整命令）
agy-tui worker spawn \
  --name codex-worker \
  --acp "npx -y @agentclientprotocol/codex-acp" \
  --cwd /path/to/repo \
  --permission ask \
  --prompt "分析构建配置"

# 指定模型、思考等级与一次性自动回收
agy-tui worker spawn --acp agy --model hydrogen --effort low --oneshot --wait --prompt "汇总模块职责"

# 向存活 Worker 发送后续指令（复用完整对话上下文）
agy-tui worker send codex-worker --wait "补充对应的修复建议"

# 使用角色预设、分组、目录白名单与独立 Git Worktree 隔离修改
agy-tui worker spawn \
  --name fix-auth \
  --role coder \
  --group sprint-1 \
  --worktree \
  --scope ./src/auth \
  --timeout 180 \
  --prompt "修复令牌刷新竞态并补充单元测试"

# 聚合等待整组 Worker 完成、查看后端能力与合并 Worktree 改动
agy-tui worker wait --group sprint-1 --json
agy-tui worker backends --json
agy-tui worker merge fix-auth

# 查看列表、查询末条回复、中断或清理
agy-tui worker list --json
agy-tui worker status codex-worker --last
agy-tui worker cancel codex-worker
agy-tui worker close codex-worker
agy-tui worker close --all
```

### 关键机制说明

- **同步、异步与 Fan-in 聚合**：携带 `--wait` 阻塞等待单 Worker 结束；不携带 `--wait` 时后台运行并在完成后以 `[Worker 回复]` 注入父会话；多 Worker 并行时可通过 `--group` 配合 `worker wait --group` 屏障等待并合批去重。
- **角色模板与配置严格校验**：内置 `researcher` / `coder` / `reviewer` / `qa` 角色预设并支持自定义配置；指定 `--model` 或 `--effort` 无法匹配目标 ACP 后端时立即报错并列出可选值。
- **权限、目录、超时与 Worktree 护栏**：支持 `ask` / `readonly` / `auto` / `deny` 四种权限策略、`--scope` 写入目录白名单、`--timeout` 单轮硬超时与 `--worktree` 独立分支隔离，内置最大并发存活数（8）与最大嵌套深度（2）限制。
- **侧边栏实时观测与热键**：右侧边栏 Worker 分区汇总待审/报错/运行状态，待审与报错项自动置顶高亮，支持鼠标点击或 `Alt+1..9` 快捷切入。

---

## 微信双向桥接

`agy-tui` 内置多实例共享的微信桥接守护进程，支持多个终端窗口复用同一微信账号，实现远程对话、审批与文件传输。

### 启用与命令行工具

```bash
# 1. 终端扫码登录（或在 TUI 内执行 /wechat login 打开二维码浮层）
agy-tui wechat login

# 2. 启动时接入微信守护（或在 TUI 内执行 /wechat on / /wechat auto on）
agy-tui --wechat

# 3. 命令行主动发送文本、图片、视频或文件（单文件上限 100MB）
agy-tui wechat send-text "构建已完成"
agy-tui wechat send-file ./report.pdf --caption "今日分析报告"
agy-tui wechat send-file ./screenshot.png --kind image

# 4. 查看账号、守护进程与最近会话上下文状态
agy-tui wechat status
```

### 微信端支持的交互与指令

- **入站媒体与多图暂存**：支持纯文本、图片（AES-128-ECB 自动解密并作为多模态输入传给模型）、语音转写文本；支持连续发送多张图片暂存后发送 `/end [补充说明]` 合并提交，`/cancel` 取消暂存。文件与视频附件自动下载解密至本地缓存目录（上限 32MB）。
- **多实例路由**：发送 `/ls` 查看全部在线实例，`/use <N>` 切换默认目标，或使用 `#N <内容>`、`@N <内容>`、`#项目名 <内容>` 单条定向发送。
- **远程审批与表单**：收到权限确认卡时直接回复序号或 `y`/`n`/`允许`/`拒绝`；收到提问表单时支持单选、多选、文本补充与逐题作答。
- **会话与配置指令**（支持中英文别名）：
  - 查询类（卡片等待期间也可只读执行）：`/help`（`/帮助`）、`/status`（`/状态`）、`/todo`（`/任务`）、`/last [N]`（`/最近`）
  - 配置类（编号交互菜单）：`/model`（`/模型`）、`/effort`（`/思考`）、`/mode`（`/模式`）、`/queue`（`/队列`）
  - 会话与控制：`/new [目录]`（`/新会话`）、`/ws [目录]`（`/工作区`）、`/resume [关键词|all]`（`/会话`）、`/stop`（`/停止`）、`/cancel`（`/取消`）

---

## 主题系统与自定义配色

内置 **14 套主题**，输入 `/theme` 可配合右侧 5 色色板与界面实时预览切换（`Esc` 还原，`Enter` 持久化）：

- **深色主题（10 套）**：`miyu-lavender`（默认）、`miyu-night`、`catppuccin-mocha`、`rose-pine`、`kanagawa-wave`、`nord`、`everforest-dark`、`gruvbox-dark`、`dracula`、`miyu-forest`
- **浅色主题（3 套）**：`catppuccin-latte`、`miyu-day`、`miyu-paper`
- **透明主题（1 套）**：`terminal`（继承宿主终端底色）

### 自定义 JSON 配色

将主题文件放入自定义主题目录（执行 `/theme dir` 获取路径），通过 `/theme` 或 `/theme reload` 即时热加载：

1. **导出模板**：运行 `/theme export my-ocean` 导出当前主题完整 44 色 JSON 模板并自动复制文件路径。
2. **种子色派生**：仅填写 `base` 与 `seed`，通过 Material Design 3 HCT 算法自动生成和谐调色板。
3. **局部或全量覆写**：在 `colors` 中按需覆写任意颜色槽（支持 `#RRGGBB`、`#RGB`、`transparent`/`reset`，兼容 `snake_case` 与 `kebab-case`）。

```json
{
  "name": "Deep Ocean (自定义)",
  "base": "catppuccin-mocha",
  "seed": "#38bdf8",
  "transparent": false,
  "colors": {
    "background": "#0f172a",
    "accent": "#38bdf8",
    "picked": "#c084fc",
    "code_keyword": "#f472b6"
  }
}
```

---

## 第三方 ACP v1 后端兼容

除默认适配的 `agy` 外，凡实现标准 **ACP v1（`protocolVersion: 1`，JSON-RPC 2.0 over stdio）** 的 Agent 均可通过 `--cmd` 接入：

| 后端 / Agent | 接入方式 | 启动命令示例 |
| --- | --- | --- |
| **Gemini CLI** | 原生 ACP | `agy-tui --cmd "gemini --acp"` |
| **OpenCode** | 原生 ACP | `agy-tui --cmd "opencode acp"` |
| **Claude Code** | 官方 ACP 适配器 | `agy-tui --cmd "npx -y @agentclientprotocol/claude-agent-acp"` |
| **OpenAI Codex CLI** | 官方 ACP 适配器 | `agy-tui --cmd "npx -y @agentclientprotocol/codex-acp"` |
| **GitHub Copilot CLI** | 原生 ACP | `agy-tui --cmd "copilot --acp"` |
| **Goose** | 原生 ACP | `agy-tui --cmd "goose acp"` |
| **Kiro CLI** | 原生 ACP | `agy-tui --cmd "kiro-cli acp"` |
| **Cursor CLI** | 原生 ACP | `agy-tui --cmd "agent acp"` |
| **其他 ACP v1 Agent** | 任意 stdio ACP Server | `agy-tui --cmd "<binary> [args...]"` |

兼容说明：

- **凭据复用**：先在目标 Agent CLI 中完成账号登录或 API Key 配置，`agy-tui` 直接复用本地凭据。
- **协议覆盖**：已实现 `initialize`、`session/new`、`session/load`、`session/list`、`session/prompt`（文本与 Base64 图片）、`session/cancel`、`session/set_config_option`、`session/set_mode`、`session/request_permission`、`elicitation/create`、`fs/read_text_file`、`fs/write_text_file` 及全套 `session/update` 流式事件；其中 `terminal = false`（命令执行由后端托管）。可选扩展缺失时自动降级，不影响基础对话。
- **Windows 下使用 `npx`**：PowerShell/CMD 环境建议写为 `npx.cmd`（例如 `--cmd "npx.cmd -y @agentclientprotocol/codex-acp"`），或全局安装适配器后直接指定可执行文件名。

---

## 配置与数据路径

| 平台 | 配置目录（偏好、主题、微信状态） | 缓存目录（剪贴板截图、入站媒体） |
| --- | --- | --- |
| Linux / macOS | `$XDG_CONFIG_HOME/agy-tui`（默认 `~/.config/agy-tui`） | `$XDG_CACHE_HOME/agy-tui`（默认 `~/.cache/agy-tui`） |
| Windows | `%APPDATA%\agy-tui` | `%LOCALAPPDATA%\agy-tui` |

从旧版 `litemiyu-acp` 升级时，首次启动会自动迁移原有偏好配置。

---

## 更新日志与开源许可

- 详细版本发布说明请查阅 [CHANGELOG.md](CHANGELOG.md)。
- 本项目的 Markdown 折行、表格与词法高亮表（`resources/code.json`）及配色思路参考自 [miyu-agent/litemiyu](https://github.com/miyu-agent/litemiyu)，遵循 `AGPL-3.0-or-later` 开源许可发布。

### 友情链接

- [LINUX DO](https://linux.do/) — 新的理想型社区
