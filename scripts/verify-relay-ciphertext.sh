#!/usr/bin/env bash
# 一条命令证明中继只看得到密文：在本机起真实的中继、宿主机（真实 PTY）与客户端，
# 抓下中继收到的全部终端数据帧，检查输入和输出的明文都不在里面；客户端侧能读到同样内容作对照。
# 需要：cargo、macOS 或 Linux。不连接任何外部服务器。
set -euo pipefail
cd "$(dirname "$0")/.."

TEST=relay_sees_no_plaintext_of_a_real_terminal_session
OUT=$(mktemp)
trap 'rm -f "$OUT"' EXIT

cargo test -p rd-host --test protocol_e2e -- --exact "$TEST" --nocapture 2>&1 | tee "$OUT"
# 测试改名或被过滤掉时 cargo 照样返回 0：必须确认它真的跑了
grep -q "test $TEST ... ok\|^test result: ok. 1 passed" "$OUT" || { echo "✗ 验证用例没有运行" >&2; exit 1; }
echo "✓ 验证通过"
