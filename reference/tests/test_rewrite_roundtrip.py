# -*- coding: utf-8 -*-
# 离线验证重加密回路: 真实样本 -> 解密(块1+) -> 改写vips -> 以 C0 为 IV 链式重加密 -> 读回
# 说明: 仓库版 vip_rewrite_proxy.py 只保留 surgical_vips_patch; 本测试自带解密/重加密,
#       与外科手术补丁同一不变式 (C0 不动, C_i = E(P_i ⊕ C_{i-1}))。
import json, base64, sys, os
sys.stdout.reconfigure(encoding='utf-8', errors='replace')
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))  # reference/
from proxy.vip_rewrite_proxy import _priv, FAKE_VIPS
from cryptography.hazmat.primitives.asymmetric import padding as apad
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))  # 仓库根
CAPTURE = os.path.join(ROOT, 'reverse', 'ghidra_out', 'api_capture.jsonl')

def split_envelope(body):
    a, b = body.split('.', 1)
    pt1 = _priv.decrypt(base64.b64decode(a + '==='), apad.PKCS1v15())
    key = pt1[:16]
    raw2 = base64.b64decode(b + '===')
    return key, raw2[:16], raw2[16:]          # key, C0, 后续密块

def decrypt_from_c0(key, c0, rest):
    n = len(rest) - len(rest) % 16
    d = Cipher(algorithms.AES(key), modes.CBC(c0)).decryptor()
    pt = d.update(rest[:n]) + d.finalize()
    pad = pt[-1]
    return pt[:-pad].decode('utf-8')          # 块0解不出(缺真IV), 从块1起为合法明文

def encrypt_from_c0(key, c0, plaintext):
    # 与补丁同一链式: 以 C0 作 IV, PKCS7, 重加密块1起的全部明文
    data = plaintext.encode('utf-8')
    padlen = 16 - len(data) % 16
    data += bytes([padlen]) * padlen
    e = Cipher(algorithms.AES(key), modes.CBC(c0)).encryptor()
    return e.update(data) + e.finalize()

# 取抓包里真实非VIP users/info 样本
recs = [json.loads(l) for l in open(CAPTURE, encoding='utf-8')]
sample = None
for r in recs:
    if r.get('path') == '/pc/users/info' and r.get('status') == 200:
        body = r['resp_body']
        if '"' in body[:400]:  # 跳过明文
            continue
        sample = body  # 取最新一条
print('样本长度:', len(sample))

key, c0, rest = split_envelope(sample)
js = decrypt_from_c0(key, c0, rest)
print('原JSON:', js[:150], '...')

# JSON 边界提取 (块0的 ts 前缀缺 IV 解不出, 从第一个 '{' 起)
st = js.index('{')
j = js[st:]
depth = 0; end = None; instr = False; esc = False
for i, ch in enumerate(j):
    if instr:
        if esc: esc = False
        elif ch == '\\': esc = True
        elif ch == '"': instr = False
    else:
        if ch == '"': instr = True
        elif ch == '{': depth += 1
        elif ch == '}':
            depth -= 1
            if depth == 0: end = i + 1; break
obj = json.loads(j[:end])
data = obj if 'vips' in obj else obj['data']
print('原vips:', data['vips'])

# 改写并重加密 (保留 ts 前缀原样: 只替换 JSON 段, 前缀部分在块0/边界处——
# 边界对齐由重加密整段"块1起明文"保证, 前缀若有跨块也一并复用解出文本)
data['vips'] = FAKE_VIPS
new_js = js[:st] + json.dumps(obj, ensure_ascii=False, separators=(',', ':'))
new_rest = encrypt_from_c0(key, c0, new_js)
a = sample.split('.', 1)[0]
new_body = a + '.' + base64.b64encode(c0 + new_rest).decode()
print('新body长度:', len(new_body), '结构合法(两点号):', new_body.count('.') >= 1)

# 回读验证
key2, c02, rest2 = split_envelope(new_body)
js2 = decrypt_from_c0(key2, c02, rest2)
st2 = js2.index('{')
j2 = js2[st2:]
depth = 0; end2 = None; instr = False; esc = False
for i, ch in enumerate(j2):
    if instr:
        if esc: esc = False
        elif ch == '\\': esc = True
        elif ch == '"': instr = False
    else:
        if ch == '"': instr = True
        elif ch == '{': depth += 1
        elif ch == '}':
            depth -= 1
            if depth == 0: end2 = i + 1; break
obj2 = json.loads(j2[:end2])
d2 = obj2 if 'vips' in obj2 else obj2['data']
print('回读vips:', json.dumps(d2['vips'], ensure_ascii=False))
print('回读user_name:', d2.get('user_name'))
assert d2['vips'] == FAKE_VIPS, 'FAIL: vips不一致'
assert d2.get('user_name') == data.get('user_name'), 'FAIL: 其他字段被破坏'
print('=== 回路验证通过: 改写后可被同一套解密逻辑正确读回, 其他字段无损 ===')
