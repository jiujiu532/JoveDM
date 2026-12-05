//! proxy — 共享代理引擎
//!
//! 行为对齐 Python 版 (vip_proxy_gui.py / sakura_server.py):
//! - 路由: *.cenmo.fun 按原 Host 直连; LEGACY_ORIGIN 透明改道 CDN; 其余拼 UPSTREAM
//! - 备用链路: 直连失败或 418 → 经 SERVER_PROXY 借道重试一次 (仅 GUI 版)
//! - 仅对 /pc/users/info 的 200 加密响应尝试 vips 外科手术补丁
//! - 响应头剥离 transfer-encoding/connection/content-length, 重算 Content-Length
//! - jsonl 日志: traffic / vips_patched / direct_fail / error 事件, 字段名与 Python 一致
use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use jcore::{load_private_key, surgical_vips_patch};
use serde_json::json;

pub const PORT_GUI: u16 = 7899;
pub const PORT_SERVER: u16 = 18000;
pub const UPSTREAM: &str = "175.178.11.16:7862";
pub const LEGACY_ORIGIN: &str = "175.178.11.16:7862";
pub const CDN_FALLBACK_HOST: &str = "bkbfdm.cenmo.fun";
pub const CDN_SUFFIX: &str = ".cenmo.fun";
pub const SERVER_PROXY: &str = "38.123.103.21:18000";

/// 改写计数（跨线程原子统计, UI 直接读取）
pub static REWRITE_COUNT: AtomicU64 = AtomicU64::new(0);

