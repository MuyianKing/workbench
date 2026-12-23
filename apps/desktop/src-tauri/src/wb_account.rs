//! 账号模型与落盘。
//!
//! **这里只有数据和它的读写**，不发请求、不管调度、不碰护栏 —— 那些在各自的模块里。
//! 原项目把账号、鉴权、计费、池、护栏全塞进一个 4200 行的文件，改一处要读四千行，
//! 这类耦合不复刻。
//!
//! 落盘形态与上游生态一致（一账号一文件 `<uid>.json`，`camelCase` 键），
//! 这样以后要跟原项目的导出文件互相认，不用写转换层。
//!
//! token 是明文的。与客户端自己、与原项目都一致；真正的密钥保护（DPAPI）留给后续，
//! 文档里写明这件事，而不是假装它已加密。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::common::{now_secs, sanitize_uid};
use crate::wb_identity::Identity;
use crate::wb_jwt;
use crate::wb_upstream;

/// 提前多久算「该续期了」。上游 refresh token 有效期很长，access token 到期前
/// 留出十分钟，够一次网络往返。
pub const REFRESH_SKEW_SECS: i64 = 600;

/// 一次 token 授予（登录或续期的响应体）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenGrant {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// 秒
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub domain: String,
}

/// 一个模型上的额度用完标记。
///
/// 上游的限额是**按模型**的（code 6004：同一个号这个模型 429、换个模型照样能用），
/// 所以它不能和整号的 [`Account::quota_exhausted_at`] 混成一个字段。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelQuota {
    pub model: String,
    /// Unix 秒
    pub exhausted_at: i64,
    /// 预计恢复的时刻（Unix 秒）。总是大于 `exhausted_at`
    pub resets_at: i64,
}

/// 一个账号。持久化字段之外的东西一律不写盘（`#[serde(skip)]`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub uid: String,
    #[serde(default)]
    pub nickname: String,
    /// `X-Domain` 用。空则回落到规范值
    #[serde(default)]
    pub domain: String,
    /// 出站身分。默认桌面端
    #[serde(default)]
    pub product: Identity,
    #[serde(default)]
    pub enterprise_id: String,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// Unix 秒
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub added_at: i64,
    /// `oauth` / `import` —— 只用于界面展示来源
    #[serde(default)]
    pub source: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 手动权重，1..=100。多号轮转时的优先级（数大的先用）
    #[serde(default = "default_weight")]
    pub weight: u8,
    /// 最早一笔积分包的到期时刻（Unix 秒）。0 = 没有已知到期（无期限 / 没查过 / 已过期）
    ///
    /// 查余额时写回（`wb_gateway_credits`），选号时当**第一关键字**：
    /// 谁家的流量先作废就先花谁家的。它是派生数据，不是用户配置。
    #[serde(default)]
    pub credit_expires_at: i64,
    #[serde(default)]
    pub note: String,
    /// 额度用完的时刻（Unix 秒）。0 = 没标记
    #[serde(default)]
    pub quota_exhausted_at: i64,
    /// 预计恢复的时刻（Unix 秒）。0 = 不知道，按 [`crate::wb_quota::QUOTA_COOLDOWN_SECS`] 算
    #[serde(default)]
    pub quota_resets_at: i64,
    /// 按模型记的额度用完标记（上游 code 6004）。只挡列表里那些模型
    #[serde(default)]
    pub quota_models: Vec<ModelQuota>,

    /// 运行时：续期失败过、需要重新登录。不写盘 —— 重启后重试一次比记住"过期"更有用
    #[serde(skip)]
    pub token_expired: bool,
    /// 上游回 401（token 本地没到期但已被吊销），这个号不再参与自动选号。
    /// 显式查余额 / 刷新积分时先试续期，成功就把标记清掉；与 `enabled` 分开，
    /// 免得自动打标把用户的启停偏好改掉。
    #[serde(default)]
    pub auth_failed: bool,
}

