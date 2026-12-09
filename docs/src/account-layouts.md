# Choose an Account Layout

Fixed and compact schemas share the same field encodings. They differ in where bounded capacity lives and whether an account resizes at runtime.

| Dimension          | Fixed (`#[derive(PinaPod)]`)                      | Compact (`#[pinapod(compact)]`)                               |
| ------------------ | ------------------------------------------------- | ------------------------------------------------------------- |
| Allocation size    | Constant `Type::SIZE` bytes                       | `MIN_SIZE..=MAX_SIZE`, growing by `TAIL_ALIGNMENT`            |
| Unused capacity    | Reserved inside the account                       | Not allocated until written                                   |
| Field access       | Direct struct field offset after validation       | Direct header field + prefix walk across earlier tails        |
| Mutation           | Mutable reference (`read_exact_mut`)              | Atomic, preflighted `*Patch` (`try_update_or_len` / `update`) |
| Nested containers  | Arbitrary recursively bounded combinations        | Flat tail grammar (`String`, `Vec`, `Option`, `Vec<String>`)  |
| Generic parameters | Type parameters (`T: ZcField`) and const generics | Const-generic capacities (`const CAP: usize`) on structs      |
| Enums              | Unit enums (`#[repr(u8..=u64)]`)                  | Tagged unions with unit, fixed, `String`, and `Vec` payloads  |

## Fixed accounts reserve capacity in the account

A fixed account always occupies `Schema::SIZE` bytes.

<!-- {=podContainerFootprintContract} -->

A container reserves its full capacity wherever it appears, so a smaller value never shrinks the representation.

`String<32>` occupies its one-byte prefix plus all 32 payload bytes, and `Vec<u64, 8>` occupies its two-byte prefix plus space for all eight elements.

<!-- {/podContainerFootprintContract} -->

`Option<T>` also reserves its tag and the complete representation of `T`, even when the value is absent.

Choose a fixed layout when the maximum allocation is small, rent overhead is negligible, or the account never needs reallocation. A field offset never moves, so every access is a direct offset after validation, and fixed schemas support recursively bounded combinations such as `Vec<String<16>, 4>`, `Option<Vec<u64, 8>>`, and `Vec<Option<String<8>>, 4>`.

Read [Fixed Accounts](./fixed-accounts.md) for initialization, read contracts, generics, and materialization.

## Compact accounts reserve capacity in the schema

A compact account has a fixed header followed by active tail bytes. The schema still declares a hard maximum for each string and vector, but the allocation only pays rent for active data: a five-byte `String<64>` tail occupies five payload bytes, with its length prefix stored in the header.

Choose a compact layout when active data is typically much smaller than the upper bound and rent savings outweigh the resize lifecycle. Updating an earlier tail shifts subsequent tails in place via an atomic patch.

Read [Compact Accounts](./compact-accounts.md) for the field grammar and patch lifecycle, or [Compact Enums](./compact-enums.md) for variable-size tagged unions.

## Both layouts use the same field encodings

The underlying value encodings never change between layouts:

- Integers use little-endian bytes (`PodU16`–`PodU128`, `PodI16`–`PodI128`).
- Booleans use one byte (`0` or `1`).
- Floats (`floats` feature) store complete IEEE-754 little-endian bit patterns.
- Fixed-point numbers (`fixed` feature) store raw little-endian integer bits.
- Strings store a length prefix and UTF-8 bytes.
- Vectors store an element count and mapped fixed-size element bytes.
- Options store a `0` or `1` tag and an optional payload.

A compact layout relocates active string and vector payloads out of the header; it does not introduce a second value encoding.
