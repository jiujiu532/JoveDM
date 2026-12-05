# 技术结论：VIP 画质判定的本地改写

> 结论日期：2026-11-21，整理：2026-11-22
> 本文为 JoveDM 项目的协议分析记录，仅用于技术研究与学习。

## 核心结论

**普通（非 VIP）账号亦可观看 4K 画质——由改写客户端本地判定数据实现。**

客户端的「检测到您当前暂未获取VIP」弹窗是**纯本地拦截**：判定依据与传输密钥全部在客户端手里，服务端对非 VIP 照发 4K 档，仅客户端本地门挡住了选择流程。

## 证据链（全部字节级 observed）

1. **服务端下发的数据相同**：非 VIP 与 VIP 账号请求 `/pc/video/play` 拿到的 4K URL 逐字节相同；URL 裸访问即可拉流（327 分片，2535kbps H265）。
2. **响应加密全链路已打通**：
   - 外层格式 `<part1 b64>.<part2 b64>`；part1 = RSA-2048 PKCS1v15 信封，明文前 16 字节 ASCII 即 AES-128 会话 key；part2 = AES-128-CBC、零 IV、PKCS7
   - RSA-2048 私钥内嵌于 `electron_bridge.dll`（`assets/embedded_rsa.pem` 已提取并验证）
3. **本地判定数据来源**：`/pc/users/info` 响应中的 `vip_type`（VIP 实测值 3）与 `vips` 数组。
4. **分类：client logic**——本次仅改写客户端本要渲染的本地判定数据，不触碰服务端请求方向、不伪造服务端判定。

## 实现方式（外科手术补丁）

- **难点**：真实 AES IV 不在密文内、客户端获取途径未知；part2 无 IV 前缀，明文 = `ts(13字节) + JSON`。
- **解法**：保留 part2 的首块密文 C0 不动，从块 1 起用已知 key 以 CBC(C0) 链式重加密——重加密无需知道真实 IV。
- **改写配方**：`"vips":[]` → `"vips":[{vip_id:1384485, vip_type:3, vip_channel:-1, vip_expired_at:"2027-01-27T13:44:41+08:00", vip_state:1}]`（VIP 账号实测结构）。
- **字节级一致**：改写后明文除 vips 外与原响应逐字节一致；其他接口全部透传。

## 实测验证（非 VIP 账号）

| 项 | 结果 |
|---|---|
| 用户页呈现 VIP 身份（钻石标识+全频道 VIP） | ✅ 截图存证 |
| 选 4K 直接播放、无「临时开放4K」弹窗 | ✅ 确认「确实不弹了」 |
| 日志改写记录（347B→454B 明文对比） | ✅ 13+ 次 vips_patched |
| 代理透传其他接口 | ✅ 字节级一致 |
| 11-22 复测（vip_proxy_log.jsonl） | ✅ 245 条流量 / 22 次 vips_patched / 绝大多数 direct |

## 交付物清单

- `rust/tauri/` → `JoveDM.exe`（GUI 交付，Tauri 2 / WebView2）
- `rust/crates/core`（信封解密+外科手术补丁）、`rust/crates/proxy`（共享引擎）
- `reference/proxy/vip_rewrite_proxy.py`（Python 参照实现，补丁权威参考）
- `rust/assets/embedded_rsa.pem`（提取的 RSA 私钥，不入库）
- 离线验证：`reference/tests/`、`rust/tests/golden/`
- 日志：`vip_proxy_log.jsonl`（traffic + vips_patched 事件，不入库）

## 遗留与后续

- 客户端 IV 获取途径未定位（已规避，无需解决；新代理已记录 resp_headers 备查）
- VM 登录延迟约 1 分钟问题待 VM 真实日志确认（疑似直连 418 后借道慢），优化方向：鉴权接口优先走服务器
- 客户端 1.4.4 新版安装包已下载，尚未解包分析（兼容性问题待评估）
