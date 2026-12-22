#!/usr/bin/env bash
# 重新生成第三方声明：THIRD-PARTY-NOTICES.md（Mermaid 及其依赖 + 全部 Rust 依赖）；Mermaid 依赖清单见 scripts/third-party/gen-mermaid-deps.sh与 App 内置的 Rust 依赖许可证文本。
# 依赖：cargo install cargo-about --locked --features cli。发布平台与白名单见仓库根的 about.toml。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo-about >/dev/null || { echo "需要 cargo-about：cargo install cargo-about --locked --features cli" >&2; exit 1; }

TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
cargo about generate --workspace -c about.toml scripts/third-party/rust.hbs -o "$TMP/rust.md"
{
  cat scripts/third-party/head.md
  echo
  sed 's/^### /### 1.1 /' scripts/third-party/mermaid-deps.md
  echo
  echo '## 2. Rust dependencies'
  echo
  echo 'Grouped by license text below (the same license with different copyright lines forms separate groups).'
  echo
  cat "$TMP/rust.md"
} > THIRD-PARTY-NOTICES.md

# App 只带 rd-app-bridge 的依赖树（Android），文本放进 Flutter 资源，由 main.dart 注册进许可证页
mkdir -p apps/rd_app/assets/licenses
cargo about generate -m crates/rd-app-bridge/Cargo.toml -c about.toml scripts/third-party/app.hbs -o apps/rd_app/assets/licenses/rust-third-party.txt
echo "已生成：THIRD-PARTY-NOTICES.md（$(wc -c < THIRD-PARTY-NOTICES.md | tr -d ' ') 字节）、apps/rd_app/assets/licenses/rust-third-party.txt（$(wc -c < apps/rd_app/assets/licenses/rust-third-party.txt | tr -d ' ') 字节）"
