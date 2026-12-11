//! proxy — JoveDM 桌面代理引擎
//!
//! 职责与行为：
//! - 路由：*.cenmo.fun 按原 Host 直连；LEGACY_ORIGIN 透明改道 CDN；其余拼 UPSTREAM
//! - 备用链路：直连失败或 418 → 经预构建的 SERVER_PROXY Agent 借道重试一次
//! - 仅对 /pc/users/info 的 200 加密响应尝试 vips 外科手术补丁
//! - 响应头剥离 transfer-encoding/connection/content-length，由 tiny_http 重算 Content-Length
//! - 连接复用：持久化缓存直连与中转 ureq::Agent，避免逐请求重建连接池
//! - 有界并发：通过固定数量 worker 线程并行消费 tiny_http::Server::recv()
//! - 零轮询推送：日志产生时经 mpsc 发送 UiEvent 并立即触发唤醒回调（供 CPUI Waker 使用）
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use jcore::{load_private_key, surgical_vips_patch};
use serde_json::json;

pub const PORT_GUI: u16 = 7899;
pub const DEFAULT_WORKERS: usize = 16;
pub const UPSTREAM: &str = "175.178.11.16:7862";
pub const LEGACY_ORIGIN: &str = "175.178.11.16:7862";
pub const CDN_FALLBACK_HOST: &str = "bkbfdm.cenmo.fun";
pub const CDN_SUFFIX: &str = ".cenmo.fun";
pub const SERVER_PROXY: &str = "38.123.103.21:18000";

/// 改写计数（跨线程原子统计）
pub static REWRITE_COUNT: AtomicU64 = AtomicU64::new(0);

/// GUI 日志行的语义颜色标签
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogTag {
    Ok,
    Hot,
    Via,
    Err,
    Dim,
    Info,
}

/// GUI 日志窗口的一行（文本 + 语义标签）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiLine {
    pub text: String,
    pub tag: LogTag,
}

/// 代理向 GUI 推送的单次事件
#[derive(Clone, Debug)]
pub struct UiEvent {
    pub line: UiLine,
    pub rewrite_count: u64,
    pub patched: bool,
}

type UpstreamResponse = (u16, Vec<(String, String)>, Vec<u8>);

struct UiSink {
    tx: mpsc::Sender<UiEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

pub struct ProxyEngine {
    key: rsa::RsaPrivateKey,
    /// jsonl 落盘路径
    log_path: Option<PathBuf>,
    /// 直连复用客户端
    direct_agent: ureq::Agent,
    /// 备用中转复用客户端（测试模式为 None，永不触外网）
    proxy_agent: Option<ureq::Agent>,
    /// 零轮询 UI 推送槽
    ui_sink: Mutex<Option<UiSink>>,
    /// 日志文件写锁
    log_lock: Mutex<()>,
    /// 测试钩子：覆盖 UPSTREAM（生产代码为 None）
    upstream_override: Option<String>,
}

impl ProxyEngine {
    /// 桌面端代理引擎：复用直连 + 备用中转连接池
    pub fn gui(pem: &[u8], log_path: PathBuf) -> Result<Self, String> {
        let direct_agent = build_agent(None)?;
        let proxy_agent = Some(build_agent(Some(SERVER_PROXY))?);
        Ok(Self {
            key: load_private_key(pem)?,
            log_path: Some(log_path),
            direct_agent,
            proxy_agent,
            ui_sink: Mutex::new(None),
            log_lock: Mutex::new(()),
            upstream_override: None,
        })
    }

    /// 测试钩子：自定义本地上游且禁用备用外网中转
    #[doc(hidden)]
    pub fn with_upstream(pem: &[u8], upstream: &str, log_path: PathBuf) -> Result<Self, String> {
        Ok(Self {
            key: load_private_key(pem)?,
            log_path: Some(log_path),
            direct_agent: build_agent(None)?,
            proxy_agent: None,
            ui_sink: Mutex::new(None),
            log_lock: Mutex::new(()),
            upstream_override: Some(upstream.to_string()),
        })
    }