fn default_true() -> bool {
    true
}

fn default_weight() -> u8 {
    1
}

impl Account {
    /// 新建一个账号（登录成功后调用）。
    #[allow(dead_code)] // S2 接入前还没有调用方
    pub fn from_grant(uid: &str, grant: &TokenGrant, nickname: &str) -> Self {
        let mut account = Self {
            uid: uid.to_string(),
            nickname: nickname.to_string(),
            domain: grant.domain.clone(),
            product: Identity::default(),
            enterprise_id: String::new(),
            access_token: grant.access_token.clone(),
            refresh_token: grant.refresh_token.clone(),
            expires_at: 0,
            added_at: now_secs(),
            source: "oauth".to_string(),
            enabled: true,
            weight: 1,
            credit_expires_at: 0,
            note: String::new(),
            quota_exhausted_at: 0,
            quota_resets_at: 0,
            quota_models: Vec::new(),
            token_expired: false,
            auth_failed: false,
        };
        account.absorb_grant(grant);
        account
    }

    /// 吃下一份授予：更新三个 token 字段，并顺手把企业 id、uid 兜底填上。
    pub fn absorb_grant(&mut self, grant: &TokenGrant) {
        if !grant.access_token.trim().is_empty() {
            self.access_token = grant.access_token.clone();
        }
        if !grant.refresh_token.trim().is_empty() {
            self.refresh_token = grant.refresh_token.clone();
        }
        if !grant.domain.trim().is_empty() {
            self.domain = grant.domain.clone();
        }
        // expires_in 是相对秒；为 0 时退回 token 自己的 exp
        self.expires_at = if grant.expires_in > 0 {
            now_secs() + grant.expires_in
        } else {
            self.token_expiry_from_jwt().unwrap_or(0)
        };
        if self.uid.trim().is_empty() {
            if let Some(claims) = wb_jwt::claims(&self.access_token) {
                self.uid = claims.subject;
            }
        }
        if self.enterprise_id.trim().is_empty() {
            if let Some(claims) = wb_jwt::claims(&self.access_token) {
                self.enterprise_id = claims.enterprise_id;
            }
        }
        self.token_expired = false;
        self.auth_failed = false;
    }

    /// token 自带的过期时间。解析不出就是 None。
    pub fn token_expiry_from_jwt(&self) -> Option<i64> {
        wb_jwt::claims(&self.access_token)
            .map(|claims| claims.expires_at)
            .filter(|value| *value > 0)
    }

    /// 要不要续期。`expires_at` 为 0（不知道）时按"要续"处理 ——
    /// 宁可在请求前多跑一次续期，也别拿着可能过期的 token 去打上游。
    pub fn needs_refresh(&self) -> bool {
        self.expires_at <= 0 || now_secs() + REFRESH_SKEW_SECS >= self.expires_at
    }

    /// 能不能拿去发请求。
    pub fn is_ready(&self) -> bool {
        self.enabled
            && !self.token_expired
            && !self.auth_failed
            && !self.access_token.trim().is_empty()
    }

    /// 上游把 token 判失效（HTTP 401）时打标：这个号不再参与自动选号，
    /// 但 `enabled` 保持原样（用户偏好不被自动改写）。
    pub fn mark_auth_failed(&mut self) {
        self.auth_failed = true;
    }

    /// token 已换成新的一份（续期或重新登录），清掉 401 标记。
    pub fn clear_auth_failed(&mut self) -> bool {
        if self.auth_failed {
            self.auth_failed = false;
            return true;
        }
        false
    }

    /// 额度标记是否还在生效。标记过期后自动失效，不写盘 —— 下次真正选号时再看一遍即可。
    pub fn quota_blocked(&self, now: i64) -> bool {
        self.quota_exhausted_at > 0 && now < self.quota_until()
    }

