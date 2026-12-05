# -*- coding: utf-8 -*-
"""golden_gen.py — 为 Rust 重构生成 golden 样本（AC1: Rust 输出须与 Python 逐字节一致）。

不改动原 Python 交付脚本: 复制 vip_rewrite_proxy.py 内容到临时模块,
把 D:/tools 硬编码路径改指仓库内文件, 然后导入其 surgical_vips_patch。
输入: reverse/ghidra_out/api_capture.jsonl 中 /pc/users/info 的 200 加密响应
输出: tests/golden/case_NNN.json (input body / expected body)
"""
import json, sys, os, base64
sys.stdout.reconfigure(encoding='utf-8', errors='replace')

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))  # 仓库根
CAPTURE = os.path.join(ROOT, 'reverse', 'ghidra_out', 'api_capture.jsonl')
PEM = os.path.join(ROOT, 'rust', 'assets', 'embedded_rsa.pem')
OUTDIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'golden')
os.makedirs(OUTDIR, exist_ok=True)

# --- 构造可导入的模块副本: 仅替换模块级路径常量 ---
src_path = os.path.join(ROOT, 'reference', 'proxy', 'vip_rewrite_proxy.py')
src = open(src_path, encoding='utf-8').read()
src = src.replace('LOG = "D:/tools/ghidra_out/vip_rewrite_log.jsonl"', f'LOG = r"{OUTDIR}/_gen.log"')
src = src.replace('RSA_PEM = "D:/tools/ghidra_out/embedded_rsa.pem"', f'RSA_PEM = r"{PEM}"')
mod_path = os.path.join(OUTDIR, '_proxy_mod.py')
open(mod_path, 'w', encoding='utf-8').write(src)
sys.path.insert(0, OUTDIR)
import _proxy_mod  # noqa: E402

n_in = n_ok = 0
for line in open(CAPTURE, encoding='utf-8'):
    r = json.loads(line)
    if r.get('path') != '/pc/users/info' or r.get('status') != 200:
        continue
    body = r.get('resp_body', '')
    if '.' not in body[:400] or len(body) <= 400:
        continue
    n_in += 1
    out = _proxy_mod.surgical_vips_patch(body)
    if out is None:
        continue
    n_ok += 1
    case = {'id': f'case_{n_in:03d}', 'input': body, 'expected': out}
    with open(os.path.join(OUTDIR, f'case_{n_in:03d}.json'), 'w', encoding='utf-8') as f:
        json.dump(case, f, ensure_ascii=False)

print(f'样本总数 {n_in}, 补丁命中 {n_ok}, golden 已写入 {OUTDIR}')
