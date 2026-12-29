#!/usr/bin/env bash
# 给一批安装包生成签名清单，上传到中继站点的 /rustdev/update/，在线更新即对外生效。
# 用法：./scripts/publish-update.sh <版本号> <安装包目录>
# 读取 server.yaml：server.ssh_alias、server.domain。私钥默认 ~/.config/rustdev/update.key（可用 RD_UPDATE_KEY_FILE 改）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/lib/cfg.sh"
[ $# -eq 2 ] || { echo "用法：$0 <版本号> <安装包目录>" >&2; exit 1; }
VERSION="$1"; DIR="$(cd "$2" && pwd)"
HOST="${DEPLOY_HOST:-$(cfg server.ssh_alias)}"; DOMAIN="$(cfg server.domain)"
KEY="${RD_UPDATE_KEY_FILE:-$HOME/.config/rustdev/update.key}"
[ -n "$HOST" ] && [ -n "$DOMAIN" ] || { echo "请在 server.yaml 里写 server.ssh_alias 与 server.domain" >&2; exit 1; }
[ -f "$KEY" ] || { echo "找不到签名私钥 ${KEY}" >&2; exit 1; }

export PATH="$HOME/.cargo/bin:$PATH"
( cd "$ROOT" && cargo run -q --release --locked -p rd-update --bin rd-release -- manifest "$VERSION" "$DIR" "$KEY" "$DOMAIN" )

# 只传清单里列出的文件
FILES=()
while IFS= read -r f; do FILES+=("$f"); done < <(python3 -I -c 'import json,sys; print("\n".join(a["file"] for a in json.load(open(sys.argv[1]))["artifacts"].values()))' "$DIR/manifest.json")

DEST="/www/wwwroot/$DOMAIN/rustdev/update"
ssh "$HOST" "mkdir -p '$DEST' && chmod 755 '$(dirname "$DEST")' '$DEST'"
# 先传安装包，最后换清单：客户端不会看到指向半截文件的清单
for f in "${FILES[@]}"; do rsync -t "$DIR/$f" "$HOST:$DEST/$f"; done
rsync -t "$DIR/manifest.json" "$DIR/manifest.json.sig" "$HOST:$DEST/"
ssh "$HOST" "chmod 644 '$DEST'/*"

CODE="$(curl -s -o /dev/null -m 15 -w '%{http_code}' "https://$DOMAIN/rustdev/update/manifest.json")"
[ "$CODE" = 200 ] || { echo "上传完成但 https://$DOMAIN/rustdev/update/manifest.json 返回 ${CODE}" >&2; exit 1; }
curl -fsS -m 15 "https://$DOMAIN/rustdev/update/manifest.json" | cmp - "$DIR/manifest.json"
echo "已发布 ${VERSION} 到 https://$DOMAIN/rustdev/update/"
echo "备用源（正式版才做）：把 $DIR 里的 manifest.json、manifest.json.sig 和安装包传到 GitHub Release v${VERSION}"
