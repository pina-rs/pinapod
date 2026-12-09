<!-- {@pinapodBadges} -->

<p align="center">
	<a href="https://crates.io/crates/pinapod"><img alt="Crates.io" src="https://img.shields.io/badge/crates.io-pinapod-orange?logo=rust&style=flat-square"></a>
	<a href="https://docs.rs/pinapod/"><img alt="Docs.rs" src="https://img.shields.io/badge/docs.rs-pinapod-1f425f?logo=docs.rs&style=flat-square"></a>
	<a href="https://github.com/pina-rs/pinapod/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/pina-rs/pinapod/ci.yml?label=CI&logo=githubactions&style=flat-square"></a>
	<a href="https://codecov.io/gh/pina-rs/pinapod"><img alt="Coverage" src="https://img.shields.io/codecov/c/github/pina-rs/pinapod?label=coverage&logo=codecov&style=flat-square"></a>
	<a href="https://opensource.org/license/apache-2.0"><img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-blue?logo=apache&style=flat-square"></a>
</p>

<!-- {/pinapodBadges} -->

<!-- {@pinapodDeriveBadges} -->

<p align="center">
	<a href="https://crates.io/crates/pinapod-derive"><img alt="Crates.io" src="https://img.shields.io/badge/crates.io-pinapod--derive-orange?logo=rust&style=flat-square"></a>
	<a href="https://docs.rs/pinapod-derive/"><img alt="Docs.rs" src="https://img.shields.io/badge/docs.rs-pinapod--derive-1f425f?logo=docs.rs&style=flat-square"></a>
	<a href="https://github.com/pina-rs/pinapod/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/pina-rs/pinapod/ci.yml?label=CI&logo=githubactions&style=flat-square"></a>
	<a href="https://opensource.org/license/apache-2.0"><img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-blue?logo=apache&style=flat-square"></a>
</p>

<!-- {/pinapodDeriveBadges} -->

<!-- {@pinapodIntro} -->

**`PinaPod`** defines alignment-one, allocation-free, zero-copy representations for Solana account and instruction bytes. Derive `PinaPod` on a struct or enum to get a canonical wire layout whose safe readers validate every tag, discriminant, length prefix, UTF-8 byte, and buffer bound before forming a reference.

<!-- {/pinapodIntro} -->

<!-- {@pinapodGuarantees} -->

- **Validated before cast**: safe readers verify the complete representation before returning a typed reference.
- **Explicit read contracts**: fixed `read_exact` rejects truncated and trailing bytes; `read_prefix` validates one value at the start of a larger buffer.
- **Zero-cost all-POD fast paths**: types where every initialized bit pattern is valid set `ZcValidate::TRIVIALLY_VALID = true`, eliminating element loops at compile time.
- **Atomic compact updates**: `#[pinapod(compact)]` generates typed patches with checked offset arithmetic and single-pass `try_update_or_len` commits — rejected writes leave bytes untouched.
- **Canonical zeroing**: fixed and compact initialization zero destination storage after verifying buffer size (and re-zero on configuration or validation failure); shortening or clearing any container or compact tail zeroes vacated bytes so stale data is never disclosed.
- **Field-attributed diagnostics**: fixed schemas and compact structs expose `diagnose(&bytes)` to report the exact field and `PinaPodError` that rejected a buffer.
- **`no_std` and zero default dependencies**: compiles cleanly for bare-metal and SBF targets with Rust 1.89+.

<!-- {/pinapodGuarantees} -->

<!-- {@pinapodInstall} -->

```toml
[dependencies]
pinapod = "0.4"
```

PinaPod is `no_std` with zero default features and supports Rust 1.89+ (aligned with Agave's toolchain window; see [Supported toolchains](https://pina-rs.github.io/pinapod/support.html)).

<!-- {/pinapodInstall} -->

<!-- {@pinapodFixedExample} -->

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

<!-- {@pinapodCompactExample} -->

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

<!-- {@pinapodPrefixExample} -->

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

<!-- {@pinapodVerification} -->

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

<!-- {@pinapodDeriveIntro} -->

`pinapod-derive` implements `#[derive(PinaPod)]`, generating alignment-one zero-copy representations, validated readers, field-attributed diagnostics, value traits (`PartialEq`, `Eq`, `Hash`, `Debug`), `to_native()` materialization, and atomic compact patches for Rust structs and enums.

Depend on [`pinapod`](https://crates.io/crates/pinapod), which re-exports the derive macro alongside its runtime traits and keeps both crates locked to the exact same version.

<!-- {/pinapodDeriveIntro} -->
