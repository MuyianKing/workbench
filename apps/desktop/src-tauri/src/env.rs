//! 环境页的宿主侧：探测本机运行时（Node / Java / Python）与两个本地服务（MySQL / Redis），
//! 以及把服务以**脱离应用**的方式拉起来所需的通用进程能力。
//!
//! 这里只回答「机器上有什么、在哪儿、跑没跑」；开始 / 停止哪条命令由渲染层的
//! `@workbench/environment` 构造（见该包的说明），Rust 侧只提供 `spawn_detached`。
//! 服务路径缓存写在 `data/environment.json`：它只是「下次还找得到」的定位缓存，
//! 删掉就会重新扫一遍，不进同步仓库。
//!
//! 判据：
//! - 运行时「装了」= `where` 找得到可执行文件且 `--version` 读得出内容；只找到文件而读不出
//!   版本的，如实标成版本读取失败，不冒充「没装」。
//! - 服务「在运行」= 端口在监听 **且** 占用端口的映像名对得上（mysqld.exe / redis-server.exe）。
//!   端口被别的程序占着是 `conflict`，不是「已停止」。
//! - 只管理用户态进程：不碰 Windows 服务、不请求管理员权限；需要管理员的东西不在这页做。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{error_log, fs_util, paths, proc, system};

/// 单次版本探测的上限：node / java / python 冷启动都在秒级以内，超时说明它自己卡住了。
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// `where` 查找的上限
const WHERE_TIMEOUT: Duration = Duration::from_secs(3);

struct ServiceDef {
    id: &'static str,
    name: &'static str,
    port: u16,
    /// 端口占用者的映像名（判「是不是这个服务」）
    process_name: &'static str,
    /// 我们要启动的可执行文件名
    exe_name: &'static str,
}

const SERVICES: [ServiceDef; 2] = [
    ServiceDef {
        id: "mysql",
        name: "MySQL",
        port: 3306,
        process_name: "mysqld.exe",
        exe_name: "mysqld.exe",
    },
    ServiceDef {
        id: "redis",
        name: "Redis",
        port: 6379,
        process_name: "redis-server.exe",
        exe_name: "redis-server.exe",
    },
];

/// 服务路径缓存：按服务 id 记可执行文件。解析失败 / 文件被删都只是「重新扫」，
/// 不值得打扰用户，原因进 error.log。
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnvConfig {
    #[serde(default)]
    services: HashMap<String, EnvServicePath>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnvServicePath {
    #[serde(default)]
    executable: String,
}

#[derive(Default)]
pub struct EnvState {
    config: Mutex<Option<EnvConfig>>,
}

// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvRuntime {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    pub arch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvService {
    pub id: String,
    pub name: String,
    pub port: u16,
    /// running / stopped / missing / conflict / unknown
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connections: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvSnapshot {
    pub runtimes: Vec<EnvRuntime>,
    pub services: Vec<EnvService>,
    pub scanned_at: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn service_def(id: &str) -> Option<&'static ServiceDef> {
    SERVICES
        .iter()
        .find(|def| def.id.eq_ignore_ascii_case(id.trim()))
}

fn load_config(state: &EnvState) -> EnvConfig {
    let mut guard = state.config.lock().expect("锁中毒");
    if let Some(config) = guard.as_ref() {
        return config.clone();
    }

    let file = paths::environment_file();
    let config = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str::<EnvConfig>(text.trim_start_matches('\u{feff}'))
            .unwrap_or_else(|err| {
                error_log::warn(
                    "环境",
                    format!("服务路径缓存解析失败（{}）：{err}", file.display()),
                );
                EnvConfig::default()
            }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => EnvConfig::default(),
        Err(err) => {
            error_log::warn(
                "环境",
                format!("服务路径缓存读取失败（{}）：{err}", file.display()),
            );
            EnvConfig::default()
        }
    };

    *guard = Some(config.clone());
    config
}

/// 记住某个服务的可执行文件。路径没变就不落盘；写失败只记 error.log，
/// 不影响本次扫描结果（下次重新扫时还能从运行中的进程再认出来）。
fn remember_executable(state: &EnvState, id: &str, executable: &Path) {
    let value = executable.to_string_lossy().into_owned();
    let mut guard = state.config.lock().expect("锁中毒");
    let config = guard.get_or_insert_with(EnvConfig::default);
    if config
        .services
        .get(id)
        .is_some_and(|item| item.executable.eq_ignore_ascii_case(&value))
    {
        return;
    }

    config
        .services
        .insert(id.to_string(), EnvServicePath { executable: value });

    let text = match serde_json::to_string_pretty(config) {
        Ok(text) => text,
        Err(err) => {
            error_log::warn("环境", format!("服务路径缓存序列化失败：{err}"));
            return;
        }
    };
    let file = paths::environment_file();
    if let Some(parent) = file.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            error_log::warn(
                "环境",
                format!("数据目录创建失败（{}）：{err}", parent.display()),
            );
            return;
        }
    }
    if let Err(err) = fs_util::write_atomic(&file, text.as_bytes()) {
        error_log::warn(
            "环境",
            format!("服务路径缓存写入失败（{}）：{err}", file.display()),
        );
    }
}