    /// 额度的恢复时刻（Unix 秒）。没标记是 0；记了恢复时间就用它，否则标记 + 24 小时。
    pub fn quota_until(&self) -> i64 {
        if self.quota_exhausted_at <= 0 {
            return 0;
        }
        if self.quota_resets_at > self.quota_exhausted_at {
            self.quota_resets_at
        } else {
            self.quota_exhausted_at + crate::wb_quota::QUOTA_COOLDOWN_SECS
        }
    }

    /// 现在能不能被选去发请求（整号口径）：token 可用、且整个号不在额度冷却里。
    /// 具体某个模型还要再过 [`Self::is_available_for`]。
    pub fn is_available(&self, now: i64) -> bool {
        self.is_ready() && !self.quota_blocked(now)
    }

    /// 打上「额度用完」标记。`resets_at` 为 0 时按 24 小时算（见 [`Self::quota_until`]）。
    pub fn mark_quota_exhausted(&mut self, now: i64, resets_at: i64) {
        self.quota_exhausted_at = now;
        self.quota_resets_at = resets_at.max(0);
    }

    /// 清掉额度标记。返回是否真的清掉了（调用方据此决定要不要写盘）。
    pub fn clear_quota(&mut self) -> bool {
        let changed = self.quota_exhausted_at > 0 || self.quota_resets_at > 0;
        self.quota_exhausted_at = 0;
        self.quota_resets_at = 0;
        changed
    }

    /// 这个模型现在能不能用：整个号可用，且这个模型不在额度冷却里。
    pub fn is_available_for(&self, model: &str, now: i64) -> bool {
        self.is_available(now) && !self.model_blocked(model, now)
    }

    /// 这个模型是否还在额度冷却里。过期就是自动失效，不写盘。
    pub fn model_blocked(&self, model: &str, now: i64) -> bool {
        self.quota_models
            .iter()
            .any(|item| item.model == model && now < item.resets_at)
    }

    /// 还在生效的按模型标记。
    pub fn model_quotas(&self, now: i64) -> impl Iterator<Item = &ModelQuota> {
        self.quota_models.iter().filter(move |item| now < item.resets_at)
    }

    /// 给一个模型打上「额度用完」。同一个模型重复打标就是刷新时刻；
    /// `resets_at` 早于现在（或为 0）按 24 小时兜底。
    pub fn mark_model_exhausted(&mut self, model: &str, now: i64, resets_at: i64) {
        // 先把过期的摘掉：模型清单是有限集，但上游改口径时旧条目不该一直留着
        self.quota_models.retain(|item| now < item.resets_at);
        let resets_at = if resets_at > now {
            resets_at
        } else {
            now + crate::wb_quota::QUOTA_COOLDOWN_SECS
        };
        match self.quota_models.iter_mut().find(|item| item.model == model) {
            Some(item) => {
                item.exhausted_at = now;
                item.resets_at = resets_at;
            }
            None => self.quota_models.push(ModelQuota {
                model: model.to_string(),
                exhausted_at: now,
                resets_at,
            }),
        }
    }

    /// 清掉所有按模型的标记。返回是否真的动过。
    pub fn clear_model_quota(&mut self) -> bool {
        if self.quota_models.is_empty() {
            return false;
        }
        self.quota_models.clear();
        true
    }

    /// `X-Domain` 的生效值：账号自己记的优先，否则上游的规范域。
    #[allow(dead_code)] // S2 接入前还没有调用方
    pub fn effective_domain(&self) -> String {
        wb_upstream::effective_domain(&self.domain)
    }

    /// 显示名：没有昵称就用 uid 前 8 位。
    pub fn label(&self) -> String {
        if self.nickname.trim().is_empty() {
            self.uid.chars().take(8).collect()
        } else {
            self.nickname.clone()
        }
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let path = account_path(dir, &self.uid)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| format!("建账号目录失败: {err}"))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|err| format!("序列化账号失败: {err}"))?;
        crate::fs_util::write_atomic(&path, text.as_bytes())
    }
}

