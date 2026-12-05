//! core — 樱港核心库
//!
//! 信封格式（抓包实测, observed）:
//!   响应体 = base64(part1) + "." + base64(part2)
//!   part1 = RSA-2048 PKCS1v15 加密的 16 字节 ASCII AES-128 会话 key
//!   part2 = 纯密文 CBC 块序列, 明文 = ts(13B) + JSON, PKCS7 填充
//!   真实 IV 不在密文内, 但补丁不需要它。
//!
//! 外科手术原理: 保留 part2 首块密文 C0 不动 —— 客户端解出的块0与原响应
//! 比特级一致; 块1起用已知密钥以 CBC(iv=C0) 重新链式加密, 恰为标准 CBC 的
//! C_i = E(P_i XOR C_{i-1})。
//!
//! 改写策略(字节级最小编辑): 仅对 /pc/users/info 的 200 加密响应, 明文中
//! b'"vips":[]' 替换为伪造 VIP 数组, 其余所有字节逐字节保留。
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
// rsa 0.9 中 PKCS1v15 加解密共用 Pkcs1v15Encrypt 这个 PaddingScheme 标记类型
use rsa::Pkcs1v15Encrypt as Pkcs1v15Padding;
use rsa::RsaPrivateKey;

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

/// 伪造 vips 数组（VIP 测试账号实测结构; 到期时间 2999-01-01）。
/// 以常量字节内嵌, 保证与 Python `json.dumps(..., separators=(',',':'))` 逐字节一致
/// （避免 serde 对字段序/空格的差异）。
pub const NEW_VIPS: &[u8] =
    br#""vips":[{"vip_id":1384485,"vip_type":3,"vip_channel":-1,"vip_expired_at":"2999-01-01T00:00:00+08:00","vip_state":1}]"#;
/// 命中目标: 明文中的空 vips 数组
pub const OLD_VIPS: &[u8] = br#""vips":[]"#;

/// 宽容 base64 解码: 对齐 Python `b64decode(b + '===')` 的实际效果 ——
/// Python 的 binascii 在首个 '=' 处截断并忽略多余填充, 因此去尾 '=' 后
/// 按余数补齐到 4 的倍数即为等价解码。
fn b64_lenient(s: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let trimmed = s.trim_end_matches('=');
    let mut padded = trimmed.to_string();
    match trimmed.len() % 4 {
        2 => padded.push_str("=="),
        3 => padded.push('='),
        0 => {}
        _ => return Err(base64::DecodeError::InvalidLength(trimmed.len())),
    }
    B64.decode(&padded)
}

/// 从 PEM 字节加载 RSA 私钥（兼容 PKCS#8 与 PKCS#1 两种封装）。
pub fn load_private_key(pem: &[u8]) -> Result<RsaPrivateKey, String> {
    let text = std::str::from_utf8(pem).map_err(|_| "PEM 非 UTF-8".to_string())?;
    use rsa::pkcs8::DecodePrivateKey;
    if let Ok(k) = RsaPrivateKey::from_pkcs8_pem(text) {
        return Ok(k);
    }
    use rsa::pkcs1::DecodeRsaPrivateKey;
    RsaPrivateKey::from_pkcs1_pem(text).map_err(|e| format!("PEM 解析失败: {e}"))
}

/// 外科手术 vips 补丁: 保留 part1 与密文首块 C0, 链式重加密其余块。
/// 返回 None = 不适用（格式不符/解密失败/明文无 "vips":[]），调用方应原样透传。
pub fn surgical_vips_patch(body: &str, priv_key: &RsaPrivateKey) -> Option<String> {
    let (a, b) = body.split_once('.')?;
    let raw2 = b64_lenient(b).ok()?;
    let ct1 = b64_lenient(a).ok()?;
    // part1: RSA-2048 PKCS1v15 解密, 明文前 16 字节 ASCII 即 AES-128 会话 key
    let pt1 = priv_key.decrypt(Pkcs1v15Padding {}, &ct1).ok()?;
    if pt1.len() < 16 {
        return None;
    }
    let k: &[u8; 16] = pt1[..16].try_into().ok()?;
    if raw2.len() <= 16 {
        return None;
    }
    let c0: &[u8; 16] = raw2[..16].try_into().ok()?;
    let rest = &raw2[16..];
    // 只取整块部分解密（与 Python: n = len(rest) - len(rest) % 16 一致）
    let n = rest.len() - rest.len() % 16;
    // Python 对非法 pad 保留原文继续匹配; Pkcs7 unpad 失败即不适用 → 调用方透传, 等效安全
    let mut buf = rest[..n].to_vec();
    let data = Aes128CbcDec::new(k.into(), c0.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .ok()?;
    // 字节级定位首个 "vips":[]
    let pos = data.windows(OLD_VIPS.len()).position(|w| w == OLD_VIPS)?;
    let mut ndata = Vec::with_capacity(data.len() + NEW_VIPS.len() - OLD_VIPS.len());
    ndata.extend_from_slice(&data[..pos]);
    ndata.extend_from_slice(NEW_VIPS);
    ndata.extend_from_slice(&data[pos + OLD_VIPS.len()..]);
    // PKCS7 重填 + 以 CBC(iv=c0) 从块 1 起重加密（encrypt 输出即块 1.., 不含 IV）
    let c1plus = Aes128CbcEnc::new(k.into(), c0.into()).encrypt_padded_vec_mut::<Pkcs7>(&ndata);
    let mut out2 = Vec::with_capacity(16 + c1plus.len());
    out2.extend_from_slice(c0);
    out2.extend_from_slice(&c1plus);
    let new_b = B64.encode(&out2);
    let new_b = new_b.trim_end_matches('=');
    Some(format!("{a}.{new_b}"))
}
