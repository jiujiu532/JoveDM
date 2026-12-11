//! 联调测试：启动本地假上游与有界 worker 代理实例，验证：
//! - AC2 普通接口字节级透传
//! - AC1/AC3 /pc/users/info 加密响应被补丁且与 golden 逐字节一致
//! - 零轮询 UiEvent 推送与 wake 唤醒回调正常触发
//!
//! 网络出口仅 127.0.0.1，不触及外网。
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use proxy::{LogTag, ProxyEngine, UiEvent};

fn http_get(stream_host: &str, path: &str, host_hdr: &str) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(stream_host).expect("connect proxy");
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let head_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let status = std::str::from_utf8(&buf[..15]).unwrap()[9..12]
        .parse()
        .unwrap();
    (status, buf[head_end..].to_vec())
}

fn golden_first_case() -> (String, String) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .join("rust/tests/golden");
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("case_001.json")).unwrap()).unwrap();
    (
        v["input"].as_str().unwrap().to_string(),
        v["expected"].as_str().unwrap().to_string(),
    )
}

/// 假上游线程：/pc/users/info 回 golden 输入，其他回 plain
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

/// 起本地有界并发代理，返回监听端口、事件接收端与唤醒计数
fn spawn_proxy(upstream_port: u16) -> (u16, mpsc::Receiver<UiEvent>, Arc<AtomicUsize>) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .to_path_buf();
    let pem = std::fs::read(root.join("rust/assets/embedded_rsa.pem")).unwrap();
    let log = std::env::temp_dir().join("jovedm_proxy_test_log.jsonl");
    let _ = std::fs::remove_file(&log);

    let engine =
        Arc::new(ProxyEngine::with_upstream(&pem, &format!("127.0.0.1:{upstream_port}"), log).unwrap());
    let (tx, rx) = mpsc::channel();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    engine.set_ui_sink(
        tx,
        Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        }),
    );

    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    std::thread::spawn(move || proxy::serve_server(engine, server, 4));
    (port, rx, wakes)
}

#[test]
fn e2e_passthrough_patch_and_zero_poll_sink() {
    let (_up_handle, up_port) = spawn_fake_upstream();
    let (proxy_port, rx, wakes) = spawn_proxy(up_port);

    // AC2：普通接口字节级透传
    let (st, body) = http_get(
        &format!("127.0.0.1:{proxy_port}"),
        "/other/api",
        &format!("127.0.0.1:{up_port}"),
    );
    assert_eq!(st, 200);
    assert_eq!(body, b"hello-plain".to_vec(), "非命中响应必须字节级透传");

    // AC1/AC3：/pc/users/info 补丁后与 golden expected 逐字节一致
    let (st, body) = http_get(
        &format!("127.0.0.1:{proxy_port}"),
        "/pc/users/info",
        &format!("127.0.0.1:{up_port}"),
    );
    assert_eq!(st, 200);
    let (_, expected) = golden_first_case();
    assert_eq!(
        String::from_utf8(body).unwrap(),
        expected,
        "端到端补丁输出须与 golden 一致"
    );

    // 验证零轮询事件推送与唤醒计数（2 条 traffic + 1 条 vips_patched）
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(
        events.iter().any(|e| e.patched && e.line.tag == LogTag::Hot && e.rewrite_count >= 1),
        "补丁命中后必须推送 Hot 事件并更新计数"
    );
    assert!(
        wakes.load(Ordering::Relaxed) >= 3,
        "每次事件推送都必须触发零轮询唤醒回调"
    );
}
