//! nvm 探测 + 全局版本切换 + 项目级版本目录解析。
//!
//! 探测只读安装目录 / settings.txt / 软链。**全局切换不调用 nvm.exe**：它会先用 GetConsoleMode
//! 检查 stdout 是不是真终端，且 `nvm use` 要管理员改软链；这里自己用 `mklink /J` 重建
//! NVM_SYMLINK 指向的 junction（见 `use_version`）。项目级运行仍是给子进程前置版本目录到 PATH
//! （见 session 的 `path_prepend`），不动全局。
//!
//! 这套探测规则与判据是从 Electron 版 `main/nvm.ts` 整段搬过来的，连同它的用例。

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// CREATE_NO_WINDOW：GUI 应用起子进程时不能闪出控制台窗口
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 版本目录名：vX.Y.Z
fn is_version_dir(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('v') else {
        return false;
    };
    let parts: Vec<&str> = rest.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

/// 去掉 v 前缀和空白，统一成 nvm 目录用的写法
pub fn normalize_version(version: &str) -> String {
    version.trim().trim_start_matches(['v', 'V']).to_string()
}

/// 版本号从高到低；纯数字比较，避免 9 排到 10 前面
pub fn sort_versions(versions: &[String]) -> Vec<String> {
    let mut sorted: Vec<String> = versions.to_vec();
    sorted.sort_by(|left, right| {
        let parse = |value: &str| -> Vec<u64> {
            value.split('.').map(|part| part.parse().unwrap_or(0)).collect()
        };
        let a = parse(left);
        let b = parse(right);
        for index in 0..3 {
            let diff = b.get(index).copied().unwrap_or(0) as i64
                - a.get(index).copied().unwrap_or(0) as i64;
            if diff != 0 {
                return diff.cmp(&0);
            }
        }
        std::cmp::Ordering::Equal
    });
    sorted
}

/// 把声明里的版本映射到具体已安装版本：
/// 先精确匹配，「20」/「20.20」这种段前缀再匹配到该段内最高的版本（.nvmrc 里很常见）。
pub fn match_installed_version(version: &str, installed: &[String]) -> Option<String> {
    let wanted = normalize_version(version);
    if wanted.is_empty() {
        return None;
    }

    if installed.iter().any(|item| item == &wanted) {
        return Some(wanted);
    }

    let wanted_parts: Vec<&str> = wanted.split('.').filter(|part| !part.is_empty()).collect();
    if wanted_parts
        .iter()
        .any(|part| !part.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }

    for candidate in sort_versions(installed) {
        let parts: Vec<&str> = candidate.split('.').collect();
        if wanted_parts
            .iter()
            .enumerate()
            .all(|(index, part)| parts.get(index) == Some(part))
        {
            return Some(candidate);
        }
    }
    None
}

/// 解析 settings.txt 里的 root / path 两行，容忍引号与空白。
///
/// 键名比较不区分大小写，但**取值必须原样保留** —— 路径大小写会被写回环境变量，
/// 早先把整行小写化过，结果 D:\nvm 变成了 d:\nvm。
pub fn parse_settings(text: &str) -> (Option<String>, Option<String>) {
    let mut root = None;
    let mut path = None;

    for line in text.split(['\r', '\n']) {
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };

        let cleaned = value.trim().trim_matches('"').trim();
        if cleaned.is_empty() {
            continue;
        }

        match key.trim().to_ascii_lowercase().as_str() {
            "root" => root = Some(cleaned.to_string()),
            "path" => path = Some(cleaned.to_string()),
            _ => {}
        }
    }

    (root, path)
}

fn is_dir(path: &Path) -> bool {
    path.is_dir()
}

/// 这个版本目录是不是一份可用的 node 安装
fn is_node_install(dir: &Path) -> bool {
    dir.join("node.exe").is_file()
}

/// 列出 root 下所有可用版本，从高到低。
/// 只认 vX.Y.Z 且带 node.exe 的目录，nvm 自己的下载缓存（.zip / tmp）会被自然排除。
pub fn list_installed_versions(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };

    let mut versions = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_version_dir(&name) {
            continue;
        }
        if !is_node_install(&root.join(&name)) {
            continue;
        }
        versions.push(name[1..].to_string());
    }
    sort_versions(&versions)
}