fn remembered_executable(state: &EnvState, id: &str) -> Option<PathBuf> {
    let config = load_config(state);
    let value = config.services.get(id)?.executable.trim().to_string();
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    path.is_file().then_some(path)
}

fn path_text(path: Option<PathBuf>) -> Option<String> {
    path.map(|path| path.to_string_lossy().into_owned())
}

/// 在 PATH 里找一个可执行文件（`where` 是系统自带的，不新增外部程序）。
fn find_on_path(name: &str) -> Option<PathBuf> {
    let outcome =
        proc::run_direct("where.exe", &[name.to_string()], WHERE_TIMEOUT, None, &[]).ok()?;
    if !outcome.ok() {
        return None;
    }
    outcome
        .stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

/// 直启一个程序并回收首行输出（不走 cmd）。Java 的 `-version` 写在 stderr 上，
/// 所以两路都看。
fn probe_text(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let outcome = proc::run_direct(program, &args, timeout, None, &[]).ok()?;
    if !outcome.ok() {
        return None;
    }
    first_line(&outcome.stdout).or_else(|| first_line(&outcome.stderr))
}

/// 走 shell 探测（npm / pip 这类 .cmd）。
fn probe_shell_text(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let outcome = proc::run(program, &args, timeout).ok()?;
    if !outcome.ok() {
        return None;
    }
    first_line(&outcome.stdout).or_else(|| first_line(&outcome.stderr))
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

fn scan_runtime(id: &str, arch: &str) -> EnvRuntime {
    match id {
        "node" => scan_node(arch),
        "java" => scan_java(arch),
        "python" => scan_python(arch),
        _ => missing_runtime(id, id, arch),
    }
}

fn missing_runtime(id: &str, name: &str, arch: &str) -> EnvRuntime {
    EnvRuntime {
        id: id.to_string(),
        name: name.to_string(),
        version: None,
        executable: None,
        source: None,
        tool: None,
        tool_label: None,
        tag: None,
        arch: arch.to_string(),
        note: Some("没有找到这个运行时".into()),
    }
}

fn executable_version(executable: &Path, args: &[&str]) -> Option<String> {
    let text = executable.to_string_lossy().into_owned();
    probe_text(&text, args, PROBE_TIMEOUT)
}

fn scan_node(arch: &str) -> EnvRuntime {
    let executable = find_on_path("node.exe").or_else(|| find_on_path("node"));
    let version = executable
        .as_deref()
        .and_then(|path| executable_version(path, &["--version"]))
        .map(|line| normalize_node_version(&line));
    let tool = probe_shell_text("npm", &["--version"], PROBE_TIMEOUT);
    let source = node_source(version.as_deref());
    let note = match (&executable, &version) {
        (None, _) => Some("PATH 里没有找到 node.exe".into()),
        (Some(_), None) => Some("找到了 node.exe，但版本读取失败".into()),
        _ => None,
    };

    EnvRuntime {
        id: "node".into(),
        name: "Node.js".into(),
        version,
        executable: path_text(executable),
        source: Some(source.into()),
        tool,
        tool_label: Some("包管理".into()),
        tag: None,
        arch: arch.into(),
        note,
    }
}

fn scan_java(arch: &str) -> EnvRuntime {
    let executable = find_on_path("java.exe").or_else(|| find_on_path("java"));
    let raw_version = executable
        .as_deref()
        .and_then(|path| executable_version(path, &["-version"]));
    let version = raw_version.as_deref().and_then(parse_java_version);
    let tool = find_on_path("javac.exe")
        .or_else(|| find_on_path("javac"))
        .and_then(|path| executable_version(&path, &["-version"]))
        .and_then(|line| parse_javac_version(&line));
    let source = java_source(executable.as_deref());
    let tag = java_tag(raw_version.as_deref());
    let note = match (&executable, &version) {
        (None, _) => Some("PATH 里没有找到 java.exe".into()),
        (Some(_), None) => Some("找到了 java.exe，但版本读取失败".into()),
        _ => None,
    };

    EnvRuntime {
        id: "java".into(),
        name: "Java".into(),
        version,
        executable: path_text(executable),
        source: Some(source.into()),
        tool,
        tool_label: Some("编译器".into()),
        tag,
        arch: arch.into(),
        note,
    }
}

fn scan_python(arch: &str) -> EnvRuntime {
    let executable = find_on_path("python.exe")
        .or_else(|| find_on_path("python"))
        .or_else(|| find_on_path("py.exe"));
    let raw_version = executable
        .as_deref()
        .and_then(|path| executable_version(path, &["--version"]));
    let version = raw_version.as_deref().and_then(parse_python_version);
    let tool = probe_shell_text("pip", &["--version"], PROBE_TIMEOUT)
        .and_then(|line| parse_pip_version(&line));
    let note = match (&executable, &version) {
        (None, _) => Some("PATH 里没有找到 python.exe".into()),
        (Some(_), None) => Some("找到了 python.exe，但版本读取失败".into()),
        _ => None,
    };

    EnvRuntime {
        id: "python".into(),
        name: "Python".into(),
        version,
        executable: path_text(executable),
        source: Some("系统 PATH".into()),
        tool,
        tool_label: Some("包管理".into()),
        tag: Some("CPython".into()),
        arch: arch.into(),
        note,
    }
}

fn node_source(version: Option<&str>) -> &'static str {
    let Some(version) = version else {
        return "系统 PATH";
    };
    let wanted = crate::nvm::normalize_version(version);
    let nvm = crate::nvm::status();
    if nvm.available && nvm.current.as_deref() == Some(wanted.as_str()) {
        "nvm-windows"
    } else {
        "系统 PATH"
    }
}

fn java_source(executable: Option<&Path>) -> &'static str {
    let Some(executable) = executable else {
        return "系统 PATH";
    };
    let Ok(home) = std::env::var("JAVA_HOME") else {
        return "系统 PATH";
    };
    let home = home.trim().trim_end_matches(['\\', '/']);
    if home.is_empty() {
        return "系统 PATH";
    }
    let path = executable.to_string_lossy().to_ascii_lowercase();
    if path.starts_with(&home.to_ascii_lowercase()) {
        "JAVA_HOME"
    } else {
        "系统 PATH"
    }
}

