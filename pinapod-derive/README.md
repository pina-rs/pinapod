<h1 align="center">pinapod-derive</h1>

<!-- {=pinapodDeriveBadges} -->

<p align="center">
	<a href="https://crates.io/crates/pinapod-derive"><img alt="Crates.io" src="https://img.shields.io/badge/crates.io-pinapod--derive-orange?logo=rust&style=flat-square"></a>
	<a href="https://docs.rs/pinapod-derive/"><img alt="Docs.rs" src="https://img.shields.io/badge/docs.rs-pinapod--derive-1f425f?logo=docs.rs&style=flat-square"></a>
	<a href="https://github.com/pina-rs/pinapod/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/pina-rs/pinapod/ci.yml?label=CI&logo=githubactions&style=flat-square"></a>
	<a href="https://opensource.org/license/apache-2.0"><img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-blue?logo=apache&style=flat-square"></a>
</p>

<!-- {/pinapodDeriveBadges} -->

<!-- {=pinapodDeriveIntro} -->

`pinapod-derive` implements `#[derive(PinaPod)]`, generating alignment-one zero-copy representations, validated readers, field-attributed diagnostics, value traits (`PartialEq`, `Eq`, `Hash`, `Debug`), `to_native()` materialization, and atomic compact patches for Rust structs and enums.

Depend on [`pinapod`](https://crates.io/crates/pinapod), which re-exports the derive macro alongside its runtime traits and keeps both crates locked to the exact same version.

<!-- {/pinapodDeriveIntro} -->

<!-- {=pinapodInstall} -->

```toml
[dependencies]
pinapod = "0.4"
```

PinaPod is `no_std` with zero default features and supports Rust 1.89+ (aligned with Agave's toolchain window; see [Supported toolchains](https://pina-rs.github.io/pinapod/support.html)).

<!-- {/pinapodInstall} -->

```rust
use pinapod::PinaPod;

#[derive(PinaPod)]
struct Balance {
	owner: [u8; 32],
	amount: u64,
	frozen: bool,
}
```

## Struct and field attributes

### Struct options (`#[pinapod(...)]`)

<!-- {=podDeriveStructOptions} -->

- `compact` — generate a compact layout with a fixed header and packed dynamic tails. Without it, the schema uses a fixed layout of `Type::SIZE` bytes.
- `no_inherent` — suppress inherent schema helper methods so an enclosing framework can expose account-aware methods with the same names while keeping all `PinaPodFixed` / `PinaPodCompact` trait implementations. Structs only.
- `crate = path::to::pinapod` — override the resolved `pinapod` crate path when re-exporting `PinaPod` through another crate.

<!-- {/podDeriveStructOptions} -->

### Field options (`#[pinapod(...)]`)

<!-- {=podDeriveFieldOptions} -->

- `skip_accessor` — keep the field in storage and validation, but generate no convenience accessor method.
- `skip_patch` — keep the field in compact storage and validation, but omit it from the generated patch builder. Frameworks use this for metadata such as account discriminators that application code must not overwrite.

<!-- {/podDeriveFieldOptions} -->

Direct dependencies can rename the `pinapod` package in `Cargo.toml`; the derive resolves that dependency automatically. A framework that re-exports PinaPod provides its public crate path and can suppress inherent helpers or protect discriminator fields:

```rust
#[derive(pina::PinaPod)]
#[pinapod(crate = pina::pinapod, no_inherent)]
struct FrameworkAccount {
	#[pinapod(skip_accessor, skip_patch)]
	discriminator: [u8; 8],
	value: u64,
}
```

## Fixed output

For a fixed struct named `Balance`, the derive generates:

- `BalanceZc`, an alignment-one representation with mapped pod fields, conditional `PartialEq`, `Eq`, `Hash`, `Debug`, and `to_native()` materialization.
- `PinaPod` and `PinaPodFixed` trait implementations (including `PinaPodFixed::initialize_zeroed`, callable with `use pinapod::PinaPodFixed;` or `<Balance as PinaPodFixed>::initialize_zeroed(...)`).
- Inherent `Balance::SIZE` (calculated with `size_of::<BalanceZc>()`) plus forwarding `read_exact`, `read_exact_mut`, `read_prefix`, `read_prefix_mut`, `validate_exact`, `validate_prefix`, `initialize`, and `diagnose` methods.
- Recursive `ZcValidate` (with compile-time `TRIVIALLY_VALID`), `ZcElem`, `ZcField`, and `FromZc` implementations.

For a unit enum with `#[repr(u8)]`, `#[repr(u16)]`, `#[repr(u32)]`, or `#[repr(u64)]`, the derive generates a transparent companion that checks compiler-evaluated discriminants and converts to and from the native enum.

## Compact output

Add `#[pinapod(compact)]` on a struct or `#[repr(u8|u16|u32|u64)]` enum to select the compact layout.

For a compact struct, the derive generates an alignment-one header, a validated borrowed `*Ref` reader (with conditional `PartialEq`, `Eq`, `Hash`, `Debug`, and `to_native()`), an atomic `*Patch` builder supporting `updated_len`, `update`, `try_update_or_len`, `initialize`, and `initialize_zeroed`, plus `diagnose`. Dynamic length metadata and internal edit state stay private.

Compact struct fields support these forms:

<!-- {=podCompactFieldGrammar} -->

- `String<N>`
- `Vec<T, N>` when `T` has a fixed representation
- `Option<T>` when `T` has a fixed representation
- `Option<String<N>>`
- `Option<Vec<T, N>>` when `T` has a fixed representation
- `Vec<String<M>, N>`

<!-- {/podCompactFieldGrammar} -->

A compact struct can contain multiple dynamic tails and const-generic capacities. Compact enums support unit variants, fixed `PinaPodFixed` payloads, `String<N>` payloads, and `Vec<T, N>` payloads; their `*Ref` views expose the validated variant payloads directly (without `diagnose`, `PartialEq`/`Eq`/`Hash`/`Debug`, or `to_native()`). Unsupported dynamic nesting produces a compile error that lists the accepted forms.

## Container recognition and prefix widths

<!-- {=podContainerRecognitionRule} -->

The derive classifies a field as a dynamic container when it is spelled as an unqualified `String`, `PodString`, `Vec`, `PodVec`, or `Option`, a literal `pinapod::`, `pinapod::pod::`, or `pina::` path, or `core::option::Option` / `std::option::Option`. Every other path — including a renamed dependency alias such as `wire::String<8>` — is treated as fixed inline storage and must implement `ZcField` (import `use wire::String;` and write `String<8>` to select a dynamic tail).

Because recognition matches literal path segments, avoid naming a local module `pinapod` or `pina` with custom `String`/`PodString`/`Vec`/`PodVec`/`Option` types, or reference them via an unambiguous path. A type name alone never grants a built-in mapping: a caller-local `struct i8(bool)` still fails to compile as a schema field.

<!-- {/podContainerRecognitionRule} -->

<!-- {=podSchemaAliases} -->

The schema aliases choose common prefix widths, so ordinary declarations stay short:

- `String<N>` is `PodString<N, 1>`.
- `Vec<T, N>` is `PodVec<T, N, 2>`.

<!-- {/podSchemaAliases} -->

<!-- {=podPrefixWidthRule} -->

`PFX` is the width in bytes of the length prefix or tag that precedes the payload, and it must be `1`, `2`, `4`, or `8`.

<!-- {/podPrefixWidthRule} -->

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

## License

Apache-2.0
