# Supported Toolchains

PinaPod targets Solana account data, so its minimum supported Rust version (MSRV) tracks the Solana Agave toolchain window rather than the newest stable Rust release.

## MSRV policy

- The MSRV is pinned in `Cargo.toml` (`rust-version = "1.89.0"`) and verified in CI by running the test suite on that exact compiler with `PINAPOD_UI=skip` (skipping the nightly-pinned compile-fail UI cases in `pinapod/tests/compile_contracts.rs`).
- PinaPod raises its MSRV only when the supported Agave window moves, announced as a breaking change in the release changelog.
- Development uses the pinned nightly in `rust-toolchain.toml` (for Miri and compile-fail UI snapshot recording), but nightly is never required for consumers: CI runs the test suite on pinned nightly, current stable, and Rust 1.89.0 (non-nightly jobs skip UI snapshots with `PINAPOD_UI=skip`).

## Agave Rust version alignment

Each row records the Rust compiler pinned by `rust-toolchain.toml` in `anza-xyz/agave`:

| Agave line | Pinned Rust | Covered by PinaPod MSRV 1.89 |
| ---------- | ----------- | ---------------------------- |
| v2.1       | 1.81.0      | No (EOL)                     |
| v2.2       | 1.84.1      | No (EOL)                     |
| v2.3–v3.1  | 1.86.0      | No (EOL)                     |
| v3.2 era   | 1.89.0      | Yes (floor)                  |
| v3.3 era   | 1.90.0      | Yes                          |
| v4.0       | 1.93.1      | Yes                          |
| v4.1       | 1.95.0      | Yes                          |
| v4.2       | 1.96.1      | Yes                          |
| v4.3       | 1.97.1      | Yes                          |

## Optional Solana dependency ranges

The optional Solana integration features declare explicit SDK compatibility ranges in `Cargo.toml`:

- `solana-address`: `>= 2.2, < 3.0`
- `solana-program-error`: `>= 3.0, < 4.0`

These ranges define the SDK type-compatibility window for optional features; building them still requires Rust 1.89+.

## Versioning and releases

Versions and changelogs are managed by [MonoChange](https://github.com/MonoChange/monochange) from `.changeset/*.md` files. Every pull request runs the `changeset-policy` workflow to verify changeset coverage and semantic version classification. Never edit `CHANGELOG.md` directly — MonoChange renders it during the release workflow.
