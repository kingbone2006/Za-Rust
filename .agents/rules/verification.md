---
description: Mandatory build, test, clippy verification gate and release hygiene for za-rust.
---

# Verification & Release Standards

## 1. Verification Gate
Before considering any code change complete, run and verify zero new errors across:

```bash
cargo check --locked
cargo test --locked
cargo test --locked -p zalo-app
cargo clippy --locked --bin za-rust -- -D clippy::correctness -D clippy::let_underscore_future
```

For packaging changes, run `python -m unittest discover -s scripts -p 'test_*.py'` and verify a source archive from a clean commit.

## 2. Storage & Database Safety
- Keep heavy FTS5/history queries on the dedicated WAL `read_conn` with bounded limits and verified indexes (`EXPLAIN QUERY PLAN`).
- Never silently wipe or reset a user's SQLCipher database on transient `SQLITE_BUSY` errors.

## 3. Release & Packaging Hygiene
- `.github/workflows/release.yml` publishes the source ZIP, Windows x64 ZIP and `SHA256SUMS.txt` for RC tags. See `docs/PACKAGING.md`.
- Keep version numbers synchronized via `Cargo.toml` (`env!("CARGO_PKG_VERSION")`), never hardcode stale versions in manifests or `Info.plist`.
- Public documentation (`README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `docs/`) should stay clear, natural, and free of internal developer scratch notes.