/// 账号文件的落点。uid 先过白名单 —— 它来自上游响应，直接拼路径会被路径穿越利用
/// （`../../evil` 这种）。
pub fn account_path(dir: &Path, uid: &str) -> Result<PathBuf, String> {
    let safe = sanitize_uid(uid).ok_or_else(|| format!("uid 含非法字符，拒绝落盘：{uid:?}"))?;
    Ok(dir.join(format!("{safe}.json")))
}

/// 旧账号文件里记过 `realm`。现在只接国内版，见到非国内版的值就跳过 ——
/// 把国际版账号当成国内版去发请求，只会拿到一串 401，用户还看不出是为什么。
#[derive(Deserialize)]
struct LegacyRealm {
    #[serde(default)]
    realm: String,
}

/// 目录里的全部账号，按添加时间排。坏文件跳过并记一行 —— 一个坏文件不该让整池起不来。
pub fn load_all(dir: &Path) -> Vec<Account> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut accounts: Vec<Account> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // 旧格式才有 realm；新格式没有这个字段，读出来是空串
        let legacy = serde_json::from_str::<LegacyRealm>(&text)
            .map(|probe| probe.realm)
            .unwrap_or_default();
        if !legacy.is_empty() && legacy != "codebuddy" {
            crate::error_log::warn(
                "网关账号",
                format!("跳过非国内版账号文件 {}（realm={legacy}）", path.display()),
            );
            continue;
        }
        match serde_json::from_str::<Account>(&text) {
            Ok(account) => accounts.push(account),
            Err(err) => {
                crate::error_log::warn(
                    "网关账号",
                    format!("跳过坏账号文件 {}：{err}", path.display()),
                );
            }
        }
    }
    accounts.sort_by_key(|account| account.added_at);
    accounts
}

#[allow(dead_code)] // S2 的单账号命令用
pub fn load(dir: &Path, uid: &str) -> Option<Account> {
    let path = account_path(dir, uid).ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

#[allow(dead_code)] // S2 的删除命令用
pub fn delete(dir: &Path, uid: &str) -> Result<(), String> {
    let path = account_path(dir, uid)?;
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("删除账号失败: {err}")),
    }
}

/// 账号导出内容的格式标识。导入时按它认「这段 JSON 是不是 TBuddy 的账号」。
pub const EXPORT_KIND: &str = "workbench-gateway-accounts";
pub const EXPORT_VERSION: u32 = 1;
/// 粘贴进来的那段 JSON 的大小上限。正常一份账号导出只有几 KB，
/// 定个闸只是别让一段异常内容把内存拉满。
const MAX_IMPORT_BYTES: usize = 1 << 20;

/// 导出文件的外壳。`kind` / `version` 让导入能拒绝贴错的那一段，
/// 以后格式真要变也留了升级位。
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportFile {
    kind: String,
    version: u32,
    exported_at: i64,
    accounts: Vec<ExportAccount>,
}

/// 一份导出账号。**只放能搬走的东西**：凭据、身份与偏好。
/// 额度标记、积分到期这些是本机瞬时状态，换一台机器应当重新查。
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportAccount {
    uid: String,
    #[serde(default)]
    nickname: String,
    #[serde(default)]
    domain: String,
    #[serde(default = "default_product")]
    product: String,
    #[serde(default)]
    enterprise_id: String,
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_at: i64,
    #[serde(default)]
    added_at: i64,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_weight")]
    weight: u8,
    #[serde(default)]
    note: String,
}

fn default_product() -> String {
    Identity::default().as_str().to_string()
}

impl ExportAccount {
    fn of(account: &Account) -> Self {
        Self {
            uid: account.uid.clone(),
            nickname: account.nickname.clone(),
            domain: account.domain.clone(),
            product: account.product.as_str().to_string(),
            enterprise_id: account.enterprise_id.clone(),
            access_token: account.access_token.clone(),
            refresh_token: account.refresh_token.clone(),
            expires_at: account.expires_at,
            added_at: account.added_at,
            enabled: account.enabled,
            weight: account.weight,
            note: account.note.clone(),
        }
    }
}

