# Compact Enums

Add `#[pinapod(compact)]` to an integer-represented enum (`#[repr(u8)]`, `#[repr(u16)]`, `#[repr(u32)]`, or `#[repr(u64)]`) to define a variable-size tagged union whose wire footprint follows the active variant rather than the largest variant.

## Declare a compact enum

Every variant requires an explicit discriminant. Data-carrying variants take a single tuple payload:

```rust
use pinapod::PinaPod;
use pinapod::String;
use pinapod::Vec;

#[derive(PinaPod)]
struct TransferPayload {
	amount: u64,
	urgent: bool,
}

#[derive(PinaPod)]
#[pinapod(compact)]
#[repr(u8)]
enum Action {
	Idle = 0,
	Memo(String<64>) = 1,
	Batch(Vec<u16, 16>) = 2,
	Transfer(TransferPayload) = 3,
}
```

Compact enums accept four variant shapes:

| Variant form              | Wire layout after the tag                         | Borrowed `Ref` variant               |
| ------------------------- | ------------------------------------------------- | ------------------------------------ |
| Unit (`Idle = 0`)         | No payload bytes                                  | `ActionRef::Idle`                    |
| `String<N>` / `PodString` | `PFX`-byte length prefix + active UTF-8 bytes     | `ActionRef::Memo(&'a str)`           |
| `Vec<T, N>` / `PodVec`    | `PFX`-byte count prefix + active mapped `T::Pod`s | `ActionRef::Batch(&'a [PodU16])`     |
| Fixed `PinaPodFixed` type | Exact `size_of::<T::Zc>()` bytes                  | `ActionRef::Transfer(&'a PayloadZc)` |

For data-carrying compact enums, discriminants must be unsigned integer literals (fieldless compact enums may use any compiler-evaluated discriminant expression). Compact enums do not support generic parameters or `no_inherent`.

## Storage bounds

The derive implements `PinaPodCompact` with:

- `MIN_SIZE`: the smallest encoded variant (tag size plus the smallest payload, or just the tag size when a unit variant exists).
- `MAX_SIZE`: the tag size plus the largest possible variant payload.
- `TAIL_ALIGNMENT`: the greatest common divisor of valid payload byte increments.

The tag is stored in little-endian form matching the `#[repr(...)]` width (`1`, `2`, `4`, or `8` bytes).

## Initialize, read, and switch variants

Compact enums generate `<Name>Ref<'a>` for reading and `<Name>Patch<'a>` for writing and variant transitions:

```rust
use pinapod::PinaPodCompact;
use pinapod::pod::PodU16;

let mut data = vec![0_u8; Action::MAX_SIZE];

// Initialize with a dynamic string payload.
let len = Action::initialize(&mut data, &ActionPatch::Memo("hello"))?;
match Action::read_prefix(&data[..len])? {
	ActionRef::Memo(text) => assert_eq!(text, "hello"),
	_ => unreachable!(),
}

// Switch to a vector variant; vacated bytes are zeroed if the new variant is shorter.
let items = [PodU16::from(1), PodU16::from(2)];
let next_len = Action::update(&mut data, &ActionPatch::Batch(&items))?;
match Action::read_prefix(&data[..next_len])? {
	ActionRef::Batch(values) => assert_eq!(values.len(), 2),
	_ => unreachable!(),
}
# Ok::<(), pinapod::PinaPodError>(())
```

Just like compact structs, compact enums expose:

- `updated_len(&data, &patch)` to compute the exact target size without mutating bytes.
- `try_update_or_len(&mut data, &patch)` to update in place in one pass or return `Ok(Err(required_len))` when reallocation is needed.
- `initialize_zeroed(&mut data, &patch)` to skip the upfront zero-fill on freshly allocated zeroed memory.
- `diagnose(&data)` to attribute an invalid tag, prefix, UTF-8 byte, or payload element to the schema or variant field.
- `PartialEq`, `Eq`, `Hash`, `Debug`, and `to_native()` on `<Name>Ref`.

If a patch fails validation (for example, a string or vector exceeding its declared capacity), `update` and `try_update_or_len` leave the existing bytes completely unchanged.
