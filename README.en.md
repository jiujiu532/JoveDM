<p align="center">
  <img alt="JoveDM" src="rust/assets/icon.png" width="128" />
</p>

<p align="center">
  <strong>JoveDM — Local VIP-detection rewrite proxy for Anime Republic</strong>
</p>

<p align="center">
  <a href="./README.md">简体中文</a> | <a href="./README.en.md">English</a>
</p>

<p align="center">
  <img alt="Release" src="https://img.shields.io/badge/Release-v1.1.0-149675" />
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-DEA584?logo=rust&logoColor=white" />
  <a href="https://github.com/DEEIX-AI/cpui"><img alt="CPUI" src="https://img.shields.io/badge/UI-CPUI-149675" /></a>
  <img alt="Platform" src="https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows&logoColor=white" />
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-MIT-green.svg" /></a>
</p>

> [!NOTE]
> This project is for **technical research and learning purposes only**. Comply with applicable laws; you are solely responsible for any misuse.

---

## Overview

JoveDM is a local MITM proxy that intercepts traffic between the "Anime Republic" client and its server, surgically rewrites the `vips` array in `/pc/users/info` responses so that a non-VIP client presents as VIP, and passes all other traffic through byte-for-byte.

Key finding: **4K quality gating is purely client-side, and the gating data can be forged locally** (see [docs](./docs/技术结论-VIP本地判定改写.md), in Chinese).

## How it works

Response envelope format (from packet capture): `base64(part1).base64(part2)`

- `part1` = RSA-2048 PKCS1v15 envelope; the first 16 bytes of its plaintext are the ASCII AES-128 session key
- `part2` = AES-128-CBC ciphertext blocks; plaintext = `ts(13 bytes) + JSON`, PKCS7-padded
- The real IV is not embedded in the ciphertext

**Surgical patch**: rewriting `vips` needs no IV — keep the first ciphertext block C0 untouched (the client decrypts block 0 bit-identically to the original), then re-encrypt from block 1 onward using CBC with C0 as the IV, which is exactly standard CBC's `C_i = E(P_i ⊕ C_{i-1})`.

## Quick start

Download `JoveDM.exe` and `embedded_rsa.pem` from [Releases](https://github.com/jiujiu532/JoveDM/releases) (same directory):

1. Run `JoveDM.exe`
2. Click "Copy" and set the local proxy address in the Anime Republic client
3. Restart the client

Listens on port `7899`; only the VIP verdict in `/pc/users/info` is rewritten, everything else passes through.

## Highlights (v1.1.0)

- **Pure native single binary (~4.8 MB)**: Built with Rust 2024 and [CPUI](https://github.com/DEEIX-AI/cpui) CPU rendering, completely replacing Tauri / WebView2 for instant startup on Windows 10/11.
- **Compact unified utility UI**: `360×514` desktop utility layout with Light/Dark themes (follows system appearance) and non-intrusive top-center pill notifications.
- **Local / LAN toggle & live traffic log**: One-click proxy address copy, virtualized live traffic panel (open log file, copy all, clear), zero-polling Waker wakeups, and 0 idle redraws.
- **Resilient proxy engine**: Upstream connection pooling and bounded concurrent workers for low latency and predictable resource usage.

## Project layout

| Directory | Contents |
|---|---|
| `rust/` | Deliverable source (Rust 2024): `crates/core` (envelope decryption + patch), `crates/proxy` (pooled & bounded proxy engine), `crates/gui` (JoveDM native GUI, CPUI) |
| `reference/` | Python reference implementation: `proxy/` authoritative patch reference, `tests/` offline round-trip tests, `tools/` log analysis |
| `docs/` | Reverse-engineering conclusions and user guide |

## Build from source

```bash
cd rust
cargo build --release -p jovedm
# Output: rust/target/release/JoveDM.exe (needs embedded_rsa.pem beside it at runtime)
```

Requires Rust 1.89+ (Windows 10/11); no Node.js or WebView2 runtime needed.

## Offline tests

```bash
python reference/tests/test_surgical_patch.py     # surgical patch against a real captured sample
python reference/tests/test_rewrite_roundtrip.py  # decrypt round-trip verification after patching
python rust/tests/golden_gen.py                   # generate golden cases (Rust test input)
cd rust && cargo test                             # byte-identical golden tests on the Rust side
```

> [!WARNING]
> Tests depend on local sample material (packet captures, RSA private key) that is **not distributed with the repository**; failing to run them after cloning is expected.

## Security note

This repository contains no private keys, packet captures, or real account data; such material is excluded via `.gitignore` and history was rewritten accordingly. If you reproduce this project, do not commit key or capture files to a public repository.

## License

[MIT](./LICENSE)
