//! 通用网关的路由表：按路径前缀分厂商，不碰任何账号池与协议翻译。
//!
//! 形如 `/<provider>/v1/chat/completions`、`/<provider>/v1/models`；
//! 全局 `/v1/models` 回所有启用服务的模型合集（带 `owned_by` 标明厂商）。
//! 鉴权与 `/health` 旁路的口径跟 `wb_router` 一致，但这里不绑 `wb_account::Account`。

use std::collections::HashMap;

use crate::common::key_tail;
use crate::generic_provider::{self, Provider};
use crate::generic_relay;
use crate::wb_server::{Request, Response};

/// 路由需要的一切都在一份快照里；网络在锁外，这里只读。
pub struct Router<'a> {
    pub providers: &'a HashMap<String, Provider>,
    pub api_key: &'a str,
}

pub fn route(request: &Request, router: &Router<'_>) -> Response {
    let path = request.path.trim_end_matches('/');
    let path = if path.is_empty() { "/" } else { path };

    if (request.method.as_str(), path) == ("GET", "/health") {
        return health(router.providers);
    }
    if !router.api_key.trim().is_empty() && !key_matches(request, router.api_key) {
        let expected = key_tail(router.api_key);
        let supplied = supplied_key(request);
        let supplied = if supplied.is_empty() {
            "未带".to_string()
        } else {
            key_tail(supplied)
        };
        return Response::error(
            401,
            "invalid_api_key",
            &format!(
                "缺少或错误的 API Key：请在请求头带 Authorization: Bearer <网关密钥>（当前密钥末四位 {expected}；请求带的密钥末四位 {supplied}）"
            ),
        );
    }

    match (request.method.as_str(), path) {
        ("GET", "/v1/models" | "/models") => all_models(router.providers),
        ("GET", "/") => Response::text(200, "workbench generic gateway"),
        (method, path) => {
            // 只认 /<provider>/v1/{chat/completions,models} 与 /<provider>/{chat/completions,models}
            let Some((name, rest)) = path.strip_prefix('/').and_then(|p| p.split_once('/')) else {
                return not_found(method, path);
            };
            let provider = match router.providers.get(name) {
                Some(provider) if provider.enabled => provider,
                _ => return not_found(method, path),
            };
            let tail = rest.strip_prefix("v1/").unwrap_or(rest);
            match (method, tail) {
                ("GET", "models") => provider_models(provider),
                ("POST", "chat/completions" | "completions") => {
                    chat(request, provider, name)
                }
                _ => not_found(method, path),
            }
        }
    }
}

fn not_found(method: &str, path: &str) -> Response {
    Response::error(404, "not_found", &format!("没有这条路由：{method} {path}"))
}

fn supplied_key(request: &Request) -> &str {
    let bearer = request
        .header("authorization")
        .and_then(|value| value.split_once(' '))
        .map(|(scheme, rest)| (scheme.eq_ignore_ascii_case("bearer"), rest.trim()))
        .filter(|(is_bearer, _)| *is_bearer)
        .map(|(_, rest)| rest);
    bearer.or_else(|| request.header("x-api-key")).unwrap_or("")
}

fn key_matches(request: &Request, expected: &str) -> bool {
    let supplied = supplied_key(request);
    supplied.len() == expected.len() && supplied == expected
}

fn health(providers: &HashMap<String, Provider>) -> Response {
    let enabled = providers.values().filter(|provider| provider.enabled).count();
    Response::json(&serde_json::json!({
        "ok": true,
        "providers": providers.len(),
        "enabled": enabled,
    }))
}

fn provider_models(provider: &Provider) -> Response {
    let data: Vec<serde_json::Value> = provider
        .models
        .iter()
        .map(|id| serde_json::json!({"id": id, "object": "model", "owned_by": provider.name}))
        .collect();
    Response::json(&serde_json::json!({"object": "list", "data": data}))
}