/// GUI 日志窗口的一行 (文本, 颜色 tag)
#[derive(Clone, Debug)]
pub struct UiLine(pub String, pub &'static str);

pub struct ProxyEngine {
    key: rsa::RsaPrivateKey,
    /// jsonl 落盘路径
    log_path: Option<std::path::PathBuf>,
    /// GUI 版备用链路; None = 服务器版 (不借道)
    server_proxy: Option<String>,
    /// 服务器版 Host 白名单; None = GUI 版 (不限)
    allowed_hosts: Option<HashSet<(String, Option<u16>)>>,
    /// UI 通知通道
    ui_tx: Mutex<Option<std::sync::mpsc::Sender<UiLine>>>,
    /// 最近 UI 行 (界面轮询回看, 避免事件漏订)
    ui_lines: Mutex<Vec<UiLine>>,
    log_lock: Mutex<()>,
    /// 测试钩子: 覆盖 UPSTREAM (生产代码为 None)
    upstream_override: Option<String>,
}

impl ProxyEngine {
    /// GUI 版引擎: 7899、备用链路、无白名单
    pub fn gui(pem: &[u8], log_path: std::path::PathBuf) -> Result<Self, String> {
        Ok(Self {
            key: load_private_key(pem)?,
            log_path: Some(log_path),
            server_proxy: Some(SERVER_PROXY.to_string()),
            allowed_hosts: None,
            ui_tx: Mutex::new(None),
            ui_lines: Mutex::new(Vec::new()),
            log_lock: Mutex::new(()),
            upstream_override: None,
        })
    }

    /// 服务器版引擎: 18000、白名单、无备用链路
    pub fn server(pem: &[u8], log_path: std::path::PathBuf) -> Result<Self, String> {
        let mut hosts = HashSet::new();
        hosts.insert(("175.178.11.16".to_string(), Some(7862u16)));
        hosts.insert(("bkbfdm.cenmo.fun".to_string(), Some(80u16)));
        hosts.insert(("bkbfdm.cenmo.fun".to_string(), None));
        Ok(Self {
            key: load_private_key(pem)?,
            log_path: Some(log_path),
            server_proxy: None,
            allowed_hosts: Some(hosts),
            ui_tx: Mutex::new(None),
            ui_lines: Mutex::new(Vec::new()),
            log_lock: Mutex::new(()),
            upstream_override: None,
        })
    }

    /// 绑定 UI 日志通道 (GUI 版启动时调用)
    pub fn set_ui_sender(&self, tx: std::sync::mpsc::Sender<UiLine>) {
        *self.ui_tx.lock().unwrap() = Some(tx);
    }

    /// 界面轮询: 改写计数 + 最近日志
    pub fn ui_snapshot(&self) -> (u64, Vec<UiLine>) {
        let count = REWRITE_COUNT.load(Ordering::Relaxed);
        let lines = self.ui_lines.lock().unwrap().clone();
        (count, lines)
    }

    /// 测试钩子: 自定义上游与模式的引擎 (生产代码不使用)。
    /// upstream 形如 "127.0.0.1:PORT"; server_mode=true 启用白名单。
    #[doc(hidden)]
    pub fn with_upstream(
        pem: &[u8],
        upstream: &str,
        log_path: std::path::PathBuf,
        server_mode: bool,
    ) -> Result<Self, String> {
        let mut hosts = HashSet::new();
        if server_mode {
            hosts.insert(("175.178.11.16".to_string(), Some(7862u16)));
            hosts.insert(("bkbfdm.cenmo.fun".to_string(), Some(80u16)));
            hosts.insert(("bkbfdm.cenmo.fun".to_string(), None));
        }
        Ok(Self {
            key: load_private_key(pem)?,
            log_path: Some(log_path),
            server_proxy: None, // 测试永不借道外网
            allowed_hosts: if server_mode { Some(hosts) } else { None },
            ui_tx: Mutex::new(None),
            ui_lines: Mutex::new(Vec::new()),
            log_lock: Mutex::new(()),
            upstream_override: Some(upstream.to_string()),
        })
    }

    /// jsonl 落盘 + UI 精简行 (语义对齐 Python log() 分支)
    fn log(&self, mut obj: serde_json::Value) {
        let ts = now_iso_cst();
        obj["ts"] = json!(ts);
        let line = obj.to_string();
        if let Some(path) = &self.log_path {
            let _g = self.log_lock.lock().unwrap();
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                use std::io::Write;
                let _ = writeln!(f, "{line}");
            }
        }
        let tx = self.ui_tx.lock().unwrap();
        let Some(tx) = tx.as_ref() else { return };
        let event = obj.get("event").and_then(|e| e.as_str()).unwrap_or("");
        let t8 = &ts[11..19];
        let ui = match event {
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
                    "via"
                } else if status == 200 {
                    "ok"
                } else {
                    "dim"
                };
                let mark = if via == "via-server" { " [中转]" } else { "" };
                UiLine(
                    format!(
                        "{t8}  {:<6} {status:<3}{mark}  {path}",
                        t["method"].as_str().unwrap_or("")
                    ),
                    tag,
                )
            }
            "vips_patched" => UiLine(format!("{t8}  PATCH  已注入 VIP 判定对象"), "hot"),
            "error" => {
                let p = obj.get("path").and_then(|p| p.as_str()).unwrap_or("");
                let e = obj.get("error").and_then(|e| e.as_str()).unwrap_or("");
                UiLine(
                    format!(
                        "{t8}  ERROR  {}  {}",
                        p.chars().take(40).collect::<String>(),
                        e.chars().take(60).collect::<String>()
                    ),
                    "err",
                )
            }
            _ => return,
        };
        {
            let mut buf = self.ui_lines.lock().unwrap();
            buf.push(ui.clone());
            if buf.len() > 200 {
                let extra = buf.len() - 200;
                buf.drain(0..extra);
            }
        }
        let _ = tx.send(ui);
    }

    /// 单次上游请求 (可经 proxy 借道)。返回 (status, headers, body)。
    /// 4xx/5xx 视为正常返回 (对齐 Python HTTPError 分支)。
    fn attempt(
        &self,
        url: &str,
        method: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        proxy: Option<&str>,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
        let agent = match proxy {
            Some(p) => ureq::AgentBuilder::new()
                .proxy(ureq::Proxy::new(&format!("http://{p}")).map_err(|e| e.to_string())?)
                .build(),
            None => ureq::AgentBuilder::new().build(),
        };
        let mut req = agent.request(method, url).timeout(std::time::Duration::from_secs(30));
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
        // 4xx/5xx 亦是正常返回 (ureq 把非 2xx 包进 Error::Status 并归还响应)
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

/// 当前本地时间 ISO 秒级 (对齐 Python datetime.isoformat(timespec='seconds')).
/// 服务器部署在国内/东八区环境, 此处按 UTC+8 换算 (与 Python 版运行时区一致)。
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

/// 天数(自 1970-01-01) → (年, 月, 日) (Howard Hinnant 算法)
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

/// "host:port" → (hostname, Option<port>); 无端口 → None
fn split_host_port(s: &str) -> (String, Option<u16>) {
    if let Some((h, p)) = s.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_lowercase(), Some(port));
        }
    }
    (s.to_lowercase(), None)
}

/// 极简 URL 拆分 (代理式绝对 URI): 返回 (netloc, path?query)
fn url_split(u: &str) -> (String, String) {
    let after_scheme = u.splitn(2, "://").nth(1).unwrap_or(u);
    match after_scheme.find('/') {
        Some(i) => (after_scheme[..i].to_string(), after_scheme[i..].to_string()),
        None => (after_scheme.to_string(), "/".to_string()),
    }
}

