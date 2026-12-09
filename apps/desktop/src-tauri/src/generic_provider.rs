//! 通用网关的服务配置：provider 模型、两个预设、配置文件与模型目录缓存。
//!
//! 这一层是纯数据 + 文件 I/O，不碰网络、不碰网关监听，单测直接覆盖。
//! 服务名既是路由前缀（`/<name>/v1/...`），也是凭据目标名的一段，
//! 所以收敛到「小写字母 / 数字 / 连字符」，与 AI 助手页的服务名同一规矩。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::fs_util;

/// 预设只填地址与形态，不内置模型清单 —— 清单由用户点「获取列表」从端点拉。
/// 两条地址与 AI 助手页的 `AI_PROVIDER_PRESETS` 同源（DeepSeek / OpenCode Zen）。
/// 预设给界面渲染的一格：名字 / 显示名 / 地址。
// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetView {
    pub name: String,
    pub label: String,
    pub base_url: String,
}

pub const PRESETS: [(&str, &str, &str); 2] = [
    ("deepseek", "DeepSeek", "https://api.deepseek.com/v1"),
    ("opencode", "OpenCode Zen", "https://opencode.ai/zen/go/v1"),
];

/// 一个上游服务。`models` 是上次从端点拉下来的缓存，没拉过就是空表。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub name: String,
    pub label: String,
    pub base_url: String,
    /// 目前只接 `openai-completions`；留字段是为了以后接别的形态时不用改文件结构。
    pub api_format: String,
    pub enabled: bool,
    pub models: Vec<String>,
}

/// 落到 `data/wb-proxy/providers.json` 的形状。用 map 而不是 Vec，读写都按名字找。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersFile {
    #[serde(default)]
    pub providers: HashMap<String, Provider>,
}

/// 界面看到的 provider：不含任何密钥，密钥只在凭据管理器里。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    pub name: String,
    pub label: String,
    pub base_url: String,
    pub api_format: String,
    pub enabled: bool,
    pub key_set: bool,
    pub models: Vec<String>,
}

fn providers_file() -> std::path::PathBuf {
    crate::paths::proxy_dir().join("providers.json")
}

pub fn load() -> ProvidersFile {
    let Ok(text) = std::fs::read_to_string(providers_file()) else {
        return ProvidersFile::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save(file: &ProvidersFile) -> Result<(), String> {
    if let Some(parent) = providers_file().parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("建通用网关目录失败：{err}"))?;
    }
    let text = serde_json::to_string_pretty(file)
        .map_err(|err| format!("序列化通用网关服务失败：{err}"))?;
    fs_util::write_atomic(&providers_file(), text.as_bytes())
}

/// 服务名合法性：同时用于路由前缀与凭据目标，别放宽。
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// 拼接端点：`{baseUrl}/chat/completions` 与 `{baseUrl}/models`。
/// baseUrl 可能带 `/v1`，也可能带尾斜杠，统一在这里收口。
pub fn endpoint(base_url: &str, path: &str) -> String {
    format!("{}/{}", base_url.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// 凭据管理器目标名：`Workbench/gateway/<name>/token`，与 AI 助手页那套分开。
pub fn credential_name(name: &str) -> String {
    format!("gateway/{name}")
}

/// 从 `{baseUrl}/models` 的回包里抠模型 id。认 OpenAI 的 `data` 与常见别名，
/// 每条只取 `id` 字段，没有就丢掉。
pub fn parse_models(value: &serde_json::Value) -> Vec<String> {
    let list = value
        .get("data")
        .or_else(|| value.get("models"))
        .and_then(serde_json::Value::as_array)
        .or_else(|| value.as_array());
    let Some(list) = list else {
        return Vec::new();
    };
    let mut out: Vec<String> = list
        .iter()
        .filter_map(|item| item.get("id").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 服务名只收小写数字连字符() {
        for name in ["deepseek", "opencode-go", "a1"] {
            assert!(valid_name(name), "{name}");
        }
        for name in ["", "DeepSeek", "a_b", "a b", "has.dot"] {
            assert!(!valid_name(name), "{name}");
        }
    }

    #[test]
    fn 端点拼接吃掉重复的斜杠() {
        assert_eq!(
            endpoint("https://api.deepseek.com/v1/", "/chat/completions"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(endpoint("https://x/v1", "models"), "https://x/v1/models");
    }

    #[test]
    fn 模型目录认多种回包形状() {
        let value = serde_json::json!({"data": [{"id": "b"}, {"id": "a"}, {"id": "b"}, {}]});
        assert_eq!(parse_models(&value), vec!["a", "b"]);
        let value = serde_json::json!([{"id": "x"}]);
        assert_eq!(parse_models(&value), vec!["x"]);
        assert!(parse_models(&serde_json::json!({"nope": 1})).is_empty());
    }

    #[test]
    fn 预设地址不带尾斜杠() {
        for (name, _, base) in PRESETS {
            assert!(valid_name(name));
            assert!(!base.ends_with('/'));
            assert!(base.starts_with("https://"));
        }
    }
}