fn all_models(providers: &HashMap<String, Provider>) -> Response {
    let mut data: Vec<serde_json::Value> = providers
        .values()
        .filter(|provider| provider.enabled)
        .flat_map(|provider| {
            provider.models.iter().map(move |id| {
                serde_json::json!({"id": id, "object": "model", "owned_by": provider.name})
            })
        })
        .collect();
    data.sort_by(|a, b| {
        let a = (a["owned_by"].as_str().unwrap_or(""), a["id"].as_str().unwrap_or(""));
        let b = (b["owned_by"].as_str().unwrap_or(""), b["id"].as_str().unwrap_or(""));
        a.cmp(&b)
    });
    Response::json(&serde_json::json!({"object": "list", "data": data}))
}

fn chat(request: &Request, provider: &Provider, name: &str) -> Response {
    let value: serde_json::Value = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(err) => return Response::error(400, "invalid_request", &format!("请求体不是合法 JSON：{err}")),
    };
    let model = value
        .get("model")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    if model.is_empty() {
        return Response::error(400, "invalid_request", "请求体缺少 model 字段");
    }
    let key = match crate::credentials::read(&generic_provider::credential_name(name)) {
        Some(key) => key,
        None => {
            return Response::error(
                503,
                "provider_not_configured",
                &format!("服务 {name} 还没配 API Key，请先在通用网关页填上"),
            )
        }
    };
    let url = generic_provider::endpoint(&provider.base_url, "chat/completions");
    let stream = value
        .get("stream")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let started = std::time::Instant::now();
    let handle = generic_relay::spawn(generic_relay::Call {
        url,
        api_key: key,
        body: request.body.clone(),
    });
    let response = generic_relay::response(handle, stream, model, started);
    // 请求日志留痕：不落 token、不落 key（末四位也不落），只记路由与结果。
    // 用 stderr 而不是 error_log：正常请求不是错误，不污染错误日志。
    eprintln!(
        "[通用网关] {name} {} status={} {}ms",
        if stream { "stream" } else { "sync" },
        response.status,
        started.elapsed().as_millis()
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wb_server::Body;

    fn request(method: &str, path: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            query: String::new(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn providers() -> HashMap<String, Provider> {
        let mut map = HashMap::new();
        map.insert(
            "deepseek".into(),
            Provider {
                name: "deepseek".into(),
                label: "DeepSeek".into(),
                base_url: "https://api.deepseek.com/v1".into(),
                api_format: "openai-completions".into(),
                enabled: true,
                models: vec!["deepseek-chat".into()],
            },
        );
        map
    }

    #[test]
    fn 探活公开且不列服务细节() {
        let router = Router { providers: &providers(), api_key: "wbg-x" };
        let response = route(&request("GET", "/health"), &router);
        assert_eq!(response.status, 200);
        let Body::Bytes(bytes) = response.body else { panic!("不该是流") };
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["ok"], true);
        assert!(value.get("baseUrl").is_none());
    }

    #[test]
    fn 鉴权沿用同一把钥匙() {
        let providers = providers();
        let router = Router { providers: &providers, api_key: "wbg-x" };
        assert_eq!(route(&request("GET", "/v1/models"), &router).status, 401);
        let mut req = request("GET", "/v1/models");
        req.headers = vec![("authorization".into(), "Bearer wbg-x".into())];
        assert_eq!(route(&req, &router).status, 200);
    }

    #[test]
    fn 模型列表按前缀分流() {
        let router = Router { providers: &providers(), api_key: "" };
        let response = route(&request("GET", "/deepseek/v1/models"), &router);
        assert_eq!(response.status, 200);
        let Body::Bytes(bytes) = response.body else { panic!("不该是流") };
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["data"][0]["id"], "deepseek-chat");
        assert_eq!(value["data"][0]["owned_by"], "deepseek");
    }

    #[test]
    fn 未知服务与未知路由都是_404() {
        let router = Router { providers: &providers(), api_key: "" };
        assert_eq!(route(&request("GET", "/nope/v1/models"), &router).status, 404);
        assert_eq!(route(&request("GET", "/deepseek/v1/nope"), &router).status, 404);
    }
}
