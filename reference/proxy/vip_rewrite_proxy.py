# -*- coding: utf-8 -*-
"""
vip_rewrite_proxy.py — MITM 改写代理（外科手术式补丁版）
用途: 技术研究 —— 通过改写 /pc/users/info 响应中的 vips 数组,
      让非VIP客户端呈现VIP身份, 验证 4K 拦截是纯客户端判定、判定数据可被本地改写。

信封格式 (抓包实测, observed):
  响应体 = base64(part1) + "." + base64(part2)
  part1  = RSA-2048 PKCS1v15 加密的 16 字节 ASCII AES-128 会话 key
  part2  = 纯密文 CBC 块序列, 明文 = ts(13B) + JSON
  真实 IV 不在密文内 (客户端获取途径未知, 可能为响应头), 但补丁不需要它:
  外科手术原理 —— 保留 C0 不动, 客户端解出的块0与原响应比特级一致;
  块1起用已知密钥重新链式加密 (CBC(iv=C0) 恰为链式 C_i = E(P_i XOR C_{i-1}))。

改写策略 (字节级最小编辑):
  仅对 /pc/users/info 的 200 加密响应:
    原文中 b'"vips":[]'  ->  b'"vips":[{vip_type:3,...}]'  (VIP 测试账号实测结构)
    其余所有字节(含 ts 前缀/message外壳/字段顺序)逐字节保留, part1 原样复用。
  其余请求/响应字节级透传。

日志: D:/tools/ghidra_out/vip_rewrite_log.jsonl
"""
import http.server
import socketserver
import urllib.request
import urllib.error
import json, os, base64, datetime
from urllib.parse import urlsplit

from cryptography.hazmat.primitives.serialization import load_pem_private_key
from cryptography.hazmat.primitives.asymmetric import padding as apad
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

PORT = 7899
UPSTREAM = "http://175.178.11.16:7862"
LOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "vip_rewrite_log.jsonl")
# 私钥优先用仓库内提取件; D:/tools 旧布局仍在则兼容
_ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))  # 仓库根
RSA_PEM = os.path.join(_ROOT, "rust", "assets", "embedded_rsa.pem")
if not os.path.isfile(RSA_PEM):
    RSA_PEM = "D:/tools/ghidra_out/embedded_rsa.pem"

# VIP vips 伪造模板 (结构来自 VIP 测试账号实测响应; 到期时间按用户要求设为 2999-01-01)
FAKE_VIPS = [{
    "vip_id": 1384485,
    "vip_type": 3,
    "vip_channel": -1,
    "vip_expired_at": "2999-01-01T00:00:00+08:00",
    "vip_state": 1,
}]
FAKE_VIPS_BYTES = json.dumps(FAKE_VIPS, separators=(',', ':')).encode('utf-8')

OLD_VIPS = b'"vips":[]'
NEW_VIPS = b'"vips":' + FAKE_VIPS_BYTES  # FAKE_VIPS_BYTES 自身已是 "[{...}]" 数组形态

_priv = load_pem_private_key(open(RSA_PEM, 'rb').read(), password=None)


def log(obj):
    obj["ts"] = datetime.datetime.now().isoformat(timespec='seconds')
    with open(LOG, 'a', encoding='utf-8') as f:
        f.write(json.dumps(obj, ensure_ascii=False) + "\n")


def surgical_vips_patch(body: str):
    """字节级替换 vips: 保留 part1 与 part2 的 C0, 重加密块1起.
    返回新 body 字符串; 不适用时返回 None."""
    a, b = body.split('.', 1)
    raw2 = base64.b64decode(b + '===')
    pt1 = _priv.decrypt(base64.b64decode(a + '==='), apad.PKCS1v15())
    k = pt1[:16]
    c0 = raw2[:16]
    rest = raw2[16:]
    n = len(rest) - len(rest) % 16
    d = Cipher(algorithms.AES(k), modes.CBC(c0)).decryptor()
    ptail = d.update(rest[:n]) + d.finalize()
    # 剥 PKCS7 (无效则原样保留, 客户端容错)
    pad = ptail[-1]
    data = ptail[:-pad] if 1 <= pad <= 16 else ptail

    if OLD_VIPS not in data:
        return None  # 已有 vip 或结构不符, 不改

    ndata = data.replace(OLD_VIPS, NEW_VIPS, 1)
    # PKCS7 填充至 16 倍数
    padn = 16 - len(ndata) % 16
    ndata += bytes([padn]) * padn
    # 链式重加密: CBC(iv=c0) 的输出正好是 C1..Cm (C0 原样保留在前面)
    e = Cipher(algorithms.AES(k), modes.CBC(c0)).encryptor()
    ntail = e.update(ndata) + e.finalize()
    new_b = base64.b64encode(c0 + ntail).decode().rstrip('=')
    log({"event": "vips_patched",
         "tail_len_before": len(data), "tail_len_after": len(ndata) - padn})
    return a + '.' + new_b


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass

    def _relay(self):
        length = int(self.headers.get('Content-Length', 0) or 0)
        body = self.rfile.read(length) if length else None
        raw = self.path
        if raw.startswith('http://') or raw.startswith('https://'):
            parts = urlsplit(raw)
            path = parts.path + ('?' + parts.query if parts.query else '')
            host = parts.netloc
        else:
            path = raw
            host = self.headers.get('Host', '175.178.11.16:7862')
        url = UPSTREAM + path
        req = urllib.request.Request(url, data=body, method=self.command)
        for k, v in self.headers.items():
            if k.lower() in ('host', 'content-length', 'connection', 'proxy-connection'):
                continue
            req.add_header(k, v)
        req.add_header('Host', host)
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                rbody = resp.read()
                # 抓包记录 (含响应头, 用于排查 IV 传输途径)
                entry = {"method": self.command, "path": path,
                         "req_headers": dict(self.headers),
                         "req_body": body.decode('utf-8', 'replace') if body else None,
                         "status": resp.status,
                         "resp_headers": dict(resp.headers),
                         "resp_body": rbody.decode('utf-8', 'replace')[:20000]}
                log({"event": "traffic", "traffic": entry})
                # 仅改写 users/info 的 200 加密响应
                if path.split('?')[0] == '/pc/users/info' and resp.status == 200:
                    try:
                        txt = rbody.decode('ascii')
                        if '.' in txt and len(txt) > 400:
                            new_body = surgical_vips_patch(txt)
                            if new_body:
                                rbody = new_body.encode('ascii')
                    except (UnicodeDecodeError, ValueError):
                        pass
                self.send_response(resp.status)
                for k, v in resp.headers.items():
                    if k.lower() in ('transfer-encoding', 'connection', 'content-length'):
                        continue
                    self.send_header(k, v)
                self.send_header('Content-Length', str(len(rbody)))
                self.end_headers()
                self.wfile.write(rbody)
        except urllib.error.HTTPError as e:
            rbody = e.read()
            self.send_response(e.code)
            self.send_header('Content-Length', str(len(rbody)))
            self.end_headers()
            self.wfile.write(rbody)
        except Exception as e:
            log({"event": "error", "error": str(e), "path": path})
            self.send_response(502)
            self.send_header('Content-Length', '0')
            self.end_headers()

    do_GET = do_POST = do_PUT = do_DELETE = _relay


socketserver.TCPServer.allow_reuse_address = True

def serve():
    with socketserver.ThreadingTCPServer(("127.0.0.1", PORT), Handler) as httpd:
        print(f"vip-rewrite proxy on {PORT} -> {UPSTREAM}", flush=True)
        print(f"log: {LOG}", flush=True)
        httpd.serve_forever()

if __name__ == '__main__':
    serve()
