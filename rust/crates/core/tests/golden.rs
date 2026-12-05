//! golden 对比测试（AC1/AC2/AC3）:
//! 用 Python surgical_vips_patch 对真实抓包样本的输出作为期望值,
//! Rust 实现必须逐字节一致。样本由 tests/golden_gen.py 生成。
use jcore::{load_private_key, surgical_vips_patch};

fn repo_root() -> std::path::PathBuf {
    // CARGO_MANIFEST_DIR = <仓库>/rust/crates/core
    // 仓库根 = 上三级; golden 与 PEM 都从仓库根定位
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("仓库根路径")
        .to_path_buf()
}

fn pem() -> Vec<u8> {
    std::fs::read(repo_root().join("rust/assets/embedded_rsa.pem")).expect("PEM 存在")
}

#[test]
fn golden_cases_byte_identical() {
    let key = load_private_key(&pem()).expect("私钥加载");
    let dir = repo_root().join("rust/tests/golden");
    let mut ran = 0;
    for entry in std::fs::read_dir(&dir).expect("golden 目录") {
        let p = entry.unwrap().path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let raw = std::fs::read_to_string(&p).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let input = v["input"].as_str().unwrap();
        let expected = v["expected"].as_str().unwrap();
        let out = surgical_vips_patch(input, &key)
            .unwrap_or_else(|| panic!("{}: 应命中补丁", v["id"].as_str().unwrap()));
        assert_eq!(out, expected, "{}: Rust 输出与 Python golden 不一致", v["id"].as_str().unwrap());
        ran += 1;
    }
    assert!(ran >= 19, "golden 样本数应为 19, 实际 {ran}");
}

#[test]
fn c0_first_block_unchanged() {
    // AC3: 补丁后 part2 首块（16B 密文）与原比特级一致
    let key = load_private_key(&pem()).unwrap();
    let dir = repo_root().join("rust/tests/golden");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let b64 = |s: &str, part: usize| -> Vec<u8> {
            use base64::Engine;
            let seg = s.split('.').nth(part).unwrap();
            // 与生产逻辑一致: 去 '=' 后按余数补齐
            let trimmed = seg.trim_end_matches('=');
            let mut padded = trimmed.to_string();
            match trimmed.len() % 4 {
                2 => padded.push_str("=="),
                3 => padded.push('='),
                _ => {}
            }
            base64::engine::general_purpose::STANDARD.decode(&padded).unwrap()
        };
        let in2 = b64(v["input"].as_str().unwrap(), 1);
        let out2 = b64(v["expected"].as_str().unwrap(), 1);
        assert_eq!(&in2[..16], &out2[..16], "case {}: C0 必须不变", v["id"].as_str().unwrap());
    }
}

#[test]
fn non_matching_body_passthrough() {
    // AC2: 无 "vips":[] 的加密体或非信封格式 → None, 调用方透传
    let key = load_private_key(&pem()).unwrap();
    assert_eq!(surgical_vips_patch("not-an-envelope", &key), None);
    assert_eq!(surgical_vips_patch("AAAA.BBBB", &key), None);
    assert_eq!(surgical_vips_patch("", &key), None);
}
