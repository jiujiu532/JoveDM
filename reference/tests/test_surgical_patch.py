# -*- coding: utf-8 -*-
# 离线验证外科手术补丁回路: 真实样本 -> 字节级替换vips -> 用"客户端视角"(含C0不变性)读回
import json, base64, sys, os
sys.stdout.reconfigure(encoding='utf-8', errors='replace')
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))  # reference/
from proxy.vip_rewrite_proxy import surgical_vips_patch, _priv
from cryptography.hazmat.primitives.asymmetric import padding as apad
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))  # 仓库根
CAPTURE = os.path.join(ROOT, 'reverse', 'ghidra_out', 'api_capture.jsonl')
recs=[json.loads(l) for l in open(CAPTURE, encoding='utf-8')]
sample=None
for r in recs:
    if r.get('path')=='/pc/users/info' and r.get('status')==200:
        body=r['resp_body']
        if '"' in body[:400]: continue
        sample=body
print('样本长度:', len(sample))

new_body=surgical_vips_patch(sample)
assert new_body, 'FAIL: 未触发补丁'
print('新body长度:', len(new_body))

# 客户端视角读回: 解 part1 拿 key; part2 C0 保留, 用 CBC(c0) 解其余
a,b=new_body.split('.',1)
pt1=_priv.decrypt(base64.b64decode(a+'==='), apad.PKCS1v15())
k=pt1[:16]
raw2=base64.b64decode(b+'===')
c0=raw2[:16]
d=Cipher(algorithms.AES(k), modes.CBC(c0)).decryptor()
n=len(raw2)-16; n-=n%16
pt=d.update(raw2[16:16+n])+d.finalize()
pad=pt[-1]; pt=pt[:-pad]
s=pt.decode('utf-8')
print('补丁后明文(客户端视角):')
print(s[:400])
obj=None
# JSON 边界提取
st=s.index('{')
j=s[st:]
depth=0; end=None; instr=False; esc=False
for i,ch in enumerate(j):
    if instr:
        if esc: esc=False
        elif ch=='\\': esc=True
        elif ch=='"': instr=False
    else:
        if ch=='"': instr=True
        elif ch=='{': depth+=1
        elif ch=='}':
            depth-=1
            if depth==0: end=i+1; break
obj=json.loads(j[:end])
data=obj if 'vips' in obj else obj.get('data',{})
print('vips:', json.dumps(data['vips'], ensure_ascii=False))
print('message外壳保留:', 'essage' in s[:40] or 'message' in s[:40])
print('=== 外科手术补丁回路验证通过 ===')
