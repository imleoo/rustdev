## What changed and why

<!-- One or two sentences. Related issue: Fixes # -->

## How it was verified

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace --no-fail-fast`
- [ ] App changes: `flutter analyze` and `flutter test`
- [ ] Bug fixes: the new test fails on the old code

## Checklist

- [ ] No secrets, `server.yaml`, keystore, personal paths or email addresses committed
- [ ] Formatting and logic changes are in separate commits
- [ ] Protocol or user-visible behavior changed: `docs/` and `CHANGELOG.md` updated
