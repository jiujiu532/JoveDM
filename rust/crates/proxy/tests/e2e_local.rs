//! 联调测试: 起一个本地假上游 + 本地代理实例, 验证:
//! - AC2 字节级透传 (普通接口)
//! - /pc/users/info 加密响应被补丁且 C0 不变 (借 golden 的真实样本回放)
//! - 白名单外 Host → 403 (服务器版语义)
//! 网络出口仅 127.0.0.1, 不触外网。
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

fn http_get(stream_host: &str, path: &str, host_hdr: &str) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(stream_host).expect("connect proxy");
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    // 拆状态行与 body (Content-Length 由代理重算, 无 chunked)
    let head_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let status = std::str::from_utf8(&buf[..15]).unwrap()[9..12].parse().unwrap();
    (status, buf[head_end..].to_vec())
}

fn golden_first_case() -> (String, String) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors().nth(3).unwrap().join("rust/tests/golden");
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("case_001.json")).unwrap()).unwrap();
    (v["input"].as_str().unwrap().to_string(), v["expected"].as_str().unwrap().to_string())
}

/// 假上游线程: /pc/users/info 回 golden 输入; 其他回 plain
fn spawn_fake_upstream() -> (std::thread::JoinHandle<()>, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (enc_in, _enc_out) = golden_first_case();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut s = stream.unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let req = String::from_utf8_lossy(&buf);
            let body = if req.contains("/pc/users/info") {
                enc_in.clone().into_bytes()
            } else {
                b"hello-plain".to_vec()
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            s.write_all(resp.as_bytes()).unwrap();
            s.write_all(&body).unwrap();
        }
    });
    (handle, port)
}

/// 起本地代理引擎 (直连模式, 无备用链路)
fn spawn_proxy(upstream_port: u16, server_mode: bool) -> u16 {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors().nth(3).unwrap().to_path_buf();
    let pem = std::fs::read(root.join("rust/assets/embedded_rsa.pem")).unwrap();
    let log = std::env::temp_dir().join("sakura_test_log.jsonl");
    let _ = std::fs::remove_file(&log);
    let engine = if server_mode {
        proxy::ProxyEngine::server(&pem, log.clone()).unwrap()
    } else {
        // GUI 引擎但清掉 SERVER_PROXY 以免测试触外网: 用 server 引擎 + 去白名单不易,
        // 直接构造: server 引擎带白名单即可, 假上游 host 不在白名单会 403;
        // 因此 GUI 模式测试用 gui() 并临时 PATCH 不可行 —— 改用 gui() + 真实 127.0.0.1 上游:
        // gui() 的 LEGACY_ORIGIN 改道 CDN 分支不命中 (Host=127.0.0.1), 走 UPSTREAM 分支 →
        // 但 UPSTREAM 常量是真实源站。所以这里通过网络层重定向不可行, 直接暴露测试钩子:
        proxy::ProxyEngine::with_upstream(&pem, &format!("127.0.0.1:{upstream_port}"), log.clone(), false).unwrap()
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let engine = Arc::new(engine);
    drop(listener); // tiny_http 自行绑定同端口? 不可行 —— 先独占再给出
    // 简化: 直接创建 tiny_http 于同端口
    let server = tiny_http::Server::http(("127.0.0.1", port)).unwrap();
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let e = engine.clone();
            std::thread::spawn(move || proxy::handle_request(&e, request));
        }
    });
    port
}

#[test]
fn e2e_passthrough_and_patch_and_deny() {
    let (up_handle, up_port) = spawn_fake_upstream();
    let proxy_port = spawn_proxy(up_port, false);

    // --- AC2: 普通接口字节级透传 (Host 用 127.0.0.1 走 upstream_override 分支, 不触外网) ---
    let (st, body) = http_get(&format!("127.0.0.1:{proxy_port}"), "/other/api", &format!("127.0.0.1:{up_port}"));
    assert_eq!(st, 200);
    assert_eq!(body, b"hello-plain".to_vec(), "非命中响应必须字节级透传");

    // --- AC1/AC3: /pc/users/info 补丁后与 golden expected 一致, C0 不变 ---
    let (st, body) = http_get(&format!("127.0.0.1:{proxy_port}"), "/pc/users/info", &format!("127.0.0.1:{up_port}"));
    assert_eq!(st, 200);
    let (_, expected) = golden_first_case();
    assert_eq!(String::from_utf8(body).unwrap(), expected, "端到端补丁输出须与 golden 一致");

    // --- 服务器版白名单 ---
    let (_h2, up2) = spawn_fake_upstream();
    let p2 = spawn_proxy(up2, true);
    let (st403, _b) = http_get(&format!("127.0.0.1:{p2}"), "/x", "evil.example.com");
    assert_eq!(st403, 403, "白名单外 Host 必须拒绝");

    // 假上游线程无限 accept, 不 join —— 常驻至进程结束由测试框架回收
    let _ = up_handle;
    let _ = st403;
}
