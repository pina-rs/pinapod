# Pod Containers and Prefixes

`String`, `Vec`, and `Option` in a PinaPod schema are bounded, allocation-free account types. The derive maps them to `PodString`, `PodVec`, and `PodOption` representations with alignment one.

## Schema aliases and explicit prefixes

<!-- {=podSchemaAliases} -->

The schema aliases choose common prefix widths, so ordinary declarations stay short:

- `String<N>` is `PodString<N, 1>`.
- `Vec<T, N>` is `PodVec<T, N, 2>`.

<!-- {/podSchemaAliases} -->

```rust
use pinapod::String;
use pinapod::Vec;

type Name = String<32>; // PodString<32, 1>
type Scores = Vec<u64, 16>; // PodVec<u64, 16, 2>
```

These are ordinary Rust type aliases, so editors and `rust-analyzer` resolve them directly without macro magic.

Use `PodString<N, PFX>`, `PodVec<T, N, PFX>`, or `PodOption<T, PFX>` directly when a wire format requires another prefix width:

```rust
use pinapod::PodString;
use pinapod::PodVec;

type LongText = PodString<1024, 2>;
type SmallList = PodVec<u64, 12, 1>;
type LargeList = PodVec<u64, 100_000, 4>;
```

<!-- {=podPrefixWidthRule} -->

`PFX` is the width in bytes of the length prefix or tag that precedes the payload, and it must be `1`, `2`, `4`, or `8`.

<!-- {/podPrefixWidthRule} -->

<!-- {=podStringCapacityRule} -->

The capacity must fit that prefix: `String<255>` (`PFX = 1`) is valid, `String<256>` is rejected at compile time, and `PodString<256, 2>` restores it with a two-byte prefix.

<!-- {/podStringCapacityRule} -->

<!-- {=podVecCapacityRule} -->

The element count must fit that prefix: `Vec<u64, 65_535>` (`PFX = 2`) is valid, `Vec<u64, 65_536>` is rejected at compile time, and `PodVec<u64, 65_536, 4>` restores it with a four-byte prefix (or `PodVec<u64, 255, 1>` for a one-byte prefix).

<!-- {/podVecCapacityRule} -->

<!-- {=podPrefixAttributeRejection} -->

The derive rejects `#[pinapod(prefix = u16)]`. Prefix width belongs in the field type, so the declaration shows the exact wire representation and preserves the width through nested fields.

<!-- {/podPrefixAttributeRejection} -->

Changing a prefix width changes the wire format. Changing capacity changes the fixed representation size without changing existing active value encodings.

<!-- {=podCapacityOverflowAdvice} -->

Choose the capacity from the largest value the schema must hold, because a write that does not fit is rejected rather than truncated.

<!-- {/podCapacityOverflowAdvice} -->

## `PodVec` maps native elements

`PodVec<u64, 8, 2>` stores `PodU64` elements. Write schemas and write-side inputs with native types:

```rust
use pinapod::PodVec;

let mut values = PodVec::<u64, 8, 2>::default();
values.try_set([13_u64, 21, 34])?;

assert_eq!(values[0].get(), 13);
# Ok::<(), pinapod::PinaPodError>(())
```

`try_set` and `try_extend` accept arrays, slices, and standard vectors through `AsRef<[V]>`. Knowing the exact input length upfront lets them reject overflow before modifying any byte. Reading returns the alignment-one pod elements (`PodU64`), which expose `get` and `set` to cross the unaligned boundary cleanly.

## Validating accessors for unvalidated references

Values reached through a safe reader (`read_exact`, `read_prefix`) or safe constructor are already validated, so `as_str()`, `as_slice()`, and `get_ref()` are zero-overhead accessors.

When code holds a container reference that did not pass through a validating reader (for example, inside an unsafe boundary), use the validating counterparts instead:

- `PodString::try_as_str(&self) -> Result<&str, PinaPodError>`
- `PodVec::try_as_slice(&self) -> Result<&[T], PinaPodError>`
- `PodOption::try_get_ref(&self) -> Result<Option<&T>, PinaPodError>`

Each enforces the exact same prefix, tag, UTF-8, and element checks as `ZcValidate`.

## Vacated capacity is always zeroed

<!-- {=podZeroedInactiveCapacityContract} -->

Every container starts with fully initialized backing storage.

Operations that shorten or clear active data zero the bytes they vacate, so a later raw read or canonical serialization cannot disclose a previous value.

<!-- {/podZeroedInactiveCapacityContract} -->

`Default` zeroes both the prefix and inactive capacity, setting a `PodOption` to `None` zeroes its payload, and `truncate`, `clear`, `pop`, `remove`, `swap_remove`, and `retain` all zero the slots they vacate.

## `Vec<String<M>, N>` in compact accounts

`Vec<String<M>, N>` is a supported compact tail. The outer vector packs only active elements into the tail, while each active element occupies the fixed representation of `String<M>` (`1 + M` bytes with the default prefix).

For `Vec<String<8>, 4>`, each active entry uses 9 bytes (1 length byte + 8 payload bytes), whether it holds `"a"` or `"pinapod"`. This fixed element footprint keeps element indexing O(1) and reuses `PodString` validation directly.
