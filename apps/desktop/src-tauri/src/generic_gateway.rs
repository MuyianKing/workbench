//! 通用网关的生命周期、状态与 Tauri 命令。
//!
//! 服务清单与监听句柄装在一个 `Arc<Mutex<Inner>>` 里（没有模块级全局变量）。
//! 处理函数拿到的只是快照：锁内 clone 服务与密钥，网络在锁外 —— 与 TBuddy 网关
//! 2026-11-13 那条 IPC 卡死的教训同一条规矩。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::generic_provider::{self, Provider, ProviderView};
use crate::relay_core;
use crate::wb_server::{self, Server};

pub use crate::relay_core::Access;

/// 界面状态。不用 `relay_core::Status`（那是账号池口径：accounts / ready），
/// 这里只有服务，字段叫 providers / enabled 才不会在界面上被误读成账号数。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub running: bool,
    pub port: u16,
    pub base_url: Option<String>,
    pub providers: usize,
    pub enabled: usize,
    pub auto_start: bool,
}

/// 默认端口：TBuddy 17878、历史 Qoder 17879，通用网关用 17880。
pub const DEFAULT_PORT: u16 = 17880;

#[derive(Default)]
struct Inner {
    server: Option<Server>,
    loaded: bool,
    providers: HashMap<String, Provider>,
    api_key: String,
}

/// Tauri managed state。Clone 只是 `Arc` 克隆，交给监听线程用。
#[derive(Default, Clone)]
pub struct Gateway {
    inner: Arc<Mutex<Inner>>,
}

pub fn load_config() -> relay_core::Config {
    relay_core::load_config(crate::paths::proxy_settings_file(), DEFAULT_PORT)
}

pub fn save_config(config: &relay_core::Config) -> Result<(), String> {
    relay_core::save_config(crate::paths::proxy_settings_file(), config)
}

fn ensure_key() -> Result<String, String> {
    relay_core::ensure_key(crate::paths::proxy_settings_file(), DEFAULT_PORT)
}

impl Gateway {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, String> {
        self.inner
            .lock()
            .map_err(|_| "通用网关状态被上一次失败污染了，重启应用即可".to_string())
    }

    fn ensure_loaded(inner: &mut Inner) {
        if inner.loaded {
            return;
        }
        inner.providers = generic_provider::load().providers;
        inner.loaded = true;
    }

    /// 启动监听。已在跑就直接返回当前端口（幂等）。
    pub fn start(&self, port: u16) -> Result<u16, String> {
        let mut inner = self.lock()?;
        if let Some(server) = inner.server.as_ref() {
            return Ok(server.port());
        }
        Self::ensure_loaded(&mut inner);
        inner.api_key = ensure_key()?;

        let shared = Arc::clone(&self.inner);
        let handler: wb_server::Handler = relay_core::handler(move |request: &wb_server::Request| {
            // 锁内只取快照：网络在锁外，长请求不堵住界面命令
            let (providers, key) = {
                let inner = relay_core::lock_or_recover(&shared);
                (inner.providers.clone(), inner.api_key.clone())
            };
            crate::generic_router::route(
                request,
                &crate::generic_router::Router {
                    providers: &providers,
                    api_key: &key,
                },
            )
        });
        relay_core::start(&mut inner.server, port, handler)
    }

    pub fn stop(&self) -> Result<(), String> {
        let mut inner = self.lock()?;
        relay_core::stop(&mut inner.server);
        Ok(())
    }

    pub fn status(&self) -> Result<Status, String> {
        let mut inner = self.lock()?;
        Self::ensure_loaded(&mut inner);
        let config = load_config();
        Ok(Status {
            running: inner.server.is_some(),
            port: relay_core::running_port(&inner.server, config.port),
            base_url: relay_core::base_url(&inner.server),
            providers: inner.providers.len(),
            enabled: inner.providers.values().filter(|provider| provider.enabled).count(),
            auto_start: config.auto_start,
        })
    }

    pub fn access(&self) -> Result<Access, String> {
        let mut inner = self.lock()?;
        if inner.api_key.is_empty() {
            inner.api_key = ensure_key()?;
        }
        let config = load_config();
        Ok(Access {
            base_url: wb_server::api_base(relay_core::running_port(&inner.server, config.port)),
            api_key: inner.api_key.clone(),
            models: Vec::new(),
        })
    }

    pub fn rotate_key(&self) -> Result<String, String> {
        let mut config = load_config();
        config.api_key = relay_core::new_key();
        save_config(&config)?;
        let mut inner = self.lock()?;
        inner.api_key = config.api_key.clone();
        Ok(config.api_key)
    }

    pub fn providers(&self) -> Result<Vec<ProviderView>, String> {
        let mut inner = self.lock()?;
        Self::ensure_loaded(&mut inner);
        Ok(inner
            .providers
            .values()
            .map(|provider| ProviderView {
                name: provider.name.clone(),
                label: provider.label.clone(),
                base_url: provider.base_url.clone(),
                api_format: provider.api_format.clone(),
                enabled: provider.enabled,
                key_set: crate::credentials::read(&generic_provider::credential_name(&provider.name)).is_some(),
                models: provider.models.clone(),
            })
            .collect())
    }

    fn persist(inner: &Inner) -> Result<(), String> {
        let file = generic_provider::ProvidersFile {
            providers: inner.providers.clone(),
        };
        generic_provider::save(&file)
    }