    /// 绑定零轮询 UI 事件通道与唤醒器
    pub fn set_ui_sink(&self, tx: mpsc::Sender<UiEvent>, wake: Arc<dyn Fn() + Send + Sync>) {
        *self.ui_sink.lock().unwrap() = Some(UiSink { tx, wake });
    }

    /// 主动向 UI 推送一条系统状态或错误消息（不写 jsonl）
    pub fn emit_ui_notice(&self, text: impl Into<String>, tag: LogTag) {
        let count = REWRITE_COUNT.load(Ordering::Relaxed);
        self.push_ui(
            UiEvent {
                line: UiLine {
                    text: text.into(),
                    tag,
                },
                rewrite_count: count,
                patched: false,
            },
        );
    }

    fn push_ui(&self, ev: UiEvent) {
        let guard = self.ui_sink.lock().unwrap();
        if let Some(sink) = guard.as_ref()
            && sink.tx.send(ev).is_ok()
        {
            (sink.wake)();
        }
    }

    /// jsonl 落盘 + UI 精简行（字段语义与既有日志对齐）
    fn log(&self, mut obj: serde_json::Value) {
        let ts = now_iso_cst();
        obj["ts"] = json!(ts);
        let line = obj.to_string();
        if let Some(path) = &self.log_path {
            let _g = self.log_lock.lock().unwrap();
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                use std::io::Write;
                let _ = writeln!(f, "{line}");
            }
        }

        let event = obj.get("event").and_then(|e| e.as_str()).unwrap_or("");
        let t8 = &ts[11..19];
        let (ui_line, patched) = match event {
            "traffic" => {
                let t = &obj["traffic"];
                let full_path = t["path"].as_str().unwrap_or("");
                let path = if full_path.chars().count() > 72 {
                    let cut: String = full_path.chars().take(69).collect();
                    format!("{cut}...")
                } else {
                    full_path.to_string()
                };
                let status = t["status"].as_i64().unwrap_or(0);
                let via = t["via"].as_str().unwrap_or("");
                let tag = if via == "via-server" {
                    LogTag::Via
                } else if status == 200 {
                    LogTag::Ok
                } else {
                    LogTag::Dim
                };
                let mark = if via == "via-server" { " [中转]" } else { "" };
                (
                    UiLine {
                        text: format!(
                            "{t8}  {:<6} {status:<3}{mark}  {path}",
                            t["method"].as_str().unwrap_or("")
                        ),
                        tag,
                    },
                    false,
                )
            }
            "vips_patched" => (
                UiLine {
                    text: format!("{t8}  PATCH  已注入 VIP 判定对象"),
                    tag: LogTag::Hot,
                },
                true,
            ),
            "error" => {
                let p = obj.get("path").and_then(|p| p.as_str()).unwrap_or("");
                let e = obj.get("error").and_then(|e| e.as_str()).unwrap_or("");
                (
                    UiLine {
                        text: format!(
                            "{t8}  ERROR  {}  {}",
                            p.chars().take(40).collect::<String>(),
                            e.chars().take(60).collect::<String>()
                        ),
                        tag: LogTag::Err,
                    },
                    false,
                )
            }
            _ => return,
        };

        let rewrite_count = REWRITE_COUNT.load(Ordering::Relaxed);
        self.push_ui(UiEvent {
            line: ui_line,
            rewrite_count,
            patched,
        });
    }

