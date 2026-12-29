#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""census.py —— clippy census 的可复现流水线（N47/N48 治理支线的工具化）。

census = 生成码（`znpt_graphql/src/gen`）的 clippy 告警总量与构成。
历史上这一步靠手工串联（强制 codegen → clippy 日志 → 手工归一化对比），
本脚本把整条链固定下来，防止"哪次用了旧日志 / 忘了强制重生成"导致的漂移。

用法（任意目录执行均可，脚本自行定位仓库根）：

    python scripts/census.py run --label c77
    python scripts/census.py run --label c77 --base .temp/bl_clippy_c76.log
    python scripts/census.py run --label c77 --base .temp/bl_clippy_c76.log --fail-on-new
    python scripts/census.py run --label c77 --no-codegen          # 只跑 clippy
    python scripts/census.py report --log .temp/bl_clippy_c76.log  # 只做分桶
    python scripts/census.py baseline --label c77                  # 把 c77 固化为基线

输出：`.temp/bl_clippy_<label>.log`（原始 clippy 输出）+ 控制台分桶表 +
可选与 `--base` 的归一化差异（忽略行号漂移）。

退出码：0 正常；1 出现新增告警（--fail-on-new）；2 环境/命令失败。
"""

import argparse
import collections
import io
import json
import os
import re
import subprocess
import sys

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TEMP = os.path.join(REPO, '.temp')
BASELINE = os.path.join(REPO, 'znpt_graphql', 'docs', 'census_baseline.json')


def run_checked(cmd, cwd):
    """Run a command; return (rc, stdout+stderr)."""
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        shell=False,
    )
    out = proc.stdout.decode('utf-8', errors='replace')
    return proc.returncode, out


def force_codegen():
    """Re-run codegen with the fingerprint cleared (never trust a cached gen)."""
    fp = os.path.join(REPO, 'znpt_graphql', '.temp', '.gen_fingerprint.json')
    if os.path.exists(fp):
        os.remove(fp)
    rc, out = run_checked(
        [
            'cargo', 'run', '--offline', '-q', '-p', 'js2rust', '--bin', 'js2rust',
            '--', 'codegen', '--config', '../znpt_graphql/js2rust.toml',
        ],
        cwd=os.path.join(REPO, 'crates'),
    )
    log = os.path.join(TEMP, 'codegen_out.txt')
    os.makedirs(TEMP, exist_ok=True)
    with io.open(log, 'w', encoding='utf-8', newline='\n') as f:
        f.write(out)
    if rc != 0:
        print('codegen FAILED (rc=%d), see %s' % (rc, log))
        return False
    return True


def run_clippy(label):
    """Run clippy on the znpt-graphql crate and store the raw log."""
    os.makedirs(TEMP, exist_ok=True)
    log = os.path.join(TEMP, 'bl_clippy_%s.log' % label)
    rc, out = run_checked(
        ['cargo', 'clippy', '--offline', '-p', 'znpt-graphql', '--all-targets'],
        cwd=os.path.join(REPO, 'znpt_graphql'),
    )
    with io.open(log, 'w', encoding='utf-8', newline='\n') as f:
        f.write(out)
    # clippy exits 0 with warnings; a compile error exits non-zero
    return log, rc


def parse_heads(log_path):
    """Unique warning heads: (message, file-relative-in-gen, line).

    The log lists every warning twice (relative `src\\gen\\..` path from the
    crate root and the absolute `D:\\...` path); dedupe on the gen-relative
    tail so each site counts once.
    """
    heads = []
    seen = set()
    cur = None
    for line in io.open(log_path, encoding='utf-8', errors='replace').read().splitlines():
        m = re.match(r'^(warning|error)(\[[^\]]+\])?: (.*)$', line)
        if m:
            cur = m.group(3).strip()
            continue
        m = re.match(r'^\s*-->\s+(\S+?):(\d+):(\d+)$', line)
        if m and cur:
            f = m.group(1).replace('\\', '/')
            if '/gen/' in f:
                key = (cur, f.split('/gen/')[-1], int(m.group(2)))
                if key not in seen:
                    seen.add(key)
                    heads.append(key)
            cur = None
    return heads


def category_of(msg):
    if 'too many arguments' in msg:
        return 'E 长签名（约定保留）'
    if msg.startswith('function ') and 'is never used' in msg:
        return '死函数'
    if 'is assigned to, but never used' in msg:
        return '未使用变量（上游镜像）'
    if 'is never read' in msg:
        return '死赋值（上游镜像）'
    if 'unused variable' in msg:
        return '未使用变量（上游镜像）'
    if 'does not need to be mutable' in msg:
        return 'unused_mut'
    if 'unreachable' in msg:
        return 'unreachable'
    if 'unused parenthesis' in msg or 'unused paren' in msg:
        return 'unused_parens'
    return '其他'


def report(log_path, top=12):
    heads = parse_heads(log_path)
    by_cat = collections.Counter()
    by_cat_items = collections.defaultdict(list)
    for msg, f, line in heads:
        c = category_of(msg)
        by_cat[c] += 1
        by_cat_items[c].append((msg, f, line))

    total_lines = sum(
        1
        for l in io.open(log_path, encoding='utf-8', errors='replace').read().splitlines()
        if l.startswith('warning:')
    )
    print('log: %s' % log_path)
    print('total `warning:` lines: %d   unique gen heads: %d' % (total_lines, len(heads)))
    print()
    print('%-28s %5s' % ('category', 'heads'))
    print('-' * 36)
    for c, n in by_cat.most_common():
        print('%-28s %5d' % (c, n))
    print()
    for c, _n in by_cat.most_common(top):
        items = by_cat_items[c]
        print('== %s (%d) ==' % (c, len(items)))
        for msg, f, line in items[:top]:
            print('   %s @ %s:%d' % (msg, f, line))
        if len(items) > top:
            print('   ... (%d more)' % (len(items) - top))
    return heads


def norm_set(heads):
    """Diff key that survives line shifts: (message, file) multiset."""
    return collections.Counter((msg, f) for msg, f, _line in heads)


def diff(base_log, cur_log):
    a = norm_set(parse_heads(base_log))
    b = norm_set(parse_heads(cur_log))
    only_a = sorted((a - b).elements())
    only_b = sorted((b - a).elements())
    print()
    print('=== diff vs %s ===' % os.path.basename(base_log))
    print('only in base (fixed): %d' % len(only_a))
    for msg, f in only_a:
        print('   - [%s] %s' % (f, msg))
    print('only in current (NEW): %d' % len(only_b))
    for msg, f in only_b:
        print('   + [%s] %s' % (f, msg))
    return only_b


def write_baseline(label, log_path):
    heads = parse_heads(log_path)
    data = {
        'label': label,
        'log': os.path.relpath(log_path, REPO).replace('\\', '/'),
        'unique_heads': len(heads),
        'categories': dict(collections.Counter(category_of(m) for m, _f, _l in heads)),
        'heads': [{'message': m, 'file': f, 'line': l} for m, f, l in heads],
    }
    os.makedirs(os.path.dirname(BASELINE), exist_ok=True)
    with io.open(BASELINE, 'w', encoding='utf-8', newline='\n') as f:
        json.dump(data, f, ensure_ascii=False, indent=2)
        f.write('\n')
    print('baseline written: %s (%d heads)' % (os.path.relpath(BASELINE, REPO), len(heads)))


def main():
    ap = argparse.ArgumentParser(description='clippy census pipeline')
    sub = ap.add_subparsers(dest='cmd', required=True)

    p_run = sub.add_parser('run', help='强制 codegen + clippy + 报告')
    p_run.add_argument('--label', required=True, help='census 标签，如 c77')
    p_run.add_argument('--base', default=None, help='对比基线日志路径（.temp/bl_clippy_cXX.log）')
    p_run.add_argument('--no-codegen', action='store_true', help='跳过强制 codegen（只跑 clippy）')
    p_run.add_argument('--fail-on-new', action='store_true', help='出现新增告警时退出码 1')
    p_run.add_argument('--top', type=int, default=12, help='每类展示条数')

    p_rep = sub.add_parser('report', help='只对既有日志做分桶')
    p_rep.add_argument('--log', required=True)
    p_rep.add_argument('--top', type=int, default=12)

    p_base = sub.add_parser('baseline', help='把某次 census 固化为基线 JSON')
    p_base.add_argument('--label', required=True)

    args = ap.parse_args()

    if args.cmd == 'report':
        report(args.log, args.top)
        return 0

    if args.cmd == 'baseline':
        log = os.path.join(TEMP, 'bl_clippy_%s.log' % args.label)
        if not os.path.exists(log):
            print('missing log: %s' % log)
            return 2
        write_baseline(args.label, log)
        return 0

    # run
    if not args.no_codegen and not force_codegen():
        return 2
    log, rc = run_clippy(args.label)
    if rc != 0:
        print('clippy FAILED (rc=%d) — compile error, see %s' % (rc, log))
        return 2
    report(log, args.top)
    new = []
    if args.base:
        base = args.base
        if not os.path.isabs(base):
            base = os.path.join(REPO, base)
        if not os.path.exists(base):
            print('missing base log: %s' % base)
            return 2
        new = diff(base, log)
    if args.fail_on_new and new:
        print()
        print('FAIL: %d new warning(s) appeared' % len(new))
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())