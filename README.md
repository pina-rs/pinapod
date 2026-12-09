<h1 align="center">pinapod</h1>

<p align="center">
	<strong>Alignment-one, zero-copy wire formats for <code>no_std</code> Solana accounts and instructions.</strong>
</p>

<p align="center">
	<a href="#why-pinapod"><strong>Why PinaPod?</strong></a> ·
	<a href="#pick-a-layout"><strong>Layouts</strong></a> ·
	<a href="#pod-types"><strong>Pod Types</strong></a> ·
	<a href="#features"><strong>Features</strong></a> ·
	<a href="https://pina-rs.github.io/pinapod/"><strong>Book</strong></a> ·
	<a href="https://docs.rs/pinapod/"><strong>API Docs</strong></a>
</p>

<!-- {=pinapodBadges} -->

<p align="center">
	<a href="https://crates.io/crates/pinapod"><img alt="Crates.io" src="https://img.shields.io/badge/crates.io-pinapod-orange?logo=rust&style=flat-square"></a>
	<a href="https://docs.rs/pinapod/"><img alt="Docs.rs" src="https://img.shields.io/badge/docs.rs-pinapod-1f425f?logo=docs.rs&style=flat-square"></a>
	<a href="https://github.com/pina-rs/pinapod/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/pina-rs/pinapod/ci.yml?label=CI&logo=githubactions&style=flat-square"></a>
	<a href="https://codecov.io/gh/pina-rs/pinapod"><img alt="Coverage" src="https://img.shields.io/codecov/c/github/pina-rs/pinapod?label=coverage&logo=codecov&style=flat-square"></a>
	<a href="https://opensource.org/license/apache-2.0"><img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-blue?logo=apache&style=flat-square"></a>
</p>

<!-- {/pinapodBadges} -->

<!-- {=pinapodIntro} -->

**`PinaPod`** defines alignment-one, allocation-free, zero-copy representations for Solana account and instruction bytes. Derive `PinaPod` on a struct or enum to get a canonical wire layout whose safe readers validate every tag, discriminant, length prefix, UTF-8 byte, and buffer bound before forming a reference.

<!-- {/pinapodIntro} -->

## Why PinaPod?

<!-- {=pinapodGuarantees} -->

- **Validated before cast**: safe readers verify the complete representation before returning a typed reference.
- **Explicit read contracts**: fixed `read_exact` rejects truncated and trailing bytes; `read_prefix` validates one value at the start of a larger buffer.
- **Zero-cost all-POD fast paths**: types where every initialized bit pattern is valid set `ZcValidate::TRIVIALLY_VALID = true`, eliminating element loops at compile time.
- **Atomic compact updates**: `#[pinapod(compact)]` generates typed patches with checked offset arithmetic and single-pass `try_update_or_len` commits — rejected writes leave bytes untouched.
- **Canonical zeroing**: fixed and compact initialization zero destination storage after verifying buffer size (and re-zero on configuration or validation failure); shortening or clearing any container or compact tail zeroes vacated bytes so stale data is never disclosed.
- **Field-attributed diagnostics**: fixed schemas and compact structs expose `diagnose(&bytes)` to report the exact field and `PinaPodError` that rejected a buffer.
- **`no_std` and zero default dependencies**: compiles cleanly for bare-metal and SBF targets with Rust 1.89+.

<!-- {/pinapodGuarantees} -->

## Install

<!-- {=pinapodInstall} -->

```toml
[dependencies]
pinapod = "0.4"
```

