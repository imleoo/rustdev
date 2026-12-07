#!/usr/bin/env bash
# 把 docs/ 里的页面同步到 GitHub wiki 的本地副本。只复制，不提交、不推送，由你检查后自己提交。
# 用法：./scripts/sync-wiki.sh <wiki 仓库的本地副本目录>
#   wiki 是独立的 git 仓库：git clone <仓库地址>.wiki.git ../remote-console.wiki
# 以 docs/ 为准：目标目录里 docs/ 没有的 .md 页面会被删除（rsync --delete）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="${1:-}"
[ -n "$DEST" ] || { echo "用法：$0 <wiki 仓库的本地副本目录>" >&2; exit 2; }
[ -d "$DEST/.git" ] || { echo "$DEST 不是 git 仓库（wiki 要先 git clone <仓库地址>.wiki.git）" >&2; exit 1; }
DEST="$(cd "$DEST" && pwd)"
URL="$(git -C "$DEST" remote get-url origin 2>/dev/null || true)"
case "$URL" in
  *.wiki.git|*.wiki) ;;
  *) echo "拒绝同步：$DEST 的 origin 是“${URL:-（无）}”，不是 *.wiki.git。别把文档覆盖到别的仓库里。" >&2; exit 1 ;;
esac
[ "$DEST" != "$ROOT" ] || { echo "目标不能是本仓库自己" >&2; exit 1; }

# 只同步 .md；--include/--exclude 同时保护目标里的 .git 等其他文件不被 --delete 误删
rsync -a --delete --include='*.md' --exclude='*' "$ROOT/docs/" "$DEST/"
echo "已同步 $(ls "$DEST"/*.md | wc -l | tr -d ' ') 个页面到 $DEST"
git -C "$DEST" status --short
echo
echo "检查无误后提交并推送："
echo "  cd \"$DEST\" && git add -A && git commit -m \"同步文档\" && git push"
