---
pinapod: fix
pinapod-derive: fix
---

# Optimize SBF UTF-8 validation and compact patch codegen

- Replace `validate_utf8_rfc3629` with a zero-`unsafe`, zero-`.rodata` 8-byte SWAR ASCII loop and 12-bit nibble-mask RFC 3629 state machine, and route `validate_from_utf8_max` directly to it on `solana`/`bpf` targets while preserving the host SWAR fast paths.
- Delegate `copy_nonoverlapping_fast` directly to `core::ptr::copy_nonoverlapping` (`sol_memcpy_`) on `solana`/`bpf` targets to eliminate per-call-site branch expansion and stack spills in program `.text` while keeping host short-copy specialization intact.
- Remove redundant checked additions in `MAX_SIZE`-bounded compact patch length sums, compute `Vec` byte lengths directly during commit to avoid register spills, and drop the redundant second `validate_storage_len(expected_len)` check in `try_initialize`.