/// 把账号池导成一段 JSON 字符串，交给用户自己保管（密码管理器之类）。
pub fn export_accounts(accounts: &[Account]) -> Result<String, String> {
    let file = ExportFile {
        kind: EXPORT_KIND.to_string(),
        version: EXPORT_VERSION,
        exported_at: now_secs(),
        accounts: accounts.iter().map(ExportAccount::of).collect(),
    };
    serde_json::to_string_pretty(&file).map_err(|err| format!("生成导出内容失败: {err}"))
}

/// 解析一段导出的 JSON 并转回账号。校验全部做完才返回，调用方可以放心先解析再落盘。
pub fn parse_import(text: &str) -> Result<Vec<Account>, String> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err("导入内容太大（上限 1 MiB）".into());
    }
    let file: ExportFile = serde_json::from_str(text)
        .map_err(|err| format!("导入内容不是 TBuddy 账号导出文件：{err}"))?;
    if file.kind != EXPORT_KIND {
        return Err(format!("这不是 TBuddy 账号的导出内容（kind={}）", file.kind));
    }
    if file.version > EXPORT_VERSION {
        return Err(format!(
            "导出内容版本太新（v{}），请先升级应用",
            file.version
        ));
    }
    if file.accounts.is_empty() {
        return Err("导入内容里没有账号".into());
    }

    let now = now_secs();
    let mut seen = std::collections::HashSet::new();
    let mut accounts = Vec::with_capacity(file.accounts.len());
    for (index, item) in file.accounts.into_iter().enumerate() {
        let uid = sanitize_uid(&item.uid)
            .ok_or_else(|| format!("第 {} 个账号的 uid 不合法：{:?}", index + 1, item.uid))?;
        if !seen.insert(uid.clone()) {
            return Err(format!("导出内容里有重复的账号：{uid}"));
        }
        if item.access_token.trim().is_empty() {
            return Err(format!("账号 {uid} 缺少 accessToken"));
        }
        accounts.push(Account {
            uid,
            nickname: item.nickname,
            domain: item.domain,
            product: Identity::parse(&item.product).unwrap_or_default(),
            enterprise_id: item.enterprise_id,
            access_token: item.access_token,
            refresh_token: item.refresh_token,
            expires_at: item.expires_at,
            added_at: if item.added_at > 0 { item.added_at } else { now },
            source: "import".to_string(),
            enabled: item.enabled,
            weight: item.weight.clamp(1, 100),
            credit_expires_at: 0,
            note: item.note,
            quota_exhausted_at: 0,
            quota_resets_at: 0,
            quota_models: Vec::new(),
            token_expired: false,
            auth_failed: false,
        });
    }
    Ok(accounts)
}


