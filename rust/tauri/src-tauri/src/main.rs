//! JoveDM Tauri 后端
//!
//! 职责:
//! 1. 启动共享代理引擎 (proxy, 0.0.0.0:7899)
//! 2. 通过 tauri::Channel 向前端推送日志事件 (traffic/vips_patched/error)
//! 3. 提供命令: get_lan_addr / copy_to_clipboard / open_log
//! 4. 启动时补写 player_settings.json (客户端 bug 修复)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use proxy::{ProxyEngine, UiLine};
use std::sync::Arc;
use tauri::{Emitter, Manager};

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LogEntry {
    text: String,
    tag: String,   // ok | hot | via | err | dim | info
    count: u64,    // 改写计数 (快照)
}

#[tauri::command]
fn get_addrs(state: tauri::State<AppState>) -> serde_json::Value {
    serde_json::json!({
        "local": format!("127.0.0.1:{}", proxy::PORT_GUI),
        "lan": state.lan.clone(),
    })
}

#[tauri::command]
fn open_log(app: tauri::AppHandle) {
    let dir = app.path().app_local_data_dir().unwrap_or_default();
    // 与代理日志落盘位置一致 (exe 同目录)
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    let path = exe_dir.join("vip_proxy_log.jsonl");
    if path.is_file() {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .spawn();
    }
    let _ = dir;
}

#[tauri::command]
fn get_snapshot(state: tauri::State<AppState>) -> serde_json::Value {
    let (count, lines) = state.engine.ui_snapshot();
    serde_json::json!({
        "count": count,
        "lines": lines.iter().map(|l| serde_json::json!({
            "text": l.0,
            "tag": l.1,
        })).collect::<Vec<_>>(),
    })
}

struct AppState {
    lan: Option<String>,
    engine: Arc<ProxyEngine>,
}

fn main() {
    // 压 WebView2 子进程: 无独立 GPU、无备用渲染器、限制 V8 堆
    // 须自带 wry 默认的 msWebOOUI/msPdfOOUI/msSmartScreenProtection
    const WV2_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion,SpareRendererForSitePerProcess,TranslateUI,AudioServiceOutOfProcess --enable-low-end-device-mode --disable-gpu --disable-gpu-compositing --disable-site-isolation-trials --renderer-process-limit=1 --js-flags=--max-old-space-size=48 --disable-background-networking --disable-component-update --disable-sync --disable-extensions --disable-plugins --mute-audio";
    std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", WV2_ARGS);

    // 代理引擎: PEM 与日志都放 exe 同目录 (与 Python 版一致)
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    let pem = std::fs::read(find_pem(&exe_dir)).expect("embedded_rsa.pem 未找到");
    let log_path = exe_dir.join("vip_proxy_log.jsonl");
    let engine = Arc::new(ProxyEngine::gui(&pem, log_path).expect("引擎初始化"));

    let lan = lan_addr();

    // 代理线程: 日志通过全局 AppHandle 转发到前端
    let eng = engine.clone();
    std::thread::spawn(move || {
        if let Ok(server) = tiny_http::Server::http(("0.0.0.0", proxy::PORT_GUI)) {
            for request in server.incoming_requests() {
                let e = eng.clone();
                std::thread::spawn(move || proxy::handle_request(&e, request));
            }
        }
    });

    fix_close_dialog();

    tauri::Builder::default()
        .manage(AppState { lan, engine: engine.clone() })
        .setup(move |app| {
            let handle = app.handle().clone();
            // UI 通道 → 前端事件 (主通道); 另有 get_snapshot 轮询兜底
            let (tx, rx) = std::sync::mpsc::channel::<UiLine>();
            engine.set_ui_sender(tx);
            std::thread::spawn(move || {
                for line in rx.iter() {
                    let count = proxy::REWRITE_COUNT.load(std::sync::atomic::Ordering::Relaxed);
                    let _ = handle.emit("proxy-log", LogEntry {
                        text: line.0,
                        tag: line.1.to_string(),
                        count,
                    });
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![get_addrs, get_snapshot, open_log])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

fn find_pem(exe_dir: &std::path::Path) -> std::path::PathBuf {
    for cand in [
        exe_dir.join("embedded_rsa.pem"),
        std::path::PathBuf::from("../../assets/embedded_rsa.pem"),
        std::path::PathBuf::from("../../../assets/embedded_rsa.pem"),
        std::path::PathBuf::from("../../../../assets/embedded_rsa.pem"),
    ] {
        if cand.is_file() {
            return cand;
        }
    }
    std::path::PathBuf::from("embedded_rsa.pem")
}

fn lan_addr() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    s.local_addr().ok().map(|a| format!("{}:{}", a.ip(), proxy::PORT_GUI))
}

/// 补写 player_settings.json (对齐 Python fix_close_dialog)
fn fix_close_dialog() {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let path = std::path::Path::new(&base).join("dmghg-rust/player_settings.json");
    let Ok(data) = std::fs::read_to_string(&path) else { return };
    let mut v: serde_json::Value = match serde_json::from_str(&data) {
        Ok(v) => v,
        Err(_) => return,
    };
    if v.get("closeActionConfirmed") == Some(&serde_json::Value::Bool(true)) {
        return;
    }
    v["closeAction"] = serde_json::Value::String("exit".into());
    v["closeActionConfirmed"] = serde_json::Value::Bool(true);
    if let Ok(pretty) = serde_json::to_string_pretty(&v) {
        let _ = std::fs::write(&path, pretty);
    }
}
