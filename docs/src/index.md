# PinaPod

<!-- {=pinapodIntro} -->

**`PinaPod`** defines alignment-one, allocation-free, zero-copy representations for Solana account and instruction bytes. Derive `PinaPod` on a struct or enum to get a canonical wire layout whose safe readers validate every tag, discriminant, length prefix, UTF-8 byte, and buffer bound before forming a reference.

<!-- {/pinapodIntro} -->

Fixed schemas reserve every bounded field at its maximum size so offsets never move. Compact schemas pack only active string and vector bytes after a fixed header so accounts grow and shrink with live data.

Start with [Choose an Account Layout](./account-layouts.md) to pick the right representation for your schema, or jump straight to [Fixed Accounts](./fixed-accounts.md), [Compact Accounts](./compact-accounts.md), or [Compact Enums](./compact-enums.md).

## What PinaPod guarantees

<!-- {=podAlignmentAndValidationContract} -->

All representations have alignment one, so a stored field can be read at any byte offset without a copy or a relocation.

Safe readers validate tags, lengths, UTF-8, enum discriminants, nested values, and slice bounds before they return a reference.

<!-- {/podAlignmentAndValidationContract} -->

<!-- {=pinapodGuarantees} -->

- **Validated before cast**: safe readers verify the complete representation before returning a typed reference.
- **Explicit read contracts**: fixed `read_exact` rejects truncated and trailing bytes; `read_prefix` validates one value at the start of a larger buffer.
- **Zero-cost all-POD fast paths**: types where every initialized bit pattern is valid set `ZcValidate::TRIVIALLY_VALID = true`, eliminating element loops at compile time.
- **Atomic compact updates**: `#[pinapod(compact)]` generates typed patches with checked offset arithmetic and single-pass `try_update_or_len` commits — rejected writes leave bytes untouched.
- **Canonical zeroing**: fixed and compact initialization zero destination storage after verifying buffer size (and re-zero on configuration or validation failure); shortening or clearing any container or compact tail zeroes vacated bytes so stale data is never disclosed.
- **Field-attributed diagnostics**: fixed schemas and compact structs expose `diagnose(&bytes)` to report the exact field and `PinaPodError` that rejected a buffer.
- **`no_std` and zero default dependencies**: compiles cleanly for bare-metal and SBF targets with Rust 1.89+.

<!-- {/pinapodGuarantees} -->

## Quick start

<!-- {=pinapodInstall} -->

```toml
[dependencies]
pinapod = "0.4"
```

PinaPod is `no_std` with zero default features and supports Rust 1.89+ (aligned with Agave's toolchain window; see [Supported toolchains](https://pina-rs.github.io/pinapod/support.html)).

<!-- {/pinapodInstall} -->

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

## Navigating the book

| Section                                                                | Covers                                                                            |
| ---------------------------------------------------------------------- | --------------------------------------------------------------------------------- |
| [Choose an Account Layout](./account-layouts.md)                       | Fixed vs. compact trade-offs, wire encoding parity, and rent impact               |
| [Fixed Accounts](./fixed-accounts.md)                                  | `read_exact`, `read_prefix`, `initialize`, `initialize_zeroed`, generics, nesting |
| [Compact Accounts](./compact-accounts.md)                              | Header + tail grammar, `*Patch`, `updated_len`, `try_update_or_len`, resizing     |
| [Compact Enums](./compact-enums.md)                                    | Tagged unions with unit, fixed, string, and vector payloads                       |
| [Pod Containers and Prefixes](./containers.md)                         | `String<N>`, `Vec<T, N>`, `PodString`, `PodVec`, `PodOption`, zeroing rules       |
| [Discriminators and Versioning](./discriminators.md)                   | Prefix checking, framework-owned fields, and versioned account schemas            |
| [Traits, Errors, and Features](./traits-and-features.md)               | Traits, `PinaPodError`, `diagnose`, `TRIVIALLY_VALID`, `FromZc`, feature flags    |
| [Framework Integration](./pina-integration.md)                         | Embedding PinaPod in Pina or another framework via `no_inherent` and `skip_patch` |
| [Safety Model](./safety.md)                                            | Soundness boundaries, regression map, design decisions, Miri, Kani, and fuzzing   |
| [Benchmarks](./benchmarks.md) and [Supported Toolchains](./support.md) | Criterion and iai-callgrind gates, MSRV policy, and Agave alignment               |

Use the [`pinapod` API reference](https://docs.rs/pinapod) for exact item signatures, and verify both the book and API documentation locally with `devenv shell verify:docs`.