fn normalize_node_version(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_digit())
    {
        format!("v{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// Node 的偶数大版本算 LTS（18 / 20 / 22 …）；拿不准就不挂标签，别把 Current 冒充 LTS。
/// 目前不用：`node --version` 不告诉你是 LTS 还是 Current，靠大版本号猜会把刚发布的
/// 偶数版本标错（Node 26 在进 LTS 之前仍是 Current），所以前端那一格留空。
fn parse_java_version(line: &str) -> Option<String> {
    if let Some(start) = line.find('"') {
        if let Some(end) = line[start + 1..].find('"') {
            let value = line[start + 1..start + 1 + end].trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    let lower = line.to_ascii_lowercase();
    let index = lower.find("version ")?;
    let rest = line[index + "version ".len()..].trim();
    let token = rest.split_whitespace().next()?.trim_matches('"');
    (!token.is_empty()).then(|| token.to_string())
}

fn parse_javac_version(line: &str) -> Option<String> {
    parse_java_version(line).or_else(|| {
        line.split_whitespace()
            .last()
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty())
    })
}

fn java_tag(raw: Option<&str>) -> Option<String> {
    let raw = raw?.to_ascii_lowercase();
    if raw.contains("temurin") {
        Some("Temurin".into())
    } else if raw.contains("openjdk") {
        Some("OpenJDK".into())
    } else {
        Some("JDK".into())
    }
}

fn parse_python_version(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed
        .strip_prefix("Python ")
        .or_else(|| trimmed.strip_prefix("python "))?;
    rest.split_whitespace()
        .next()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn parse_pip_version(line: &str) -> Option<String> {
    let mut parts = line.split_whitespace();
    let first = parts.next()?;
    if !first.eq_ignore_ascii_case("pip") {
        return None;
    }
    parts.next().map(|token| token.to_string())
}

fn parse_mysql_version(line: &str) -> Option<String> {
    let index = line.find("Ver ")?;
    let rest = line[index + "Ver ".len()..].trim();
    rest.split_whitespace()
        .next()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn parse_redis_version(line: &str) -> Option<String> {
    let index = line.find("v=")?;
    let rest = &line[index + 2..];
    rest.split_whitespace()
        .next()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

/// MySQL 配置是 `key=value`；Redis 是 `key value`。两者都容忍注释、空行与引号。
fn parse_ini(text: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with(';')
            || line.starts_with('[')
        {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_matches(['"', '\'']).trim();
        if !key.is_empty() && !value.is_empty() {
            values.insert(key, value.to_string());
        }
    }
    values
}

fn parse_redis_config(text: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(value) = parts.next() else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_matches(['"', '\'']).trim();
        if !key.is_empty() && !value.is_empty() {
            values.insert(key, value.to_string());
        }
    }
    values
}

/// 配置里的相对路径按安装目录解析；顺手去掉 `.` 与多余分隔符，界面别显示 `E:\x\.\`。
fn resolve_path(root: &Path, value: &str) -> PathBuf {
    let raw = Path::new(value.trim());
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    joined.components().collect()
}

fn read_config(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

#[derive(Default)]
struct ServicePaths {
    work_dir: Option<String>,
    config_path: Option<String>,
    data_dir: Option<String>,
}

fn mysql_paths(executable: &Path) -> ServicePaths {
    let Some(bin) = executable.parent() else {
        return ServicePaths::default();
    };
    let root = if bin
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        bin.parent().unwrap_or(bin)
    } else {
        bin
    };
    let config = ["my.ini", "my.cnf"]
        .iter()
        .map(|name| root.join(name))
        .find(|path| path.is_file());
    let values = config
        .as_deref()
        .and_then(read_config)
        .map(|text| parse_ini(&text))
        .unwrap_or_default();
    let data_dir = values
        .get("datadir")
        .map(|value| resolve_path(root, value))
        .or_else(|| {
            let fallback = root.join("data");
            fallback.is_dir().then_some(fallback)
        });

    ServicePaths {
        work_dir: Some(root.to_string_lossy().into_owned()),
        config_path: path_text(config),
        data_dir: path_text(data_dir),
    }
}

fn redis_paths(executable: &Path) -> ServicePaths {
    let Some(dir) = executable.parent() else {
        return ServicePaths::default();
    };
    let config = ["redis.windows.conf", "redis.conf"]
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file());
    let values = config
        .as_deref()
        .and_then(read_config)
        .map(|text| parse_redis_config(&text))
        .unwrap_or_default();
    let data_dir = values
        .get("dir")
        .map(|value| resolve_path(dir, value))
        .or_else(|| Some(dir.to_path_buf()));

    ServicePaths {
        work_dir: Some(dir.to_string_lossy().into_owned()),
        config_path: path_text(config),
        data_dir: path_text(data_dir),
    }
}

fn service_paths(executable: &Path, id: &str) -> ServicePaths {
    match id {
        "mysql" => mysql_paths(executable),
        "redis" => redis_paths(executable),
        _ => ServicePaths::default(),
    }
}

fn service_version(executable: &Path, id: &str) -> Option<String> {
    let text = executable_version(executable, &["--version"])?;
    match id {
        "mysql" => parse_mysql_version(&text),
        "redis" => parse_redis_version(&text),
        _ => None,
    }
}

/// 把可执行文件的信息填进服务卡：版本、配置文件、数据目录、工作目录。
fn fill_service(service: &mut EnvService, executable: Option<PathBuf>, def: &ServiceDef) {
    let Some(executable) = executable else {
        return;
    };
    let paths = service_paths(&executable, def.id);
    service.version = service_version(&executable, def.id);
    service.executable = Some(executable.to_string_lossy().into_owned());
    service.config_path = paths.config_path;
    service.data_dir = paths.data_dir;
    service.work_dir = paths.work_dir;
}

fn scan_service(state: &EnvState, def: &ServiceDef) -> EnvService {
    let mut service = EnvService {
        id: def.id.into(),
        name: def.name.into(),
        port: def.port,
        state: "unknown".into(),
        pid: None,
        version: None,
        executable: None,
        config_path: None,
        data_dir: None,
        work_dir: None,
        uptime_secs: None,
        connections: None,
        note: None,
    };

    let check = match system::check_port(def.port) {
        Ok(check) => check,
        Err(err) => {
            service.note = Some(err);
            return service;
        }
    };

    if check.in_use {
        service.pid = check.pid;
        let process_name = check.process_name.as_deref().unwrap_or("");
        if !process_name.eq_ignore_ascii_case(def.process_name) {
            service.state = "conflict".into();
            service.note = Some(format!(
                "端口 {} 被 {} 占用",
                def.port,
                if process_name.is_empty() {
                    "其他进程"
                } else {
                    process_name
                }
            ));
            // 端口虽然被占，但如果之前记过这个服务装在哪，就把程序信息照常带出来；
            // 启动按钮会因为是冲突态而禁用，不会误起第二个实例。
            if let Some(executable) = remembered_executable(state, def.id) {
                fill_service(&mut service, Some(executable), def);
            }
            return service;
        }

        let executable = check
            .pid
            .and_then(system::process_image_path)
            .map(PathBuf::from)
            .filter(|path| path.is_file())
            .or_else(|| remembered_executable(state, def.id))
            .or_else(|| find_on_path(def.exe_name));
        if let Some(path) = executable.as_deref() {
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(def.exe_name))
            {
                remember_executable(state, def.id, path);
            }
        }
        fill_service(&mut service, executable, def);
        service.state = "running".into();
        service.uptime_secs = check
            .pid
            .and_then(proc::process_created_at)
            .map(|created| now_ms().saturating_sub(created) / 1000);
        service.connections = system::established_connections(def.port).ok();
        return service;
    }

    let executable = remembered_executable(state, def.id).or_else(|| find_on_path(def.exe_name));
    if let Some(path) = executable.as_deref() {
        remember_executable(state, def.id, path);
    }
    fill_service(&mut service, executable, def);
    if service.executable.is_some() {
        service.state = "stopped".into();
    } else {
        service.state = "missing".into();
        service.note = Some(format!("没有找到 {}，请选择程序", def.exe_name));
    }
    service
}

fn scan(state: &EnvState) -> EnvSnapshot {
    let arch = if std::env::consts::ARCH == "x86_64" {
        "x64"
    } else {
        std::env::consts::ARCH
    };

    // 三个运行时 + 两个服务各占一条探测线程：每一项都要起子进程，串起来最坏是十几秒。
    // 线程之间不共享可变状态（服务路径缓存有自己的锁），join 的结果一个都不丢。
    let (runtimes, services) = std::thread::scope(|scope| {
        let node = scope.spawn(|| scan_runtime("node", arch));
        let java = scope.spawn(|| scan_runtime("java", arch));
        let python = scope.spawn(|| scan_runtime("python", arch));
        let mysql = scope.spawn(|| scan_service(state, &SERVICES[0]));
        let redis = scope.spawn(|| scan_service(state, &SERVICES[1]));

        let runtimes = vec![
            node.join()
                .unwrap_or_else(|_| missing_runtime("node", "Node.js", arch)),
            java.join()
                .unwrap_or_else(|_| missing_runtime("java", "Java", arch)),
            python
                .join()
                .unwrap_or_else(|_| missing_runtime("python", "Python", arch)),
        ];
        let services = vec![
            mysql
                .join()
                .unwrap_or_else(|_| failed_service(&SERVICES[0], "探测线程异常退出")),
            redis
                .join()
                .unwrap_or_else(|_| failed_service(&SERVICES[1], "探测线程异常退出")),
        ];
        (runtimes, services)
    });

    EnvSnapshot {
        runtimes,
        services,
        scanned_at: now_ms(),
    }
}

fn failed_service(def: &ServiceDef, note: &str) -> EnvService {
    EnvService {
        id: def.id.into(),
        name: def.name.into(),
        port: def.port,
        state: "unknown".into(),
        pid: None,
        version: None,
        executable: None,
        config_path: None,
        data_dir: None,
        work_dir: None,
        uptime_secs: None,
        connections: None,
        note: Some(note.into()),
    }
}

#[tauri::command(async)]
pub fn env_scan(state: tauri::State<'_, EnvState>) -> Result<EnvSnapshot, String> {
    Ok(scan(state.inner()))
}

#[tauri::command(async)]
pub fn env_set_service_executable(
    state: tauri::State<'_, EnvState>,
    id: String,
    path: String,
) -> Result<EnvSnapshot, String> {
    let def = service_def(&id).ok_or_else(|| format!("不认识的服务：{id}"))?;
    let executable = PathBuf::from(path.trim());
    if !executable.is_file() {
        return Err(format!("找不到文件：{}", executable.display()));
    }
    let name = executable
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if !name.eq_ignore_ascii_case(def.exe_name) {
        return Err(format!(
            "选中的是 {name}，{} 需要的是 {}",
            def.name, def.exe_name
        ));
    }

    remember_executable(state.inner(), def.id, &executable);
    Ok(scan(state.inner()))
}

/// 脱离应用起一个常驻进程（环境页启动 MySQL / Redis 用）。
///
/// 只接受已存在的可执行文件；参数由渲染层构造，Rust 不解析命令行，路径里有空格也不怕。
#[tauri::command(async)]
pub fn env_spawn_detached(
    program: String,
    args: Vec<String>,
    cwd: Option<String>,
) -> Result<u32, String> {
    let program = program.trim();
    if program.is_empty() {
        return Err("没有指定可执行文件".into());
    }
    let executable = Path::new(program);
    if !executable.is_file() {
        return Err(format!("找不到程序：{program}"));
    }
    let dir = cwd.as_deref().map(Path::new).filter(|dir| dir.is_dir());
    proc::spawn_detached(program, &args, dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("workbench_env_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn versions_parse_from_real_tool_outputs() {
        assert_eq!(
            parse_mysql_version(
                "mysqld  Ver 8.4.2 for Win64 on x86_64 (MySQL Community Server - GPL)"
            ),
            Some("8.4.2".into())
        );
        assert_eq!(
            parse_redis_version(
                "Redis server v=5.0.14.1 sha=00000000:0 malloc=jemalloc-5.1.0 bits=64 build=abc"
            ),
            Some("5.0.14.1".into())
        );
        assert_eq!(
            parse_java_version("openjdk version \"17.0.12\" 2024-07-16"),
            Some("17.0.12".into())
        );
        assert_eq!(parse_python_version("Python 3.12.7"), Some("3.12.7".into()));
        assert_eq!(
            parse_pip_version("pip 24.2 from C:\\Python\\lib\\site-packages\\pip (python 3.12)"),
            Some("24.2".into())
        );
    }

    #[test]
    fn node_version_is_normalized() {
        assert_eq!(normalize_node_version("22.14.0"), "v22.14.0");
        assert_eq!(normalize_node_version("v20.11.0"), "v20.11.0");
    }

    #[test]
    fn mysql_paths_follow_the_ini() {
        let root = temp_dir("mysql_paths");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("mysqld.exe");
        std::fs::write(&exe, b"").unwrap();
        std::fs::write(
            root.join("my.ini"),
            "[mysqld]\ndatadir=E:/dbs/mysql\nport=3306\n",
        )
        .unwrap();

        let paths = mysql_paths(&exe);
        assert_eq!(
            paths.work_dir.as_deref(),
            Some(root.to_string_lossy().as_ref())
        );
        assert_eq!(
            paths.config_path.as_deref(),
            Some(root.join("my.ini").to_string_lossy().as_ref())
        );
        assert_eq!(paths.data_dir.as_deref(), Some("E:\\dbs\\mysql"));
    }

    #[test]
    fn redis_paths_resolve_relative_dir_and_data_dir() {
        let dir = temp_dir("redis_paths");
        let exe = dir.join("redis-server.exe");
        std::fs::write(&exe, b"").unwrap();
        std::fs::write(
            dir.join("redis.windows.conf"),
            "bind 127.0.0.1\r\nport 6379\r\ndir ./data\r\n",
        )
        .unwrap();

        let paths = redis_paths(&exe);
        assert_eq!(
            paths.work_dir.as_deref(),
            Some(dir.to_string_lossy().as_ref())
        );
        assert_eq!(
            paths.config_path.as_deref(),
            Some(dir.join("redis.windows.conf").to_string_lossy().as_ref())
        );
        assert_eq!(
            paths.data_dir.as_deref(),
            Some(dir.join("data").to_string_lossy().as_ref())
        );
    }

    #[test]
    fn config_parsers_ignore_comments_and_quotes() {
        let ini =
            parse_ini("# comment\n[mysqld]\ndatadir = \"E:/data\"\nlog-error=E:/data/err.log\n");
        assert_eq!(ini.get("datadir").map(String::as_str), Some("E:/data"));
        assert_eq!(
            ini.get("log-error").map(String::as_str),
            Some("E:/data/err.log")
        );

        let redis = parse_redis_config("# comment\nport 6379\ndir \"E:/redis\"\n");
        assert_eq!(redis.get("port").map(String::as_str), Some("6379"));
        assert_eq!(redis.get("dir").map(String::as_str), Some("E:/redis"));
    }

    #[test]
    fn unknown_service_is_rejected_before_touching_disk() {
        assert!(service_def("postgres").is_none());
    }

    /// 环境相关诊断：只在本机手动跑，看看真实装了什么、端口上是谁。
    /// `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml env::tests::diagnose_real_scan -- --ignored --nocapture`
    #[test]
    #[ignore = "环境相关诊断：cargo test -- --ignored --nocapture"]
    fn diagnose_real_scan() {
        let snapshot = scan(&EnvState::default());
        eprintln!("{snapshot:#?}");
    }
}
