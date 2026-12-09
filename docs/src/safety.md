# Safety Model

PinaPod uses `unsafe` pointer casts inside its audited runtime to form typed zero-copy references over raw account bytes. The public safe API proves every precondition required by those casts. Validation is part of memory safety, not an optional data-quality check.

## Safe readers establish the boundary

- A safe fixed reader checks the slice length (`== SIZE` for exact reads, `>= SIZE` for prefix reads) and recursively validates every field through `ZcValidate`.
- A safe compact reader first validates the physical allocation (`MIN_SIZE..=MAX_SIZE`, aligned to `TAIL_ALIGNMENT`), then checks header fields, option tags, length prefixes, capacities, checked offset arithmetic, UTF-8, and nested elements before exposing any field.

The returned view owns that proof for the duration of its borrow. Safe code cannot construct a generated compact header, view, or patch from raw fields or mutate stored length metadata directly.

PinaPod treats two invariants separately:

- Initialized bytes can still hold a semantically invalid value (for example, a boolean byte of `2` or invalid UTF-8).
- A semantically valid active value does not by itself prove that inactive capacity bytes are initialized or zeroed.

Every safe constructor, container mutator, and compact patch upholds both invariants.

## Unsafe extension traits

`ZcElem`, `ZcField`, `PinaPodFixed`, and `PinaPodCompact` are `unsafe` traits whose contracts govern alignment (`== 1`), absence of padding, bit validity for all initialized byte patterns, and load-bearing validation. Prefer `#[derive(PinaPod)]` for application schemas.

- `PinaPodFixed` intentionally defines no manual `SIZE` constant; generic code computes `size_of::<T::Zc>()` directly, and derives expose `Type::SIZE` from that same expression so size metadata can never disagree with the cast type.
- `ZcField` likewise carries no separate size constant.
- `PinaPodCompact` owns `MIN_SIZE`, `MAX_SIZE`, `TAIL_ALIGNMENT`, `HEADER_SIZE`, `validate_storage_len`, `validate`, and `validate_layout`.

## Canonical writes and zeroing

<!-- {=podInitializeZeroingContract} -->

Once destination storage passes the size check, initialization zeroes the complete destination before configuration and validates the finished representation once. If configuration or validation fails, it zeroes the destination again, so a rejected initialization leaves canonical zero bytes rather than a partial value (undersized or oversized slices return an error immediately without modifying their bytes).

<!-- {/podInitializeZeroingContract} -->

- A compact patch validates all capacity, arithmetic, and supplied-value constraints before modifying any byte.
- When a compact update shrinks the encoded length, PinaPod zeroes the vacated suffix.
- Shortening or clearing a `PodString`, `PodVec`, or `PodOption` zeroes every vacated slot or inactive payload.

Zeroing inactive capacity during these write operations prevents stale account bytes from leaking across updates. Keep validation and canonicalization distinct: safe readers do not clear or canonicalize existing storage, and an absent `PodOption` is valid even if its inactive payload contains non-zero bytes (which safe accessors never expose).

## Architectural decisions

### Uncached compact tail offsets

Generated compact `*Ref` views do not cache per-tail byte offsets at construction time; each tail accessor walks the preceding header length prefixes, while update preflight walks tails once using local variables. On-chain SBF compute-unit measurements across Pina example programs showed that offset caching never reduced measured read compute while increasing update cost and view size.

### Layout-only commit-entry revalidation

Compact tail relocation (`commit`) reads only three values from the buffer: `data.len()`, `HEADER_SIZE`, and the stored length prefixes. Copying arbitrary bytes inside proven slice bounds is memory-safe; the sole hazard at relocation time is computing an offset or slice end past the buffer.

By default, `commit` runs `PinaPodCompact::validate_layout`, which checks storage bounds, header length prefixes, option tags, and chained tail bounds without walking per-element semantics. Both `validate_layout` and full `validate` are emitted from the same per-field derive fragments so bounds can never drift apart, and the default trait implementation of `validate_layout` delegates to full `validate` so manual implementations fail closed.

