---
pinapod: feat
pinapod-derive: feat
---

# Add compact descriptor codec and RFC 3629 UTF-8 validator

- Add the opt-in `compact-descriptor` Cargo feature (`pinapod` -> `pinapod-derive/compact-descriptor`, off by default) for smaller SBF binaries with zero impact when disabled.
- Implement the zero-`unsafe`, `#![no_std]` descriptor-driven compact codec engine in `pinapod::descriptor` (`TailKind`, `CompactTailDesc`, `CompactSchemaDesc`, `TailEdit`, `TailPlan`, and shared `#[inline(never)]` `validate_storage_len`, `validate_layout`, `validate_with_len`, `preflight_lens`, `try_update_or_len`, `initialize_zeroed`, `tail_range`, and `diagnose`) using caller-stack `&mut [TailPlan]` workspace and safe `copy_within`.
- Replace `validate_from_utf8_slow`'s `core::str::from_utf8` call with a compact zero-`unsafe` RFC 3629 UTF-8 byte validator when `compact-descriptor` is enabled while preserving the SWAR ASCII fast path, backed by exhaustive unit tests and Kani equivalence proofs.
- Add `#[pinapod(compact, codec = "inline" | "table")]` per-struct escape hatch and split `pinapod-derive`'s compact struct generator into `generate_specialized` and `generate_descriptor` (`.rodata` `const __DESC` for non-generic structs, stack-built descriptor for generic structs) without emitting consumer-crate `#[cfg]` checks.