/// 处理一次代理请求的完整流程 (取得 Request 所有权, 响应写回后消耗)
pub fn handle_request(engine: &ProxyEngine, mut req: tiny_http::Request) {
    let method = req.method().as_str().to_string();
    let raw_url = req.url().to_string();
    let peer = req
        .remote_addr()
        .map(|a| a.to_string())
        .unwrap_or_default();

    // HTTPS 隧道 (CONNECT host:443): 本代理只处理明文 HTTP。
    // Python http.server 默认对 CONNECT 回 501, 不拼 URL、不借道。
    if method.eq_ignore_ascii_case("CONNECT") {
        let resp = tiny_http::Response::from_string("CONNECT not supported")
            .with_status_code(501);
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

    // 请求头快照
    let req_headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .map(|h| (h.field.as_str().as_str().to_string(), h.value.as_str().to_string()))
        .collect();
    let host_hdr = req_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| UPSTREAM.to_string());

    // 服务器版: 目标白名单
    if let Some(allow) = &engine.allowed_hosts {
        let (hname, hport) = split_host_port(&host_hdr);
        if !allow.contains(&(hname.clone(), hport)) {
            engine.log(json!({"event": "deny_non_target", "client": peer,
                              "host": host_hdr,
                              "path": raw_url.get(..120).unwrap_or(&raw_url)}));
            let resp = tiny_http::Response::from_string(
                "jovedm: only the designated upstream is allowed",
            )
            .with_status_code(403);
            let _ = req.respond(resp);
            return;
        }
    }

    // 路由三分支 (对齐 Python 两版语义)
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
        // CDN: 保持客户端原 Host 转发
        format!("http://{host}{path}")
    } else if engine.allowed_hosts.is_some() {
        // 服务器版: 非白名单域名已拦截, 其余走源站
        format!("http://{upstream}{path}")
    } else if host == LEGACY_ORIGIN {
        // GUI 版: 客户端硬编码的旧源站, 透明改道 CDN
        format!("http://{CDN_FALLBACK_HOST}{path}")
    } else {
        format!("http://{upstream}{path}")
    };

    // 第一跳直连
    let mut via = "direct";
    let mut result = engine.attempt(&url, &method, &req_headers, body.as_deref(), None);
    if let Err(e) = &result {
        engine.log(json!({"event": "direct_fail", "path": path,
                          "error": e.chars().take(80).collect::<String>()}));
    }
    // 第二跳: 直连失败或 418 风控 → 借道境外中转 (仅 GUI 版)
    let hit_418 = matches!(&result, Ok((418, _, _)));
    if (result.is_err() || hit_418) && engine.server_proxy.is_some() {
        via = "via-server";
        let proxy = engine.server_proxy.as_deref().unwrap();
        result = engine.attempt(&url, &method, &req_headers, body.as_deref(), Some(proxy));
        if let Err(e) = &result {
            engine.log(json!({"event": "error", "path": path,
                              "error": format!("中转链路失败: {}", e.chars().take(80).collect::<String>())}));
            result = Ok((502, Vec::new(), Vec::new()));
        }
    }

    let (status, rheaders, mut rbody) = match result {
        Ok(v) => v,
        Err(_) => (502, Vec::new(), Vec::new()),
    };

    // traffic 日志 (resp_body 截前 20000 字符, lossy UTF-8, 对齐 Python)
    let preview: String = String::from_utf8_lossy(&rbody).chars().take(20000).collect();
    let req_headers_json: serde_json::Value = req_headers
        .iter()
        .map(|(k, v)| json!({k.clone(): v}))
        .collect::<Vec<_>>()
        .into();
    let resp_headers_json: serde_json::Value = rheaders
        .iter()
        .map(|(k, v)| json!({k.clone(): v}))
        .collect::<Vec<_>>()
        .into();
    engine.log(json!({"event": "traffic", "traffic": {
        "method": method, "path": path, "status": status, "via": via,
        "resp_body": preview,
        "req_headers": req_headers_json,
        "resp_headers": resp_headers_json,
    }}));

    // 补丁挂钩: /pc/users/info 200 且形如信封
    let path_only = path.split('?').next().unwrap_or("");
    if path_only == "/pc/users/info" && status == 200 {
        if let Ok(txt) = std::str::from_utf8(&rbody) {
            if txt.contains('.') && txt.len() > 400 {
                if let Some(nb) = surgical_vips_patch(txt, &engine.key) {
                    REWRITE_COUNT.fetch_add(1, Ordering::Relaxed);
                    engine.log(json!({"event": "vips_patched"}));
                    rbody = nb.into_bytes();
                }
            }
        }
    }

    // 响应写回: 剥离三头, tiny_http 自动以 data 长度填充 Content-Length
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