    pub fn provider_add(
        &self,
        name: String,
        label: String,
        base_url: String,
        api_format: String,
    ) -> Result<Vec<ProviderView>, String> {
        if !generic_provider::valid_name(&name) {
            return Err("服务名只收小写字母、数字与连字符（不超过 32 位）".into());
        }
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
            return Err("Base URL 要以 http:// 或 https:// 开头".into());
        }
        if api_format != "openai-completions" {
            return Err("通用网关目前只接 openai-completions 形态".into());
        }
        let mut inner = self.lock()?;
        Self::ensure_loaded(&mut inner);
        if inner.providers.contains_key(&name) {
            return Err(format!("服务 {name} 已经存在"));
        }
        inner.providers.insert(
            name.clone(),
            Provider {
                name,
                label,
                base_url,
                api_format,
                enabled: true,
                models: Vec::new(),
            },
        );
        Self::persist(&inner)?;
        drop(inner);
        self.providers()
    }

    pub fn provider_remove(&self, name: &str) -> Result<Vec<ProviderView>, String> {
        let mut inner = self.lock()?;
        Self::ensure_loaded(&mut inner);
        inner.providers.remove(name);
        Self::persist(&inner)?;
        drop(inner);
        // 凭据不在这里删：用户可能只是暂时移出清单，Key 留在凭据管理器里
        self.providers()
    }

    pub fn provider_set_enabled(&self, name: &str, enabled: bool) -> Result<Vec<ProviderView>, String> {
        let mut inner = self.lock()?;
        Self::ensure_loaded(&mut inner);
        let Some(provider) = inner.providers.get_mut(name) else {
            return Err(format!("没有服务 {name}"));
        };
        provider.enabled = enabled;
        Self::persist(&inner)?;
        drop(inner);
        self.providers()
    }

    /// 从上游拉模型目录并落盘。网络在锁外，拿着快照去请求，回来再合回 models。
    pub fn models_refresh(&self, name: &str) -> Result<Vec<String>, String> {
        let snapshot = {
            let mut inner = self.lock()?;
            Self::ensure_loaded(&mut inner);
            inner.providers.get(name).cloned()
        };
        let provider = snapshot.ok_or_else(|| format!("没有服务 {name}"))?;
        let models = crate::generic_relay::fetch_models(&provider)?;
        let mut inner = self.lock()?;
        if let Some(provider) = inner.providers.get_mut(name) {
            provider.models = models.clone();
            Self::persist(&inner)?;
        }
        Ok(models)
    }
}

// ---------- Tauri 命令 ----------

#[tauri::command(async)]
pub fn wb_proxy_status(state: tauri::State<'_, Gateway>) -> Result<Status, String> {
    state.status()
}

#[tauri::command(async)]
pub fn wb_proxy_start(state: tauri::State<'_, Gateway>, port: u16) -> Result<u16, String> {
    if port < 1024 {
        return Err("端口要大于 1023（低端口段需要管理员权限）".into());
    }
    let bound = state.start(port)?;
    let mut config = load_config();
    config.port = bound;
    save_config(&config)?;
    Ok(bound)
}

#[tauri::command(async)]
pub fn wb_proxy_stop(state: tauri::State<'_, Gateway>) -> Result<(), String> {
    state.stop()
}

#[tauri::command(async)]
pub fn wb_proxy_auto_start_set(enabled: bool) -> Result<(), String> {
    let mut config = load_config();
    config.auto_start = enabled;
    save_config(&config)
}

#[tauri::command(async)]
pub fn wb_proxy_access(state: tauri::State<'_, Gateway>) -> Result<Access, String> {
    state.access()
}

#[tauri::command(async)]
pub fn wb_proxy_rotate_key(state: tauri::State<'_, Gateway>) -> Result<String, String> {
    state.rotate_key()
}

#[tauri::command(async)]
pub fn wb_proxy_providers(state: tauri::State<'_, Gateway>) -> Result<Vec<ProviderView>, String> {
    state.providers()
}

#[tauri::command(async)]
pub fn wb_proxy_provider_add(
    state: tauri::State<'_, Gateway>,
    name: String,
    label: String,
    base_url: String,
    api_format: String,
) -> Result<Vec<ProviderView>, String> {
    state.provider_add(name, label, base_url, api_format)
}

#[tauri::command(async)]
pub fn wb_proxy_provider_remove(
    state: tauri::State<'_, Gateway>,
    name: String,
) -> Result<Vec<ProviderView>, String> {
    state.provider_remove(&name)
}

#[tauri::command(async)]
pub fn wb_proxy_provider_set_enabled(
    state: tauri::State<'_, Gateway>,
    name: String,
    enabled: bool,
) -> Result<Vec<ProviderView>, String> {
    state.provider_set_enabled(&name, enabled)
}

#[tauri::command(async)]
pub fn wb_proxy_key_set(name: String, secret: String) -> Result<(), String> {
    if !generic_provider::valid_name(&name) {
        return Err("服务名不合法".into());
    }
    crate::credentials::store(&generic_provider::credential_name(&name), secret.trim())
}

#[tauri::command(async)]
pub fn wb_proxy_key_clear(name: String) -> Result<(), String> {
    crate::credentials::remove(&generic_provider::credential_name(&name))
}

#[tauri::command(async)]
pub fn wb_proxy_models_refresh(
    state: tauri::State<'_, Gateway>,
    name: String,
) -> Result<Vec<String>, String> {
    state.models_refresh(&name)
}

/// 预设列表给界面直接渲染（名字 / 显示名 / 地址）。
#[tauri::command]
pub fn wb_proxy_presets() -> Vec<generic_provider::PresetView> {
    generic_provider::PRESETS
        .iter()
        .map(|(name, label, base)| generic_provider::PresetView {
            name: (*name).into(),
            label: (*label).into(),
            base_url: (*base).into(),
        })
        .collect()
}
