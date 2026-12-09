# Compact Accounts

Use a compact schema when an account's allocation should grow and shrink with active string and vector data. The schema still declares hard upper bounds, while the account stores a fixed header followed only by active tail bytes.

## Declare the schema

Add `#[pinapod(compact)]` and place fixed inline fields before dynamic tails:

```rust
use pinapod::PinaPod;
use pinapod::String;
use pinapod::Vec;

#[derive(PinaPod)]
#[pinapod(compact)]
struct Journal {
	authority: [u8; 32],
	revision: u64,
	checkpoint: Option<u64>,
	entries: Vec<u64, 1024>,
	note: Option<String<128>>,
	labels: Vec<String<16>, 32>,
}
```

`Journal` has three independent dynamic tails (`entries`, `note`, and `labels`). Updating `entries` shifts `note` and `labels` cleanly in place instead of reserving 1,024 entries, 128 note bytes, and 32 labels in every account.

Compact structs also support const-generic tail capacities:

```rust
#[derive(PinaPod)]
#[pinapod(compact)]
struct Parameterized<const NOTE_CAP: usize, const TAG_CAP: usize> {
	note: pinapod::String<NOTE_CAP>,
	tags: pinapod::Vec<[u8; 4], TAG_CAP>,
}
```

The derive accepts these compact field forms:

<!-- {=podCompactFieldGrammar} -->

- `String<N>`
- `Vec<T, N>` when `T` has a fixed representation
- `Option<T>` when `T` has a fixed representation
- `Option<String<N>>`
- `Option<Vec<T, N>>` when `T` has a fixed representation
- `Vec<String<M>, N>`

<!-- {/podCompactFieldGrammar} -->

`PodString<N, PFX>` and `PodVec<T, N, PFX>` provide explicit prefix widths (`PFX` in `1`, `2`, `4`, or `8`). Deeper dynamic nesting — such as `Option<Vec<String<M>, N>>`, `Vec<Vec<T, M>, N>`, or a compact schema as a vector element — is rejected at compile time with an error listing the accepted forms.

## Why dynamic nesting stops at one tail level

Because a compact tail reserves no slot for its maximum payload, indexing element `k` of a `Vec<Vec<T, M>, N>` would depend on the active lengths of elements `0..k`, requiring either a linear scan or an extra wire offset table. Updates would also have to relocate nested tails and outer tails together while keeping Rust, TypeScript, and Dart clients byte-identical.

PinaPod keeps every tail computable in one bounded step:

- `Vec<String<M>, N>` packs only active elements into the tail, while each active string occupies a fixed `PodString<M>` slot (`1 + M` bytes with the default prefix).
- Element indexing stays O(1) and reuses `PodString`'s validator directly.

## Read active and allocated lengths

`read_prefix` checks physical storage bounds and validates the header and all tails before returning a borrowed `JournalRef`:

```rust
let journal = Journal::read_prefix(account_data)?;

assert!(journal.encoded_len() <= journal.storage_len());
assert_eq!(
	journal.spare_capacity(),
	journal.storage_len() - journal.encoded_len(),
);

let revision = journal.revision.get();
let entries = journal.entries();
let note = journal.note();
# Ok::<(), pinapod::PinaPodError>(())
```

- `encoded_len()` is the header plus active tail bytes.
- `storage_len()` is the full supplied slice length.
- `spare_capacity()` is `storage_len() - encoded_len()`.

`PinaPodCompact` enforces the physical allocation contract: `storage_len` must fall within `MIN_SIZE..=MAX_SIZE`, and any bytes beyond `MIN_SIZE` must be a multiple of `TAIL_ALIGNMENT`. `read_prefix` verifies this before inspecting any field.

Like fixed companions, generated `*Ref` views conditionally implement `PartialEq`, `Eq`, `Hash`, `Debug`, and `to_native()`.

## Describe one atomic update

The derive generates `JournalPatch`. A fresh patch leaves every field unchanged until a builder method sets it:

```rust
let patch = JournalPatch::new()
	.revision(next_revision)
	.checkpoint(Some(13_u64))
	.replace_entries(&entries)
	.note(Some("Updated"));
```

