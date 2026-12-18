//! GitHub Releases 自动版本检查与外部 `agy-tui update` 自更新子命令。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Args;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::acp::AcpEvent;

/// 默认检查与拉取更新的 GitHub 仓库（可通过 `--repo` 或 `AGY_TUI_REPO` 环境变量覆盖）。
pub const DEFAULT_GITHUB_REPO: &str = "lihy11/agy-tui";

#[derive(Args, Debug, Clone)]
pub struct UpdateCliArgs {
    /// 仅检查是否存在新版本，不下载安装
    #[arg(short, long)]
    pub check: bool,

    /// 即使当前已是最新版本也强制重新下载安装
    #[arg(short, long)]
    pub force: bool,

    /// 指定 GitHub 仓库（格式 `owner/repo`，默认 `lihy11/agy-tui`）
    #[arg(long)]
    pub repo: Option<String>,
}

/// 解析出的远端 Release 元信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub asset_name: String,
    pub download_url: String,
    pub html_url: String,
}

/// 返回当前编译目标平台对应的 GitHub Release 归档文件名。
pub fn current_platform_asset_name() -> Option<&'static str> {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("agy-tui-windows-x86_64.zip")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("agy-tui-linux-x86_64.tar.gz")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("agy-tui-linux-aarch64.tar.gz")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("agy-tui-macos-arm64.tar.gz")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("agy-tui-macos-x86_64.tar.gz")
    } else {
        None
    }
}

/// 解析形如 `v0.3.2` 或 `0.3.2-beta.1` 的版本号为主版本三元组 `(major, minor, patch)`。
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

/// 判断远端版本 `remote` 是否比本地版本 `current` 更新。
pub fn is_newer_version(current: &str, remote: &str) -> bool {
    match (parse_semver(current), parse_semver(remote)) {
        (Some(cur), Some(rem)) => rem > cur,
        _ => {
            let c = current.trim().trim_start_matches(['v', 'V']);
            let r = remote.trim().trim_start_matches(['v', 'V']);
            !r.is_empty() && r != c
        }
    }
}

fn resolve_repo(cli_repo: Option<&str>) -> String {
    if let Some(r) = cli_repo.map(str::trim).filter(|s| !s.is_empty()) {
        return r.to_string();
    }
    if let Ok(env_repo) = std::env::var("AGY_TUI_REPO")
        && !env_repo.trim().is_empty()
    {
        return env_repo.trim().to_string();
    }
    DEFAULT_GITHUB_REPO.to_string()
}

/// 从 GitHub Release JSON 对象（或数组）中提取匹配 `asset_name` 的最新发布信息。
pub fn extract_release_from_json(val: &Value, wanted_asset: &str) -> Option<ReleaseInfo> {
    if let Some(arr) = val.as_array() {
        for item in arr {
            if item["draft"].as_bool() == Some(true) {
                continue;
            }
            if let Some(info) = extract_single_release(item, wanted_asset) {
                return Some(info);
            }
        }
        return None;
    }
    extract_single_release(val, wanted_asset)
}

fn extract_single_release(node: &Value, wanted_asset: &str) -> Option<ReleaseInfo> {
    let tag_name = node["tag_name"].as_str()?.trim().to_string();
    if tag_name.is_empty() {
        return None;
    }
    let version = tag_name.trim_start_matches(['v', 'V']).to_string();
    let html_url = node["html_url"].as_str().unwrap_or("").trim().to_string();
    let assets = node["assets"].as_array()?;
    let matched = assets.iter().find(|a| {
        a["name"]
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(wanted_asset))
    })?;
    let asset_name = matched["name"].as_str()?.trim().to_string();
    let download_url = matched["browser_download_url"]
        .as_str()?
        .trim()
        .to_string();
    if download_url.is_empty() {
        return None;
    }
    Some(ReleaseInfo {
        tag_name,
        version,
        asset_name,
        download_url,
        html_url,
    })
}