    /// 使用持久化 Agent 发起上游请求。4xx/5xx 视为正常响应返回。
    fn attempt(
        &self,
        agent: &ureq::Agent,
        url: &str,
        method: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<UpstreamResponse, String> {
        let mut req = agent.request(method, url);
        for (k, v) in headers {
            if matches!(
                k.to_lowercase().as_str(),
                "host" | "content-length" | "connection" | "proxy-connection"
            ) {
                continue;
            }
            req = req.set(k, v);
        }
        let sent = match body {
            Some(b) => req.send_bytes(b),
            None => req.call(),
        };
        let resp = match sent {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => r,
            Err(e) => return Err(e.to_string()),
        };
        let status = resp.status();
        let mut rheaders: Vec<(String, String)> = Vec::new();
        for name in resp.headers_names() {
            for v in resp.all(&name) {
                rheaders.push((name.clone(), v.to_string()));
            }
        }
        let mut buf = Vec::new();
        resp.into_reader()
            .take(50 * 1024 * 1024)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        Ok((status, rheaders, buf))
    }
}

fn build_agent(proxy: Option<&str>) -> Result<ureq::Agent, String> {
    let builder = ureq::AgentBuilder::new().timeout(Duration::from_secs(30));
    match proxy {
        Some(p) => {
            let px = ureq::Proxy::new(format!("http://{p}")).map_err(|e| e.to_string())?;
            Ok(builder.proxy(px).build())
        }
        None => Ok(builder.build()),
    }
}

/// 启动有界并发 HTTP 代理服务（阻塞当前线程，直到所有 worker 退出）
pub fn serve(engine: Arc<ProxyEngine>, bind: (&str, u16), workers: usize) -> Result<(), String> {
    let server = tiny_http::Server::http(bind).map_err(|e| format!("监听 {}:{} 失败: {e}", bind.0, bind.1))?;
    serve_server(engine, server, workers);
    Ok(())
}

/// 在已绑定的 `tiny_http::Server` 上启动固定数量 worker 线程（供测试或自定义绑定复用）
pub fn serve_server(engine: Arc<ProxyEngine>, server: tiny_http::Server, workers: usize) {
    let server = Arc::new(server);
    let n = workers.max(1);
    let mut handles = Vec::with_capacity(n);
    for _ in 0..n {
        let srv = Arc::clone(&server);
        let eng = Arc::clone(&engine);
        handles.push(std::thread::spawn(move || {
            while let Ok(req) = srv.recv() {
                handle_request(&eng, req);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
}

/// 当前东八区时间 ISO 秒级字符串（UTC+8）
fn now_iso_cst() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let secs = now.as_secs() as i64 + 8 * 3600;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}",
        h = rem / 3600,
        mi = rem % 3600 / 60,
        s = rem % 60
    )
}

/// 天数（自 1970-01-01）→ (年, 月, 日)（Howard Hinnant 算法）
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 极简 URL 拆分（代理式绝对 URI）：返回 (netloc, path?query)
fn url_split(u: &str) -> (String, String) {
    let after_scheme = u.split_once("://").map_or(u, |(_, rest)| rest);
    match after_scheme.find('/') {
        Some(i) => (after_scheme[..i].to_string(), after_scheme[i..].to_string()),
        None => (after_scheme.to_string(), "/".to_string()),
    }
}

/// 处理单次代理请求（消费 Request 所有权并写回响应）
pub fn handle_request(engine: &ProxyEngine, mut req: tiny_http::Request) {
    let method = req.method().as_str().to_string();
    let raw_url = req.url().to_string();

    // 本代理仅处理明文 HTTP，对 HTTPS CONNECT 隧道返回 501
    if method.eq_ignore_ascii_case("CONNECT") {
        let resp = tiny_http::Response::from_string("CONNECT not supported").with_status_code(501);
        let _ = req.respond(resp);
        return;
    }

    let body: Option<Vec<u8>> = {
        let len = req
            .headers()
            .iter()
            .find(|h| h.field.equiv("Content-Length"))
            .and_then(|h| h.value.as_str().parse::<usize>().ok())
            .unwrap_or(0);
        if len > 0 {
            let mut buf = vec![0u8; len];
            let _ = req.as_reader().read_exact(&mut buf);
            Some(buf)
        } else {
            None
        }
    };

    let req_headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .map(|h| {
            (
                h.field.as_str().as_str().to_string(),
                h.value.as_str().to_string(),
            )
        })
        .collect();
    let host_hdr = req_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| UPSTREAM.to_string());

    // 桌面路由三分支
    let is_proxy_style = raw_url.starts_with("http://") || raw_url.starts_with("https://");
    let (path, host) = if is_proxy_style {
        let u = url_split(&raw_url);
        (u.1, u.0)
    } else {
        (raw_url.clone(), host_hdr.clone())
    };
    let hname = host.split(':').next().unwrap_or("").to_lowercase();
    let upstream = engine.upstream_override.as_deref().unwrap_or(UPSTREAM);
    let url = if hname.ends_with(CDN_SUFFIX) {
        format!("http://{host}{path}")
    } else if host == LEGACY_ORIGIN {
        format!("http://{CDN_FALLBACK_HOST}{path}")
    } else {
        format!("http://{upstream}{path}")
    };

    // 第一跳：直连
    let mut via = "direct";
    let mut result = engine.attempt(
        &engine.direct_agent,
        &url,
        &method,
        &req_headers,
        body.as_deref(),
    );
    if let Err(e) = &result {
        engine.log(json!({
            "event": "direct_fail",
            "path": path,
            "error": e.chars().take(80).collect::<String>(),
        }));
    }

    // 第二跳：直连失败或 418 风控 → 借道中转
    let hit_418 = matches!(&result, Ok((418, _, _)));
    if (result.is_err() || hit_418)
        && let Some(proxy_agent) = &engine.proxy_agent
    {
        via = "via-server";
        result = engine.attempt(proxy_agent, &url, &method, &req_headers, body.as_deref());
        if let Err(e) = &result {
            engine.log(json!({
                "event": "error",
                "path": path,
                "error": format!("中转链路失败: {}", e.chars().take(80).collect::<String>()),
            }));
            result = Ok((502, Vec::new(), Vec::new()));
        }
    }

    let (status, rheaders, mut rbody) = match result {
        Ok(v) => v,
        Err(_) => (502, Vec::new(), Vec::new()),
    };

    // traffic 日志（resp_body 截前 20000 字符，lossy UTF-8）
    let preview: String = String::from_utf8_lossy(&rbody).chars().take(20000).collect();
    let req_headers_json: serde_json::Value = req_headers
        .iter()
        .map(|(k, v)| json!({ k.clone(): v }))
        .collect::<Vec<_>>()
        .into();
    let resp_headers_json: serde_json::Value = rheaders
        .iter()
        .map(|(k, v)| json!({ k.clone(): v }))
        .collect::<Vec<_>>()
        .into();
    engine.log(json!({
        "event": "traffic",
        "traffic": {
            "method": method,
            "path": path,
            "status": status,
            "via": via,
            "resp_body": preview,
            "req_headers": req_headers_json,
            "resp_headers": resp_headers_json,
        }
    }));

    // 补丁挂钩：/pc/users/info 200 且形如加密信封
    let path_only = path.split('?').next().unwrap_or("");
    if path_only == "/pc/users/info"
        && status == 200
        && let Ok(txt) = std::str::from_utf8(&rbody)
        && txt.contains('.')
        && txt.len() > 400
        && let Some(nb) = surgical_vips_patch(txt, &engine.key)
    {
        REWRITE_COUNT.fetch_add(1, Ordering::Relaxed);
        engine.log(json!({ "event": "vips_patched" }));
        rbody = nb.into_bytes();
    }

    // 响应写回：剥离传输头，由 tiny_http 自动填充 Content-Length
    let mut resp = tiny_http::Response::from_data(rbody).with_status_code(status);
    for (k, v) in &rheaders {
        if matches!(
            k.to_lowercase().as_str(),
            "transfer-encoding" | "connection" | "content-length"
        ) {
            continue;
        }
        if let Ok(hv) = tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()) {
            resp = resp.with_header(hv);
        }
    }
    let _ = req.respond(resp);
}
