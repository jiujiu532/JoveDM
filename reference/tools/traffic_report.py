#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""traffic_report.py — 统计樱港服务器日志的流量分布

用法: python3 traffic_report.py [日志路径]
默认读同目录 sakura_server.log.jsonl, 输出:
  总流量 / 按路径前缀聚合的请求次数与字节数 / 按来源IP聚合
用于判断带宽被哪类请求吃掉, 决定哪些路径可以让客户端直连。
"""
import json, sys, os
from collections import defaultdict
from urllib.parse import urlsplit

path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
    os.path.dirname(os.path.abspath(__file__)), 'sakura_server.log.jsonl')

by_prefix = defaultdict(lambda: [0, 0])   # prefix -> [count, bytes]
by_client = defaultdict(lambda: [0, 0])   # ip -> [count, bytes]
total = 0

def prefix_of(p):
    seg = p.split('?')[0].split('/')
    return '/'.join(seg[:3])              # /pc/xxx

with open(path, encoding='utf-8') as f:
    for line in f:
        try:
            r = json.loads(line)
        except json.JSONDecodeError:
            continue
        if r.get('event') != 'traffic':
            continue
        t = r['traffic']
        b = int(t.get('resp_bytes', 0))
        total += b
        p = prefix_of(t['path'])
        by_prefix[p][0] += 1
        by_prefix[p][1] += b
        ip = r.get('client', '?').rsplit(':', 1)[0]
        by_client[ip][0] += 1
        by_client[ip][1] += b

def human(n):
    for u in ('B', 'KB', 'MB', 'GB'):
        if n < 1024:
            return f"{n:.1f}{u}"
        n /= 1024
    return f"{n:.1f}TB"

print(f"总响应流量: {human(total)}")
print("\n== 按路径前缀 (占带宽大头) ==")
for p, (c, b) in sorted(by_prefix.items(), key=lambda kv: -kv[1][1])[:15]:
    print(f"  {human(b):>9}  {c:>5} 次  {p}")
print("\n== 按来源 IP ==")
for ip, (c, b) in sorted(by_client.items(), key=lambda kv: -kv[1][1])[:10]:
    print(f"  {human(b):>9}  {c:>5} 次  {ip}")