PinaPod is `no_std` with zero default features and supports Rust 1.89+ (aligned with Agave's toolchain window; see [Supported toolchains](https://pina-rs.github.io/pinapod/support.html)).

<!-- {/pinapodInstall} -->

## Pick a layout

### Fixed layout

Use a fixed layout when the account allocation never changes. Bounded strings, vectors, options, nested containers, generics, and unit enums all work in fixed schemas and occupy a single compile-time `Schema::SIZE`.

<!-- {=podContainerFootprintContract} -->

A container reserves its full capacity wherever it appears, so a smaller value never shrinks the representation.

`String<32>` occupies its one-byte prefix plus all 32 payload bytes, and `Vec<u64, 8>` occupies its two-byte prefix plus space for all eight elements.

<!-- {/podContainerFootprintContract} -->

<!-- {=pinapodFixedExample} -->

```rust
use pinapod::PinaPod;
use pinapod::String;
use pinapod::Vec;

#[derive(PinaPod)]
struct Profile {
	authority: [u8; 32],
	display_name: String<32>,
	roles: Vec<u16, 8>,
	note: Option<String<64>>,
}

let mut data = vec![0_u8; Profile::SIZE];
Profile::initialize(&mut data, |profile| {
	profile.display_name.try_set("ifi")?;
	profile.roles.try_set([7_u16, 11])?;
	Ok(())
})?;

let profile = Profile::read_exact(&data)?;
assert_eq!(profile.display_name.as_str(), "ifi");
assert_eq!(profile.roles[0].get(), 7);
# Ok::<(), pinapod::PinaPodError>(())
```

<!-- {/pinapodFixedExample} -->

### Compact layout

Add `#[pinapod(compact)]` when the allocation should grow and shrink with active data. Compact schemas keep fixed fields and length metadata in a header, pack active string and vector bytes into trailing tails, and apply changes through a preflighted, atomic `*Patch` builder.

<!-- {=pinapodCompactExample} -->

```rust
use pinapod::PinaPod;
use pinapod::String;
use pinapod::Vec;
use pinapod::pod::PodU64;

#[derive(PinaPod)]
#[pinapod(compact)]
struct Journal {
	pub authority: [u8; 32],
	pub revision: u64,
	pub entries: Vec<u64, 1024>,
	pub note: Option<String<128>>,
}

let mut data = vec![0_u8; Journal::MAX_SIZE];
let entries = [PodU64::from(10), PodU64::from(20)];
let patch = JournalPatch::new()
	.authority([7; 32])
	.revision(1)
	.replace_entries(&entries)
	.note(Some("opening entry"));

let encoded_len = Journal::initialize(&mut data, &patch)?;
let journal = Journal::read_prefix(&data[..encoded_len])?;
assert_eq!(journal.revision.get(), 1);
assert_eq!(journal.note(), Some("opening entry"));
# Ok::<(), pinapod::PinaPodError>(())
```

Compact schemas support multiple tails, const-generic capacities, and tagged-union enums (`#[pinapod(compact)] #[repr(u8)] enum`). See the [compact accounts guide](https://pina-rs.github.io/pinapod/compact-accounts.html) and [compact enums guide](https://pina-rs.github.io/pinapod/compact-enums.html).

<!-- {/pinapodCompactExample} -->

## Set a prefix width in the type

<!-- {=podSchemaAliases} -->

The schema aliases choose common prefix widths, so ordinary declarations stay short:

- `String<N>` is `PodString<N, 1>`.
- `Vec<T, N>` is `PodVec<T, N, 2>`.

<!-- {/podSchemaAliases} -->

Use `PodString<N, PFX>`, `PodVec<T, N, PFX>`, or `PodOption<T, PFX>` directly when the wire format needs another width.

<!-- {=podPrefixWidthRule} -->

`PFX` is the width in bytes of the length prefix or tag that precedes the payload, and it must be `1`, `2`, `4`, or `8`.

<!-- {/podPrefixWidthRule} -->

<!-- {=podStringCapacityRule} -->

The capacity must fit that prefix: `String<255>` (`PFX = 1`) is valid, `String<256>` is rejected at compile time, and `PodString<256, 2>` restores it with a two-byte prefix.

<!-- {/podStringCapacityRule} -->

<!-- {=pinapodPrefixExample} -->

```rust
use pinapod::PinaPod;
use pinapod::PodString;
use pinapod::PodVec;

#[derive(PinaPod)]
struct Archive {
	label: PodString<300, 2>,
	values: PodVec<u64, 1024, 2>,
}
```

<!-- {/pinapodPrefixExample} -->

<!-- {=podPrefixAttributeRejection} -->

The derive rejects `#[pinapod(prefix = u16)]`. Prefix width belongs in the field type, so the declaration shows the exact wire representation and preserves the width through nested fields.

<!-- {/podPrefixAttributeRejection} -->

## Pod types

<!-- {=podTypesTable} -->

| Type                       |                     Stored size | Meaning                                     |
| -------------------------- | ------------------------------: | ------------------------------------------- |
| `PodU16` through `PodU128` |              2 through 16 bytes | Unsigned, little-endian integer             |
| `PodI16` through `PodI128` |              2 through 16 bytes | Signed, little-endian integer               |
| `PodBool`                  |                          1 byte | Boolean with a `0` or `1` byte              |
| `PodF32`                   |                         4 bytes | IEEE-754 binary32 stored as its bit pattern |
| `PodF64`                   |                         8 bytes | IEEE-754 binary64 stored as its bit pattern |
| `PodOption<T, PFX>`        |          `PFX + size_of::<T>()` | Optional fixed representation               |
| `PodString<N, PFX>`        |                       `PFX + N` | UTF-8 string with at most `N` bytes         |
| `PodVec<T, N, PFX>`        | `PFX + N * mapped element size` | Vector with at most `N` mapped pod elements |

<!-- {/podTypesTable} -->

<!-- {=podAlignmentAndValidationContract} -->

All representations have alignment one, so a stored field can be read at any byte offset without a copy or a relocation.

Safe readers validate tags, lengths, UTF-8, enum discriminants, nested values, and slice bounds before they return a reference.

<!-- {/podAlignmentAndValidationContract} -->

## Features

<!-- {=podFeatureTable} -->

| Feature                          | Adds                                                                                      |
| -------------------------------- | ----------------------------------------------------------------------------------------- |
| `compact-commit-full-validation` | Full semantic validation at the compact commit entry instead of the layout-only walk      |
| `fixed`                          | Mappings for signed and unsigned `fixed` 1.x (`^1.29.0`), re-exported as `pinapod::fixed` |
| `floats`                         | `PodF32`/`PodF64` and mappings for native `f32`/`f64`                                     |
| `kani`                           | Kani proof harnesses, compiled by `cargo kani --features kani`                            |
| `solana-address`                 | Mapping for `solana_address::Address`                                                     |
| `solana-program-error`           | Conversion from `PinaPodError` to `ProgramError`                                          |
| `wincode`                        | Canonical `SchemaRead` and `SchemaWrite` implementations                                  |

<!-- {/podFeatureTable} -->

<!-- {=podFeatureDefaultsContract} -->

No feature is enabled by default, so the core crate stays `no_std` and dependency-free.

Enable only what a program reads from or writes to the wire.

<!-- {/podFeatureDefaultsContract} -->

## Documentation and verification

<!-- {=pinapodVerification} -->

The [PinaPod book](https://pina-rs.github.io/pinapod/) covers layout selection, fixed and compact schemas, compact enums, pod containers, framework integration, the safety model, and benchmarks.

Every change is verified across six layers:

- **Native and toolchain matrix**: pinned nightly, current stable, MSRV (`1.89`), bare-metal `thumbv7em-none-eabihf` (`no_std`), and 32-bit `i686` targets.
- **Miri**: exercises pointer casts, aliasing, and initialization invariants on real memory.
- **Kani**: symbolic model-checking proofs for numeric pods, containers, and derive-generated compact schemas.
- **Fuzzing**: coverage-guided `cargo-fuzz` targets over every untrusted-input reader and patch commit (see [`fuzz/README.md`](https://github.com/pina-rs/pinapod/blob/main/fuzz/README.md)).
- **Compile-fail UI fixtures**: pins exact diagnostics for invalid prefixes, unsupported nesting, shadowing lookalikes, and private metadata enforcement.
- **Deterministic benchmarks**: Valgrind/iai-callgrind instruction-count regression gating plus Criterion throughput comparisons.

Report a suspected soundness or security defect through GitHub private vulnerability reporting; see [`SECURITY.md`](https://github.com/pina-rs/pinapod/blob/main/SECURITY.md).

<!-- {/pinapodVerification} -->

## License

Apache-2.0
