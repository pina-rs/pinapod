---
pinapod: fix
pinapod-derive: fix
---

# Optimize SWAR UTF-8 validation and single-pass compact patch paths

- Add alignment-free, const-`MAX`-specialized SWAR ASCII validation (`validate_from_utf8_max` / `str_from_utf8_max`) using overlapping `u64`/`u32`/byte checks for bounded strings up to 64 bytes and a 16-byte loop fallback, eliminating `core::str::from_utf8` call overhead and LLVM vectorization prologues on ASCII payloads.
- Fuse compact `Patch::try_update_or_len` into a single pass that validates inputs, header, and existing tails while capturing old offsets/lengths, checks capacity atomically before mutation, and writes relocations, payloads, vacated-tail zeroing, and header updates directly without `Mut` staging or redundant commit-entry revalidation.
- Add `copy_nonoverlapping_fast` for inline short (`<= 16` byte) copies in `PodString::try_set` and compact tail writes, and replace `try_initialize`'s `Mut::commit` round-trip with direct header validation and sequential payload writes.
- Replace checked prefix/offset chains with exact width-bounded operations for `PFX <= 2` across compact struct and compact enum validation paths (`-30.8%` to `-84.7%` Callgrind `Ir` across compact, many-tail, and large hot paths; zero regressions).
