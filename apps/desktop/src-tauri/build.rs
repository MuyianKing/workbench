fn main() {
    inject_oauth_credentials();

    // 应用清单：release 档才注入 requireAdministrator（见 app.manifest 与 docs/modules/float-ball.md）。
    // debug 不注入：`cargo test` 会把同一个 bin 目标编成测试进程，清单要是要求管理员，
    // 那个测试进程在普通终端里就起不来；开发态要看排行，用管理员终端跑 dev 即可。
    //
    // **app.manifest 里只许有 ASCII**：RC 编资源时按系统 ANSI 代码页转码，中文注释会变成 GBK
    // 字节，而清单声明还是 UTF-8 —— Windows 解析清单失败，exe 直接报「并行配置不正确」
    // （0x8007000D 风格，实测 14001，2026-12-06 踩过）。说明写在这里或文档里，别写进清单。
    println!("cargo:rerun-if-changed=app.manifest");
    let release = std::env::var("PROFILE").map(|profile| profile == "release").unwrap_or(false);
    let windows = if release {
        tauri_build::WindowsAttributes::new().app_manifest(include_str!("app.manifest"))
    } else {
        tauri_build::WindowsAttributes::new()
    };
    let attributes = tauri_build::Attributes::new().windows_attributes(windows);
    tauri_build::try_build(attributes).expect("tauri-build 失败");
}

/// 把 OAuth 应用凭据送进编译产物（见 oauth.rs）。
///
/// 来源二选一：`oauth.local.json`（开发者本地，**不入库**）优先，没有就退回
/// `oauth.example.json`（入库的模板，值全是空的）。
///
/// **为什么绕一圈写进 OUT_DIR，而不是直接 `include_str!("../oauth.local.json")`**：
/// 后者在文件不存在时是编译错误，而「刚 clone 下来、还没注册 OAuth 应用」必须仍然能编译 ——
/// 那种构建里登录按钮显示「未内置凭据」即可，不该连编都编不过。
fn inject_oauth_credentials() {
    let dir = std::path::PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR 未设置"),
    );
    let local = dir.join("oauth.local.json");
    let example = dir.join("oauth.example.json");

    // 只盯存在的那个文件：cargo 对「被盯但不存在的路径」每次构建都判脏（cargo 1.98 实测），
    // build script 一脏，整个 bin 就跟着重编重链 —— 表现是 pnpm dev 零改动也要全量构建。
    // 删除 local 会触发（被盯的文件没了算变更）；唯一不触发的是凭空新建——
    // 第一次建 oauth.local.json 后随手保存一个 Rust 文件再构建即可。
    println!("cargo:rerun-if-changed={}", example.display());
    if local.is_file() {
        println!("cargo:rerun-if-changed={}", local.display());
    }

    let source = if local.is_file() { local.clone() } else { example };

    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR 未设置"))
        .join("oauth.json");
    std::fs::copy(&source, &out)
        .unwrap_or_else(|err| panic!("复制 {} 失败: {err}", source.display()));
}