Every value-exposing and persistence boundary (`read_prefix`, `updated_len`, `try_update_or_len`, and `initialize`'s post-commit check) runs the full semantic `validate`. Consumers that want full semantic validation at `commit` entry as well can enable the `compact-commit-full-validation` Cargo feature, which dispatches inside `pinapod` rather than expanding a downstream `#[cfg]`.

## Invariant regression map

Every critical safety invariant is pinned by a permanent native test, Miri test, compile-fail UI fixture, fuzz target, or Kani proof:

| Invariant                                                         | Permanent check                                                                                                                                                  |
| ----------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Fresh and nested containers initialize all inactive capacity      | `container_initialization::assigning_default_containers_keeps_every_account_byte_initialized`, `compact_copy_initializes_inactive_capacity_in_nested_containers` |
| Absent options never expose inactive payloads safely              | `container_initialization::absent_options_do_not_expose_or_validate_inactive_payloads`, `PodOption` doctest                                                      |
| Shrinking containers zero vacated bytes                           | `container_initialization::shortening_or_clearing_a_vector_zeroes_removed_values`, `shortening_or_clearing_a_string_zeroes_removed_bytes`                        |
| Wincode emits canonical zero padding and validates before writing | `wincode_serialize::serialization_does_not_disclose_truncated_capacity`, `string_writer_rejects_a_length_prefix_above_its_capacity`                              |
| Fixed exact reads reject trailing bytes                           | `fixed_pina_pod::fixed_exact_reads_reject_trailing_bytes`                                                                                                        |
| Nonzero enums initialize cleanly and zero on failure              | `fixed_pina_pod::initialization_*`, `compact_backend::compact_initialize_writes_inline_enums_before_commit_validates`                                            |
| Compiler-evaluated enum discriminants work cleanly                | `fixed_pina_pod::enum_uses_compiler_evaluated_discriminants`, `ui/pass/*enum_discriminant_expressions.rs`                                                        |
| Primitive-name shadowing cannot forge a pod mapping               | `ui/fail/primitive_name_shadowing.rs`                                                                                                                            |
| Compact offsets and lengths fail closed on overflow               | `compact_backend.rs` overflow/capacity suite, `validate_layout_rejects_a_tail_end_past_the_buffer`                                                               |
| Rejected compact patches leave storage untouched and retryable    | `compact_commit_shift::compact_patch_retry_after_a_rejected_update_still_commits`, `compact_wide_tagged_union_patch_rejects_over_capacity_atomically`            |
| Generated compact views and metadata stay private                 | `ui/fail/compact_ref_construction_private.rs`, `compact_header_construction_private.rs`, `compact_patch_*_private.rs`, `compact_mut_not_exported.rs`             |
| `skip_patch` omits framework fields from patches                  | `ui/pass/compact_skip_patch.rs`, `ui/fail/compact_skip_patch_builder.rs`                                                                                         |
| Eight-byte prefixes never truncate on 32-bit targets              | `validation::validate_rejects_eight_byte_lengths_that_do_not_fit_usize` + `i686` CI job                                                                          |
| Slice-like setters check total length before mutating             | `pod_types::pod_vec_slice_like_setters_are_atomic_on_overflow`                                                                                                   |
| Invalid prefix widths and capacities fail at compile time         | `ui/fail/prefix_*.rs`, `ui/fail/fixed_prefix_*.rs`, `ui/fail/array_nested_prefix_width.rs`                                                                       |
| Zero-sized compact elements and deep nesting fail at compile time | `ui/fail/zero_sized_compact_vec.rs`, `ui/fail/unsupported_compact_nesting.rs`                                                                                    |
| Generated commits revalidate layout and detect length divergence  | `compact::tests::generated_commits_revalidate_the_buffer_before_relocating_tails`, `generated_updates_fail_closed_when_preflight_and_commit_lengths_diverge`     |
| `compact-commit-full-validation` dispatches in `pinapod`          | `feature_gate::commit_entry_depth_follows_the_feature`                                                                                                           |

Keep this map updated whenever tests move; never drop a regression when an API changes.

## Running verification locally

```sh
devenv shell test:all
devenv shell test:miri
devenv --profile kani shell -- test:kani:all
```

- `tests/compile_contracts.rs` runs all pass and compile-fail UI fixtures with checked `.stderr` snapshots.
- Miri exercises raw pointer casts, aliasing, and memory initialization on real execution paths.
- Kani symbolically proves integer pods, explicit arithmetic, prefix encoding/decoding, inactive option handling, and derive-generated compact schemas.
- `fuzz/` provides coverage-guided `cargo-fuzz` targets over every untrusted-input reader and patch commit (see [`fuzz/README.md`](https://github.com/pina-rs/pinapod/blob/main/fuzz/README.md)).