- Fixed inline fields use their field name.
- Inline `Option<T>` accepts `Option<T>` directly (`.checkpoint(Some(13_u64))` or `.checkpoint(None)`), as well as `PodOption<T::Pod>` for custom fixed types.
- Vector tails use `replace_<field>` and borrow a slice of mapped pod elements (`&[PodU64]` for `Vec<u64, N>`), avoiding any hidden heap allocation in `no_std`.
- Optional strings accept `Option<&str>`: `None` clears the field, while omitting the call keeps the existing value.

The patch borrows only caller inputs — never account data — and keeps header prefixes, tail offsets, and staged edit state private.

## Apply updates in one or two phases

### Single-pass fast path (`try_update_or_len`)

When an update may already fit inside the current allocation (in-place edits or shrinks), call `try_update_or_len`. It validates the existing bytes, checks all patch inputs, and commits in a single pass when the result fits — returning `Ok(Ok(new_len))`. If the buffer must grow first, it leaves `account_data` untouched and returns `Ok(Err(required_len))`:

```rust
match patch.try_update_or_len(account_data)? {
	Ok(encoded_len) => {
		// Updated in place; shrink account to `encoded_len` if desired.
	}
	Err(required_len) => {
		// Release the borrow, grow the account to `required_len`, then apply `patch`.
	}
}
# Ok::<(), pinapod::PinaPodError>(())
```

### Explicit two-phase resize (`updated_len` + `update`)

Because Solana cannot reallocate an account while its data is borrowed, you can also plan and apply in two explicit phases:

```rust
// Phase 1: borrow immutably and compute the exact target size without mutating.
let required_len = Journal::updated_len(account_data, &patch)?;

// Drop the borrow and reallocate the account if `required_len > current_len`.

// Phase 2: borrow mutably and apply the same patch.
let encoded_len = Journal::update(resized_account_data, &patch)?;
assert_eq!(encoded_len, required_len);
# Ok::<(), pinapod::PinaPodError>(())
```

If preflight fails, the destination bytes remain untouched. If the new value is shorter than before, `update` zeroes the vacated encoded suffix before returning `encoded_len`.

## Initialize new storage

Use `Journal::initialize(account_data, &patch)` (or `patch.initialize_zeroed(account_data)` for freshly zeroed allocations) with a patch that sets every required field:

```rust
let labels = [
	String::<16>::try_from("todo")?,
	String::<16>::try_from("complete")?,
];

let patch = JournalPatch::new()
	.authority(authority)
	.revision(0)
	.replace_entries(&[])
	.note(None)
	.replace_labels(&labels);

let encoded_len = Journal::initialize(account_data, &patch)?;
# Ok::<(), pinapod::PinaPodError>(())
```

<!-- {=podInitializeZeroingContract} -->

Once destination storage passes the size check, initialization zeroes the complete destination before configuration and validates the finished representation once. If configuration or validation fails, it zeroes the destination again, so a rejected initialization leaves canonical zero bytes rather than a partial value (undersized or oversized slices return an error immediately without modifying their bytes).

<!-- {/podInitializeZeroingContract} -->

Always set fields whose all-zero byte pattern is invalid, such as an enum whose discriminants start at `1`.

## Let Pina manage the resize lifecycle

In a Pina program, `UpdateResizableAccount` wraps borrowing, `try_update_or_len` / `updated_len`, rent-adjusted reallocation, and `update` in one builder:

<!-- {=podPinaUpdateResizableAccount} -->

```rust
UpdateResizableAccount {
	account: self.journal,
	rent_account: self.authority,
	program_id: &ID,
	patch: JournalPatch::new()
		.revision(next_revision)
		.replace_entries(&entries)
		.note(Some("Updated")),
}
.invoke::<Journal>()?;
```

The field is named `rent_account`, matching Pina's other reallocation builders.

<!-- {/podPinaUpdateResizableAccount} -->

The builder drops each account-data guard before reallocating and re-borrows the resized slice before committing the patch.