/// 查询指定 GitHub 仓库的最新可用 Release（优先 `/releases/latest`，若最新 Tag 尚在构建某平台则回退 `/releases?per_page=5`）。
pub async fn fetch_latest_release(
    client: &reqwest::Client,
    repo: &str,
    wanted_asset: &str,
) -> Result<ReleaseInfo> {
    let latest_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    if let Ok(resp) = client
        .get(&latest_url)
        .header("User-Agent", format!("agy-tui/{}", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        && resp.status().is_success()
        && let Ok(val) = resp.json::<Value>().await
        && let Some(info) = extract_release_from_json(&val, wanted_asset)
    {
        return Ok(info);
    }

    let list_url = format!("https://api.github.com/repos/{repo}/releases?per_page=5");
    let resp = client
        .get(&list_url)
        .header("User-Agent", format!("agy-tui/{}", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .with_context(|| format!("请求 GitHub Releases 失败 ({repo})"))?;
    if !resp.status().is_success() {
        bail!("GitHub API 返回状态码 {}", resp.status());
    }
    let val = resp
        .json::<Value>()
        .await
        .context("解析 GitHub Releases JSON 失败")?;
    extract_release_from_json(&val, wanted_asset)
        .with_context(|| format!("未在 {repo} Releases 中找到当前平台安装包 ({wanted_asset})"))
}

/// 在 TUI 启动后后台异步检查一次 GitHub 新版本；发现新版本时向主循环发送 `AcpEvent::UpdateAvailable` 提醒用户。
pub fn spawn_startup_update_check(event_tx: mpsc::UnboundedSender<AcpEvent>) {
    // 清理 Windows 上一次自更新遗留的 `.old` 备份文件
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("exe.old");
        let _ = std::fs::remove_file(old);
    }

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(800)).await;
        let Some(asset_name) = current_platform_asset_name() else {
            return;
        };
        let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .build()
        else {
            return;
        };
        let repo = resolve_repo(None);
        let current = env!("CARGO_PKG_VERSION");
        if let Ok(release) = fetch_latest_release(&client, &repo, asset_name).await
            && is_newer_version(current, &release.version)
        {
            let _ = event_tx.send(AcpEvent::UpdateAvailable {
                latest_version: release.tag_name,
            });
        }
    });
}

/// 执行 `agy-tui update` 外部命令行子命令：检查最新版本、下载当前平台归档并原地替换二进制。
pub async fn run_cli(args: UpdateCliArgs) -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    let repo = resolve_repo(args.repo.as_deref());
    let asset_name = current_platform_asset_name()
        .context("当前操作系统或 CPU 架构暂未提供预编译安装包，请使用 cargo install --path . 构建")?;

    println!("正在从 GitHub ({repo}) 检查最新版本…");
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .build()
        .context("初始化 HTTP 客户端失败")?;

    let release = fetch_latest_release(&client, &repo, asset_name).await?;
    let newer = is_newer_version(current, &release.version);
    if !newer && !args.force {
        println!("✓ 当前已是最新版本 v{current}（远端最新：{}）", release.tag_name);
        return Ok(());
    }

    if args.check {
        if newer {
            println!(
                "发现新版本 {}（当前 v{current}），运行 `agy-tui update` 即可自动更新。",
                release.tag_name
            );
        } else {
            println!("✓ 当前已是最新版本 v{current}");
        }
        return Ok(());
    }

    println!(
        "正在下载 {} ({}) …",
        release.tag_name, release.asset_name
    );
    let resp = client
        .get(&release.download_url)
        .header("User-Agent", format!("agy-tui/{current}"))
        .send()
        .await
        .with_context(|| format!("下载安装包失败：{}", release.download_url))?;
    if !resp.status().is_success() {
        bail!("下载安装包返回异常状态码：{}", resp.status());
    }
    let bytes = resp.bytes().await.context("读取安装包字节流失败")?;
    if bytes.is_empty() {
        bail!("下载到的安装包为空文件");
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "agy-tui-update-{}-{}",
        std::process::id(),
        rand::random::<u32>()
    ));
    std::fs::create_dir_all(&tmp_dir).context("创建临时解压目录失败")?;
    let archive_path = tmp_dir.join(&release.asset_name);
    std::fs::write(&archive_path, &bytes).context("写入临时安装包失败")?;

    let extract_dir = tmp_dir.join("extracted");
    std::fs::create_dir_all(&extract_dir).context("创建解压目标目录失败")?;
    let extract_res = extract_archive(&archive_path, &extract_dir);
    if let Err(err) = extract_res {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(err);
    }

    let bin_name = if cfg!(windows) { "agy-tui.exe" } else { "agy-tui" };
    let extracted_bin = find_binary_in_dir(&extract_dir, bin_name);
    let Some(new_bin) = extracted_bin else {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        bail!("解压后未在归档中找到 {bin_name}");
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&new_bin, std::fs::Permissions::from_mode(0o755));
    }

    let current_exe = std::env::current_exe().context("无法定位当前 agy-tui 可执行文件路径")?;
    let target_exe = std::fs::canonicalize(&current_exe).unwrap_or(current_exe);
    let replace_res = replace_executable(&new_bin, &target_exe);
    let _ = std::fs::remove_dir_all(&tmp_dir);
    replace_res?;

    println!(
        "✓ 已成功更新至 agy-tui {}（安装路径：{}）",
        release.tag_name,
        target_exe.display()
    );
    Ok(())
}

