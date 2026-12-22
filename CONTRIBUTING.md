# Contributing

Issues and pull requests are welcome. The project is in preview, so the protocol and UI may change incompatibly; please open an issue before making a large change.

**Do not open a public issue for security vulnerabilities**; see [`SECURITY.md`](SECURITY.md).

## Required before submitting

CI runs exactly these, so run them locally first:

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # required: rust-toolchain.toml pins 1.95 and Homebrew's cargo is too old
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast
cargo audit                            # warnings pass; only vulnerabilities fail
(cd apps/rd_app && flutter analyze && flutter test)
```

Linux builds need `libgtk-3-dev libwebkit2gtk-4.1-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype6-dev` (see `.github/workflows/ci.yml`).

## Requirements for changes

| Requirement | Notes |
|---|---|
| Bug fixes come with tests | The test must fail on the old code. A test that only passes on the new code does not count |
| One thing per PR | Commit formatting and logic changes separately |
| No unrelated refactoring | Every changed line should trace back to the purpose in the PR description |
| No secrets | `server.yaml`, `*.jks`, `key.properties` and `.env` are in `.gitignore`; GitHub secret scanning and push protection are enabled |
| Explain dependency changes | State the purpose and license of new dependencies. Do not run `cargo update` casually (`Cargo.lock` pins versions on purpose, see `docs/Design.md` §7) |
| Protocol changes bump the version | See `docs/Design.md`; there is currently no protocol compatibility promise |

Write commit messages in English, stating what changed and why. Do not write just `fix` or `update`.

Documentation is written in English. The README and website also have a Chinese version (`README.zh-CN.md`, `website/zh/`); keep them in step.

## License

Code contributed to this repository is licensed under **MIT OR Apache-2.0**, the same as the project.

## Maintainers: syncing docs to the GitHub wiki

Documentation sources are in `docs/`, with wiki-style links between pages. The wiki is a separate git repository:

```bash
git clone <repo-url>.wiki.git ../remote-console.wiki
./scripts/sync-wiki.sh ../remote-console.wiki          # copies only; no commit, no push
cd ../remote-console.wiki && git add -A && git commit -m "Sync docs" && git push
```

The first time, create any page manually in the repository's Wiki tab so that the wiki repository exists.

## Maintainers: releasing

See [`docs/Release-Candidate.md`](docs/Release-Candidate.md). Pushes and pull requests never create a release or upload public assets.
