<p align="center">
  <img alt="JoveDM" src="rust/tauri/src-tauri/icons/256x256.png" width="128" />
</p>

<p align="center">
  <strong>JoveDM — 动漫共和国 VIP 判定本地改写代理</strong>
</p>

<p align="center">
  <a href="./README.md">简体中文</a> | <a href="./README.en.md">English</a>
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2021-DEA584?logo=rust&logoColor=white" />
  <img alt="Tauri" src="https://img.shields.io/badge/Tauri-2-24C8D8?logo=tauri&logoColor=white" />
  <img alt="Platform" src="https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows&logoColor=white" />
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-MIT-green.svg" /></a>
</p>

> [!NOTE]
> 本项目仅供**技术研究与学习**使用，请遵守当地法律法规；用于违规用途的后果自负。

---

## 简介

JoveDM 是一个本地 MITM 代理：拦下「动漫共和国」客户端与服务器的流量，对 `/pc/users/info` 响应中的 `vips` 数组做**外科手术式改写**，使非 VIP 客户端呈现 VIP 身份；其余所有流量字节级透传。

核心结论：**4K 画质拦截是纯客户端判定，判定数据可被本地伪造**（详见 [docs/技术结论](./docs/技术结论-VIP本地判定改写.md)）。

## 工作原理

响应体信封格式（抓包实测）：`base64(part1).base64(part2)`

- `part1` = RSA-2048 PKCS1v15 信封，解出的明文前 16 字节即 AES-128 会话 key
- `part2` = AES-128-CBC 密文块序列，明文 = `ts(13字节) + JSON`，PKCS7 填充
- 真实 IV 不在密文内

**外科手术补丁**：改写 `vips` 不需要 IV——保留 `part2` 首块密文 C0 不动（客户端解出的块 0 与原响应比特级一致），从块 1 起以 CBC(iv=C0) 链式重加密，恰为标准 CBC 的 `C_i = E(P_i ⊕ C_{i-1})` 不变式。

## 快速开始

从 [Releases](https://github.com/jiujiu532/JoveDM/releases) 下载 `JoveDM.exe` 与 `embedded_rsa.pem`（放同一目录）：

1. 双击 `JoveDM.exe`
2. 点「复制」，把本机代理地址填进动漫共和国客户端
3. 重启客户端

监听端口 7899，只改写 `/pc/users/info` 的 VIP 判定，其余流量原样转发。需要 Windows 10/11 + Microsoft Edge WebView2（Win11 一般自带）。

## 项目结构

| 目录 | 内容 |
|---|---|
| `rust/` | 交付物源码（Rust）：`crates/core`（信封解密+补丁）、`crates/proxy`（共享引擎）、`tauri/`（JoveDM GUI，Tauri 2） |
| `reference/` | Python 参照实现：`proxy/` 补丁权威参考、`tests/` 离线回路测试、`tools/` 日志分析 |
| `docs/` | 逆向结论与使用说明文档 |

## 从源码构建

```bash
cd rust
cargo build --release -p jovedm
# 产物: rust/target/release/JoveDM.exe（运行需配 embedded_rsa.pem）
```

需要 Windows 10/11 与 WebView2 运行时。

## 离线测试

```bash
python reference/tests/test_surgical_patch.py     # 真实样本验证外科手术补丁
python reference/tests/test_rewrite_roundtrip.py  # 补丁后解密读回验证
python rust/tests/golden_gen.py                   # 生成 golden 样本（Rust 测试输入）
cd rust && cargo test                             # Rust 侧 golden 逐字节一致性测试
```

> [!WARNING]
> 测试依赖本地样本材料（抓包记录、RSA 私钥），**不随仓库分发**，克隆后无法直接运行测试属正常现象。

## 安全说明

本仓库不含私钥、抓包数据与任何真实账号信息；相关材料已通过 `.gitignore` 排除并重写历史。若你复现本项目，请注意不要将密钥或抓包文件提交到公开仓库。

## License

[MIT](./LICENSE)