fn extract_archive(archive_path: &Path, extract_dir: &Path) -> Result<()> {
    let name = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if name.ends_with(".zip") {
        #[cfg(windows)]
        {
            let status = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                        archive_path.display(),
                        extract_dir.display()
                    ),
                ])
                .stdin(Stdio::null())
                .status()
                .context("调用 PowerShell 解压 zip 失败")?;
            if !status.success() {
                bail!("PowerShell Expand-Archive 解压失败");
            }
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            let status = Command::new("unzip")
                .args(["-q", "-o"])
                .arg(archive_path)
                .arg("-d")
                .arg(extract_dir)
                .stdin(Stdio::null())
                .status()
                .context("调用 unzip 解压失败")?;
            if !status.success() {
                bail!("unzip 解压失败");
            }
            return Ok(());
        }
    }

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(archive_path)
        .arg("-C")
        .arg(extract_dir)
        .stdin(Stdio::null())
        .status()
        .context("调用 tar 解压归档失败")?;
    if !status.success() {
        bail!("tar 解压安装包失败");
    }
    Ok(())
}

fn find_binary_in_dir(dir: &Path, bin_name: &str) -> Option<PathBuf> {
    let direct = dir.join(bin_name);
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some(bin_name) {
            return Some(p);
        }
        if p.is_dir()
            && let Some(found) = find_binary_in_dir(&p, bin_name)
        {
            return Some(found);
        }
    }
    None
}

fn replace_executable(new_bin: &Path, target_exe: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let backup = target_exe.with_extension("exe.old");
        let _ = std::fs::remove_file(&backup);
        std::fs::rename(target_exe, &backup).with_context(|| {
            format!(
                "无法重命名当前可执行文件 {}（请确认权限）",
                target_exe.display()
            )
        })?;
        if let Err(err) = std::fs::copy(new_bin, target_exe) {
            let _ = std::fs::rename(&backup, target_exe);
            return Err(err).context("写入新版本可执行文件失败");
        }
        return Ok(());
    }

    #[cfg(not(windows))]
    {
        let parent = target_exe
            .parent()
            .context("无法解析可执行文件所在目录")?;
        let staged = parent.join(format!(".agy-tui.new.{}", std::process::id()));
        std::fs::copy(new_bin, &staged).with_context(|| {
            format!(
                "无法在 {} 写入新二进制（若安装在系统目录请使用 sudo agy-tui update）",
                parent.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
        }
        if let Err(err) = std::fs::rename(&staged, target_exe) {
            let _ = std::fs::remove_file(&staged);
            return Err(err).with_context(|| {
                format!("原子替换 {} 失败", target_exe.display())
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn compares_semver_and_extracts_platform_release_asset() {
        assert_eq!(parse_semver("v0.3.2"), Some((0, 3, 2)));
        assert_eq!(parse_semver("0.10.1-beta.1"), Some((0, 10, 1)));
        assert!(is_newer_version("0.3.1", "v0.3.2"));
        assert!(!is_newer_version("0.3.2", "v0.3.2"));
        assert!(!is_newer_version("0.3.2", "v0.3.1"));

        let sample = json!({
            "tag_name": "v0.3.2",
            "html_url": "https://github.com/lihy11/agy-tui/releases/tag/v0.3.2",
            "assets": [
                {
                    "name": "agy-tui-linux-x86_64.tar.gz",
                    "browser_download_url": "https://github.com/lihy11/agy-tui/releases/download/v0.3.2/agy-tui-linux-x86_64.tar.gz"
                },
                {
                    "name": "agy-tui-macos-arm64.tar.gz",
                    "browser_download_url": "https://github.com/lihy11/agy-tui/releases/download/v0.3.2/agy-tui-macos-arm64.tar.gz"
                }
            ]
        });
        let info = extract_release_from_json(&sample, "agy-tui-linux-x86_64.tar.gz").unwrap();
        assert_eq!(info.tag_name, "v0.3.2");
        assert_eq!(info.version, "0.3.2");
        assert!(info.download_url.ends_with("agy-tui-linux-x86_64.tar.gz"));
    }
}