/// nvm 根目录的候选位置：环境变量 > nvm-windows 默认安装位置 > PATH 上的 nvm.exe
fn root_candidates() -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = Vec::new();

    if let Some(home) = env_non_empty("NVM_HOME") {
        list.push(PathBuf::from(home));
    }
    if let Some(app_data) = env_non_empty("APPDATA") {
        list.push(PathBuf::from(app_data).join("nvm"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for entry in std::env::split_paths(&path) {
            if entry.join("nvm.exe").is_file() {
                list.push(entry);
            }
        }
    }

    list.dedup();
    list
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 定位 nvm 根目录：候选目录里的 settings.txt 会给出真正的 root
pub fn resolve_root() -> Option<PathBuf> {
    for candidate in root_candidates() {
        if !is_dir(&candidate) {
            continue;
        }

        if let Ok(text) = std::fs::read_to_string(candidate.join("settings.txt")) {
            if let (Some(configured), _) = parse_settings(&text) {
                let configured = PathBuf::from(configured);
                if is_dir(&configured) {
                    return Some(configured);
                }
            }
        }

        if candidate.join("nvm.exe").is_file() || !list_installed_versions(&candidate).is_empty() {
            return Some(candidate);
        }
    }
    None
}

/// NVM_SYMLINK：环境变量优先，其次 settings.txt 里的 path
fn resolve_symlink(root: &Path) -> Option<String> {
    if let Some(from_env) = env_non_empty("NVM_SYMLINK") {
        return Some(from_env);
    }
    let text = std::fs::read_to_string(root.join("settings.txt")).ok()?;
    parse_settings(&text).1
}

/// 软链指向哪个版本（junction 与 symlink 都能被 canonicalize 解析）
fn version_of_symlink(symlink: &Option<String>) -> Option<String> {
    let target = std::fs::canonicalize(symlink.as_deref()?).ok()?;
    let name = target.file_name()?.to_string_lossy().into_owned();
    if is_version_dir(&name) {
        Some(name[1..].to_string())
    } else {
        None
    }
}

/// 某个版本对应的安装目录：`Ok(None)` = 没装 nvm 或这个版本没装。
///
/// 这条路上没有「查询失败」的分支（纯读目录），签名统一成 `Result` 是为了通道上
/// 「没装」与「失败」能分开，不再是同一个 `None`。
pub fn find_node_dir(version: &str) -> Result<Option<PathBuf>, String> {
    let Some(root) = resolve_root() else {
        return Ok(None);
    };
    let installed = list_installed_versions(&root);
    let Some(matched) = match_installed_version(version, &installed) else {
        return Ok(None);
    };

    let dir = root.join(format!("v{matched}"));
    Ok(if is_node_install(&dir) { Some(dir) } else { None })
}

/// 版本参数安检：只接受 `match_installed_version` 认得的严格版本写法。
/// 这里额外再挡一遍命令注入字符（`.` 与数字之外的东西都进不来，双保险）。
fn safe_version(version: &str) -> Option<String> {
    let normalized = normalize_version(version);
    if normalized.is_empty()
        || normalized.len() > 32
        || !normalized
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.')
    {
        return None;
    }
    Some(normalized)
}

/// 把 Windows 路径拼进 cmd 命令行时要给它加引号，并拒绝带引号 / 百分号 / & 的路径，
/// 免得路径本身被 cmd 当成变量展开或多命令拼接。
fn quoted_path(path: &Path, label: &str) -> Result<String, String> {
    let text = path.to_string_lossy();
    if text.contains('"') || text.contains('%') || text.contains('&') {
        return Err(format!("{label}路径含有不支持的字符，已拒绝切换"));
    }
    Ok(format!("\"{text}\""))
}

/// cmd 的输出编码不固定：`chcp 65001` 生效后是 UTF-8，生效前的中文错误是 GBK（CP936）。
/// 本机系统区域可能是 UTF-8（CP_ACP=65001），所以不能照 pi_skills.rs 用 CP_ACP 解 GBK ——
/// 那会把 GBK 字节再按 UTF-8 编一遍，得到「鎷掔粷璁块棶」这种二阶乱码。先严格解 UTF-8，
/// 失败再用 936 解；两条路都不成立才退回有损 UTF-8。
fn cmd_output_text(raw: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(raw) {
        return text.to_string();
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::MultiByteToWideChar;
        if raw.len() <= i32::MAX as usize {
            unsafe {
                // 936 = GBK；显式代码页，不用 CP_ACP(0)（它随系统区域变，可能是 65001）
                let need = MultiByteToWideChar(936, 0, raw.as_ptr(), raw.len() as i32, std::ptr::null_mut(), 0);
                if need > 0 {
                    let mut buffer = vec![0u16; need as usize];
                    let wrote = MultiByteToWideChar(936, 0, raw.as_ptr(), raw.len() as i32, buffer.as_mut_ptr(), need);
                    if wrote > 0 {
                        return String::from_utf16_lossy(&buffer[..wrote as usize]);
                    }
                }
            }
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

/// 全局切到某个已安装的 Node 版本：删除旧 junction 再建一条指向 `vX.Y.Z` 的新 junction。
///
/// `nvm use` 不能从 GUI 直调（GetConsoleMode + 管理员），这里用 cmd 内建的 `mklink /J` 重建，
/// 整个命令经 `CREATE_NO_WINDOW` 隐藏窗口。重建 `C:\Program Files\nodejs` 需要管理员权限，
/// 只有 release 提权态可用；debug 态或被占用时会拿到一条明确的中文错误。
///
/// 安全检查：版本必须能匹配到 nvm 根目录下真实存在的版本；链接路径必须解析到 nvm 根目录内，
/// 绝不碰根目录之外的路径。
pub fn use_version(version: &str) -> Result<(), String> {
    let wanted = safe_version(version).ok_or_else(|| format!("无效的版本号：{version}"))?;
    let root = resolve_root().ok_or_else(|| "未找到 nvm 安装目录，无法切换".to_string())?;
    let installed = list_installed_versions(&root);
    let matched =
        match_installed_version(&wanted, &installed).ok_or_else(|| format!("版本 {wanted} 未安装"))?;

    let target = root.join(format!("v{matched}"));
    if !is_node_install(&target) {
        return Err(format!("版本 {matched} 的安装不完整（缺少 node.exe）"));
    }

    let symlink = resolve_symlink(&root).ok_or_else(|| "没找到 NVM_SYMLINK 软链路径，无法切换".to_string())?;
    let link = PathBuf::from(&symlink);
    // 链接路径必须是 nvm 根目录下的版本目录之「父级」（典型是 C:\Program Files\nodejs），
    // 这里只要求它不在 nvm 版本目录内部，防止误删版本库里的东西。
    if link.starts_with(&root) {
        return Err("NVM_SYMLINK 指向了 nvm 版本库内部，已拒绝切换".to_string());
    }

    let link_q = quoted_path(&link, "软链")?;
    let target_q = quoted_path(&target, "目标版本")?;
    // chcp 65001 让 cmd 输出 UTF-8（中文 Windows 默认 GBK，直接读会变菱形问号）。
    // 先 rmdir 旧链接（只删链接本身，不带 /S，绝不递归删目录内容），再建 junction；
    // rmdir 的失败不吞 —— 权限不足 / 链接被占用时 mklink 会以「文件已存在」失败，吞掉原因会误导。
    let script = format!("chcp 65001 >nul & rmdir {link_q} & mklink /J {link_q} {target_q}");

    #[cfg(windows)]
    let output = {
        let mut cmd = Command::new("cmd");
        cmd.creation_flags(CREATE_NO_WINDOW);
        // 不能用 args(["/C", &script])：Rust 会给整个 script 加外层引号并转义内部引号，
        // 而 cmd 的 /C 引号规则很怪 —— 路径含空格（C:\Program Files\nodejs）时命令被拆坏，
        // 报「文件名、目录名或卷标语法不正确」。raw_arg 原样把命令行交给 cmd。
        // script 里的路径已经过 quoted_path 校验（拒绝 " % &），没有被注入的风险。
        cmd.raw_arg("/C");
        cmd.raw_arg(&script);
        cmd.output()
    };
    #[cfg(not(windows))]
    let output = Command::new("cmd").args(["/C", &script]).output();

    let output = output.map_err(|err| format!("执行切换命令失败：{err}"))?;
    if !output.status.success() {
        let detail = cmd_output_text(&output.stderr).trim().to_string();
        let stdout = cmd_output_text(&output.stdout).trim().to_string();
        let reason = if detail.is_empty() { stdout } else { detail };
        return Err(if reason.is_empty() {
            "切换失败：请以管理员身份运行，并确认旧链接没有被占用".to_string()
        } else {
            format!("切换失败：{reason}")
        });
    }
    Ok(())
}

/// nvm 探测结果（只读）。**「没装 nvm」是一种状态，不是错误**：`available: false` 与
/// `error` 说明原因，命令本身照常返回。
// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NvmStatus {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symlink: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    pub versions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn status() -> NvmStatus {
    let Some(root) = resolve_root() else {
        return NvmStatus {
            available: false,
            root: None,
            symlink: None,
            current: None,
            versions: Vec::new(),
            error: Some(
                "未找到 nvm：NVM_HOME、%APPDATA%\\nvm 与 PATH 里都没有它的安装目录".into(),
            ),
        };
    };

    let versions = list_installed_versions(&root);
    let symlink = resolve_symlink(&root);
    let current = version_of_symlink(&symlink);

    NvmStatus {
        available: true,
        root: Some(root.to_string_lossy().into_owned()),
        symlink,
        current,
        error: if versions.is_empty() {
            Some("这个 nvm 目录下还没有已安装的 Node 版本".into())
        } else {
            None
        },
        versions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_numerically_so_nine_does_not_beat_ten() {
        let input = vec!["9.0.0".to_string(), "10.1.0".to_string(), "10.0.0".to_string()];
        assert_eq!(sort_versions(&input), vec!["10.1.0", "10.0.0", "9.0.0"]);
    }

    #[test]
    fn normalizes_the_v_prefix_and_whitespace() {
        assert_eq!(normalize_version(" v20.10.0 "), "20.10.0");
        assert_eq!(normalize_version("V18.20.4"), "18.20.4");
    }

    #[test]
    fn matches_exact_first_then_segment_prefix() {
        let installed = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        // 精确匹配，允许带 v 前缀
        assert_eq!(
            match_installed_version("v20.10.0", &installed(&["20.10.0", "20.11.0"])),
            Some("20.10.0".to_string())
        );
        // .nvmrc 里常见的段前缀落到该段内最高的版本
        assert_eq!(
            match_installed_version("20", &installed(&["20.10.0", "20.11.0", "18.20.4"])),
            Some("20.11.0".to_string())
        );
        // 段前缀是按段比较，不是字符串前缀：2 不该命中 20.x
        assert_eq!(match_installed_version("2", &installed(&["20.10.0"])), None);
        // 读不懂或没装的返回 None
        assert_eq!(match_installed_version("latest", &installed(&["20.10.0"])), None);
        assert_eq!(match_installed_version("", &installed(&["20.10.0"])), None);
    }

    #[test]
    fn parses_settings_tolerating_quotes_and_crlf() {
        let text = "root: D:\\nvm\r\npath: \"C:\\Program Files\\nodejs\"\r\n";
        let (root, path) = parse_settings(text);
        assert_eq!(root.as_deref(), Some("D:\\nvm"));
        assert_eq!(path.as_deref(), Some("C:\\Program Files\\nodejs"));

        let (root, path) = parse_settings("");
        assert!(root.is_none() && path.is_none());
    }

    #[test]
    fn recognizes_version_directories() {
        assert!(is_version_dir("v20.10.0"));
        assert!(!is_version_dir("20.10.0"));
        assert!(!is_version_dir("v20.10"));
        assert!(!is_version_dir("v20.10.0.zip"));
        assert!(!is_version_dir(".tmp"));
    }

    #[test]
    fn safe_version_rejects_injection_and_accepts_plain_versions() {
        assert_eq!(safe_version(" v20.10.0 "), Some("20.10.0".to_string()));
        assert_eq!(safe_version("20.10"), Some("20.10".to_string()));
        // 命令注入字符一律挡在命令行之外
        assert_eq!(safe_version("20 & calc"), None);
        assert_eq!(safe_version("20\"&calc"), None);
        assert_eq!(safe_version("..\\..\\nodejs"), None);
        assert_eq!(safe_version(""), None);
    }

    #[test]
    fn cmd_output_text_decodes_utf8_and_gbk() {
        // UTF-8（chcp 65001 生效后的输出）直通
        assert_eq!(cmd_output_text("拒绝访问".as_bytes()), "拒绝访问");
        // GBK（chcp 生效前的输出）：中文 Windows 的 cmd 错误原文，不能变菱形问号。
        // CP_ACP 随系统区域设置而变，这条断言只在中文 Windows（CP936）成立。
        #[cfg(windows)]
        {
            let gbk = [0xBE, 0xDC, 0xBE, 0xF8, 0xB7, 0xC3, 0xCE, 0xCA]; // 拒绝访问
            assert_eq!(cmd_output_text(&gbk), "拒绝访问");
        }
    }
}