#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wb-account-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample() -> Account {
        Account {
            uid: "u-1".into(),
            nickname: "小明".into(),
            domain: "copilot.tencent.com".into(),
            product: Identity::Workbuddy,
            enterprise_id: String::new(),
            access_token: "tok".into(),
            refresh_token: "ref".into(),
            expires_at: now_secs() + 3600,
            added_at: now_secs(),
            source: "oauth".into(),
            enabled: true,
            weight: 1,
            credit_expires_at: 0,
            note: String::new(),
            quota_exhausted_at: 0,
            quota_resets_at: 0,
            quota_models: Vec::new(),
            token_expired: false,
            auth_failed: false,
        }
    }

    #[test]
    fn 落盘再读回一致() {
        let dir = temp_dir("roundtrip");
        let account = sample();
        account.save(&dir).unwrap();

        let loaded = load(&dir, "u-1").unwrap();
        assert_eq!(loaded.uid, account.uid);
        assert_eq!(loaded.product, Identity::Workbuddy);
        assert_eq!(loaded.access_token, "tok");
        assert_eq!(loaded.nickname, "小明");
        assert_eq!(loaded.effective_domain(), "copilot.tencent.com");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 落盘键名是_camel_case_且不含运行时字段() {
        let dir = temp_dir("keys");
        sample().save(&dir).unwrap();
        let text = std::fs::read_to_string(account_path(&dir, "u-1").unwrap()).unwrap();
        assert!(text.contains("\"accessToken\""));
        assert!(text.contains("\"enterpriseId\""));
        assert!(!text.contains("tokenExpired"), "运行时字段不该写盘");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uid_白名单挡住路径穿越() {
        assert!(sanitize_uid("92af3923-a7cb-49e3-af38-a8f39398ae14").is_some());
        assert!(sanitize_uid("../../evil").is_none());
        assert!(sanitize_uid("a b").is_none());
        assert!(sanitize_uid("").is_none());
        assert!(sanitize_uid(&"x".repeat(65)).is_none());
        assert!(account_path(Path::new("/tmp"), "../evil").is_err());
    }

    #[test]
    fn 坏文件被跳过而不是拖垮整池() {
        let dir = temp_dir("broken");
        sample().save(&dir).unwrap();
        std::fs::write(dir.join("broken.json"), "{ 这不是 json").unwrap();
        std::fs::write(dir.join("ignored.txt"), "x").unwrap();
        let accounts = load_all(&dir);
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].uid, "u-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 额度标记到期后自动失效() {
        let mut account = sample();
        account.mark_quota_exhausted(1_000, 1_000 + 600);
        assert!(account.quota_blocked(1_000));
        assert!(account.quota_blocked(1_599));
        assert!(!account.quota_blocked(1_600));

        // token 本身可用，标记期内不进池子；到期后回来
        assert!(account.is_ready());
        assert!(!account.is_available(1_200));
        assert!(account.is_available(1_600));
    }

    #[test]
    fn 没给恢复时间就按二十四小时() {
        let mut account = sample();
        account.mark_quota_exhausted(10_000, 0);
        assert_eq!(
            account.quota_until(),
            10_000 + crate::wb_quota::QUOTA_COOLDOWN_SECS
        );
        assert!(account.quota_blocked(10_000 + 86_399));
        assert!(!account.quota_blocked(10_000 + 86_400));
    }

    #[test]
    fn 清额度标记只清一次() {
        let mut account = sample();
        assert!(!account.clear_quota(), "本来就没标记");
        account.mark_quota_exhausted(1_000, 0);
        assert!(account.clear_quota());
        assert_eq!(account.quota_exhausted_at, 0);
        assert_eq!(account.quota_resets_at, 0);
        assert!(!account.quota_blocked(1_001));
    }

    #[test]
    fn 额度字段会落盘() {
        let dir = temp_dir("quota");
        let mut account = sample();
        account.mark_quota_exhausted(1_700_000_000, 1_700_003_600);
        account.mark_model_exhausted("deepseek-v4.1-flash", 1_700_000_000, 1_700_003_600);
        account.save(&dir).unwrap();
        let loaded = load(&dir, "u-1").unwrap();
        assert_eq!(loaded.quota_exhausted_at, 1_700_000_000);
        assert_eq!(loaded.quota_resets_at, 1_700_003_600);
        assert_eq!(loaded.quota_models.len(), 1);
        assert_eq!(loaded.quota_models[0].model, "deepseek-v4.1-flash");
        assert_eq!(loaded.quota_models[0].resets_at, 1_700_003_600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 按模型的标记只挡那一个模型() {
        let mut account = sample();
        account.mark_model_exhausted("deepseek", 1_000, 1_600);

        assert!(!account.is_available_for("deepseek", 1_200), "标记期内这个模型不可用");
        assert!(account.is_available_for("glm-5.3-flash", 1_200), "别的模型照常可用");
        assert!(!account.model_blocked("deepseek", 1_600), "到期自动失效");
        assert!(account.is_available_for("deepseek", 1_600));
    }

    #[test]
    fn 按模型的标记没给恢复时间就按二十四小时() {
        let mut account = sample();
        account.mark_model_exhausted("deepseek", 10_000, 0);
        assert_eq!(
            account.quota_models[0].resets_at,
            10_000 + crate::wb_quota::QUOTA_COOLDOWN_SECS
        );
        // 同一个模型再打一次是刷新时刻，不是加一条
        account.mark_model_exhausted("deepseek", 20_000, 21_000);
        assert_eq!(account.quota_models.len(), 1);
        assert_eq!(account.quota_models[0].exhausted_at, 20_000);
        assert_eq!(account.quota_models[0].resets_at, 21_000);
    }

    #[test]
    fn 过期的按模型标记不再算数并会被新标记清掉() {
        let mut account = sample();
        account.mark_model_exhausted("old", 1_000, 2_000);
        account.mark_model_exhausted("new", 3_000, 4_000);
        assert_eq!(account.quota_models.len(), 1, "过期的那条在打新标时被摘掉");
        assert_eq!(account.quota_models[0].model, "new");
        assert!(account.clear_model_quota());
        assert!(account.quota_models.is_empty());
        assert!(!account.clear_model_quota(), "空的时候不算动过");
    }

    #[test]
    fn 续期判定的边界() {
        let mut account = sample();
        account.expires_at = now_secs() + 3600;
        assert!(!account.needs_refresh());

        account.expires_at = now_secs() + REFRESH_SKEW_SECS - 5;
        assert!(account.needs_refresh(), "进入提前量就要续");

        account.expires_at = 0;
        assert!(account.needs_refresh(), "不知道过期时间就按要续处理");
    }

    #[test]
    fn 只有启用的号能发请求() {
        let mut account = sample();
        assert!(account.is_ready());

        account.enabled = false;
        assert!(!account.is_ready());

        account.enabled = true;
        account.token_expired = true;
        assert!(!account.is_ready());

        account.token_expired = false;
        account.access_token.clear();
        assert!(!account.is_ready());
    }

    #[test]
    fn 吃授予时更新三个字段并清掉过期标记() {
        let mut account = sample();
        account.token_expired = true;
        account.absorb_grant(&TokenGrant {
            access_token: "new".into(),
            refresh_token: "new-ref".into(),
            expires_in: 3600,
            domain: "copilot.tencent.com".into(),
        });
        assert_eq!(account.access_token, "new");
        assert_eq!(account.refresh_token, "new-ref");
        assert!(!account.token_expired);
        assert!(account.expires_at > now_secs() + 3000);
    }

    #[test]
    fn 载入时跳过旧国际版账号() {
        let dir = temp_dir("legacy-intl");
        sample().save(&dir).unwrap();

        // 同一份账号加上旧的 realm 标记，模拟国际版时代留下的文件
        let path = account_path(&dir, "u-1").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value["realm"] = serde_json::Value::String("workbuddy".into());
        std::fs::write(&path, value.to_string()).unwrap();

        assert!(load_all(&dir).is_empty(), "国际版账号不该被当国内版载入");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 没有昵称时用_uid_前缀当标签() {
        let mut account = sample();
        account.nickname.clear();
        account.uid = "92af3923-a7cb".into();
        assert_eq!(account.label(), "92af3923");
    }

    #[test]
    fn 删除不存在的账号不算错() {
        let dir = temp_dir("delete");
        assert!(delete(&dir, "nope").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn exported_value() -> serde_json::Value {
        let text = export_accounts(&[sample()]).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn 导出再导入保住凭据与偏好() {
        let mut account = sample();
        account.weight = 7;
        account.note = "备用".into();
        account.credit_expires_at = 123;
        account.mark_quota_exhausted(1_000, 2_000);

        let text = export_accounts(&[account]).unwrap();
        let parsed = parse_import(&text).unwrap();
        assert_eq!(parsed.len(), 1);
        let item = &parsed[0];
        assert_eq!(item.uid, "u-1");
        assert_eq!(item.access_token, "tok");
        assert_eq!(item.refresh_token, "ref");
        assert_eq!(item.product, Identity::Workbuddy);
        assert_eq!(item.weight, 7);
        assert_eq!(item.note, "备用");
        assert_eq!(item.source, "import", "导入的号按来源标成 import");
        // 本机瞬时状态不跟着搬
        assert_eq!(item.credit_expires_at, 0);
        assert_eq!(item.quota_exhausted_at, 0);
        assert!(item.quota_models.is_empty());
        assert!(!item.token_expired);
        assert!(!item.auth_failed, "本机鉴权失败标记不跟着搬");
    }

    #[test]
    fn 导出内容不含额度与运行时字段() {
        let mut account = sample();
        account.mark_quota_exhausted(1_000, 2_000);
        account.credit_expires_at = 123;
        account.token_expired = true;
        let text = export_accounts(&[account]).unwrap();
        for key in [
            "quotaExhaustedAt",
            "quotaResetsAt",
            "quotaModels",
            "creditExpiresAt",
            "tokenExpired",
            "authFailed",
        ] {
            assert!(!text.contains(key), "导出内容不该含 {key}");
        }
        assert!(text.contains("\"accessToken\""));
    }

    #[test]
    fn 鉴权失败标记不进池子_续期后清掉并落盘() {
        let dir = temp_dir("auth-failed");
        let mut account = sample();
        account.mark_auth_failed();
        assert!(account.auth_failed);
        assert!(!account.is_ready(), "鉴权失败时不再参与自动选号");
        assert_eq!(account.save(&dir), Ok(()));

        let loaded = load_all(&dir);
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].auth_failed, "标记要跨重启保留");

        // 拿到新 token 即清标
        let mut restored = loaded[0].clone();
        restored.absorb_grant(&TokenGrant {
            access_token: "fresh".into(),
            refresh_token: "ref".into(),
            expires_in: 3600,
            domain: String::new(),
        });
        assert!(!restored.auth_failed);
        assert!(restored.is_ready());
        assert_eq!(restored.save(&dir), Ok(()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 导入拒绝错_kind_与版本过高() {
        let mut value = exported_value();
        value["kind"] = "some-other-accounts".into();
        let error = parse_import(&value.to_string()).unwrap_err();
        assert!(error.contains("不是 TBuddy 账号"), "{error}");

        let mut value = exported_value();
        value["version"] = 2.into();
        let error = parse_import(&value.to_string()).unwrap_err();
        assert!(error.contains("版本太新"), "{error}");
    }

    #[test]
    fn 导入拒绝缺_token_非法_uid_与重复号() {
        let mut value = exported_value();
        value["accounts"][0]["accessToken"] = "".into();
        let error = parse_import(&value.to_string()).unwrap_err();
        assert!(error.contains("accessToken"), "{error}");

        let mut value = exported_value();
        value["accounts"][0]["uid"] = "../evil".into();
        let error = parse_import(&value.to_string()).unwrap_err();
        assert!(error.contains("uid 不合法"), "{error}");

        let mut value = exported_value();
        let duplicate = value["accounts"][0].clone();
        value["accounts"].as_array_mut().unwrap().push(duplicate);
        let error = parse_import(&value.to_string()).unwrap_err();
        assert!(error.contains("重复"), "{error}");

        let mut value = exported_value();
        value["accounts"] = serde_json::Value::Array(Vec::new());
        let error = parse_import(&value.to_string()).unwrap_err();
        assert!(error.contains("没有账号"), "{error}");
    }

    #[test]
    fn 导入容忍认不出的身份并把权重收进范围() {
        let mut value = exported_value();
        value["accounts"][0]["product"] = "unknown-client".into();
        value["accounts"][0]["weight"] = 250.into();
        let parsed = parse_import(&value.to_string()).unwrap();
        assert_eq!(parsed[0].product, Identity::Workbuddy);
        assert_eq!(parsed[0].weight, 100);
    }
}
