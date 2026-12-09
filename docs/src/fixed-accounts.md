# Fixed Accounts

Use a fixed schema when every field has a compile-time bound and the account allocation stays at one constant size.

## Declare a fixed schema

Derive `PinaPod` without `#[pinapod(compact)]`:

```rust
use pinapod::PinaPod;
use pinapod::String;
use pinapod::Vec;

#[derive(PinaPod)]
struct Profile {
	authority: [u8; 32],
	status: Status,
	display_name: String<32>,
	roles: Vec<u16, 8>,
	note: Option<String<64>>,
}

#[derive(PinaPod, Debug, PartialEq)]
#[repr(u8)]
enum Status {
	Active = 1,
	Suspended = 2,
}
```

The derive generates `ProfileZc` (an alignment-one representation) and exposes `Profile::SIZE`, computed directly from `size_of::<ProfileZc>()`:

```text
32                         authority
+ 1                        status
+ (1 + 32)                 display_name
+ (2 + 8 * 2)              roles
+ (1 + 1 + 64)             note
= 150 bytes                Profile::SIZE
```

`Option<String<64>>` stores both its one-byte option tag and the string's one-byte length prefix plus 64 payload bytes.

## Initialize once, then validate

Use `initialize` for arbitrary or reused storage, or `initialize_zeroed` when the caller has already zeroed the slice (such as a freshly allocated Solana account or a `[0_u8; Schema::SIZE]` stack buffer).

<!-- {=podInitializeZeroingContract} -->

Once destination storage passes the size check, initialization zeroes the complete destination before configuration and validates the finished representation once. If configuration or validation fails, it zeroes the destination again, so a rejected initialization leaves canonical zero bytes rather than a partial value (undersized or oversized slices return an error immediately without modifying their bytes).

<!-- {/podInitializeZeroingContract} -->

```rust
use pinapod::PinaPodError;
use pinapod::String;

let mut data = vec![0xff_u8; Profile::SIZE];
Profile::initialize(&mut data, |profile| {
	profile.authority = [7; 32];
	profile.status = Status::Active.into();
	profile.display_name.try_set("ifi")?;
	profile.roles.try_set([3_u16, 5, 8])?;

	let note = String::<64>::try_from("primary profile")?;
	profile.note.set(Some(note));
	Ok::<(), PinaPodError>(())
})?;
# Ok::<(), PinaPodError>(())
```

`initialize` requires an exact-size slice (`data.len() == Profile::SIZE`). Running configuration before validation lets you set fields such as `Status` whose valid discriminants exclude `0` — a validating reader would reject an unconfigured zeroed buffer.

`PinaPodFixed::initialize_zeroed` skips the upfront `data.fill(0)` pass while preserving post-configuration validation and failure zeroing (import `PinaPodFixed` to call it on the schema type):

```rust
use pinapod::PinaPodFixed;

let mut fresh = [0_u8; Profile::SIZE];
Profile::initialize_zeroed(&mut fresh, |profile| {
	profile.status = Status::Active.into();
	Ok(())
})?;
# Ok::<(), pinapod::PinaPodError>(())
```

## Choose exact or prefix reads

Use `read_exact` / `read_exact_mut` (and `validate_exact`) when the slice must contain one fixed value and nothing else:

```rust
let profile = Profile::read_exact(&data)?;
assert_eq!(profile.display_name.as_str(), "ifi");
assert_eq!(profile.roles[1].get(), 5);
# Ok::<(), pinapod::PinaPodError>(())
```

`read_exact` returns `BufferTooSmall` when the slice is too short and `InvalidLength` when trailing bytes are present. This is the right contract for instruction payloads and accounts whose length is fixed by the schema.

Use `read_prefix` / `read_prefix_mut` (and `validate_prefix`) when one fixed value opens a larger containing buffer:

```rust
let mut envelope = vec![0_u8; Profile::SIZE + 16];
Profile::initialize(&mut envelope[..Profile::SIZE], |profile| {
	profile.status = Status::Active.into();
	Ok(())
})?;
let profile = Profile::read_prefix_mut(&mut envelope)?;
profile.display_name.try_set("updated")?;
# Ok::<(), pinapod::PinaPodError>(())
```

Prefix methods require at least `Profile::SIZE` bytes and ignore trailing bytes. Pick one contract intentionally at each boundary; do not use a prefix read to mask an unexpected account-size mismatch.

## Nest bounded containers and generics

Fixed schemas compose arbitrarily deep bounded containers when every level has a fixed size:

```rust
use pinapod::PinaPod;
use pinapod::String;
use pinapod::Vec;

#[derive(PinaPod)]
struct Directory {
	names: Vec<String<16>, 8>,
	aliases: Vec<Option<String<8>>, 4>,
	preferred_ids: Option<Vec<u64, 16>>,
}
```

Validation walks every active element and skips inactive option payloads. When every field is trivially valid (for example, integers, byte arrays, and nested all-POD structs), the derive sets `ZcValidate::TRIVIALLY_VALID = true` so array and slice walks disappear at compile time.

Fixed structs also support generic type and const parameters bounded by `ZcField`:

```rust
use pinapod::PinaPod;
use pinapod::ZcField;

#[derive(PinaPod)]
struct Envelope<T: ZcField, const TAG_LEN: usize> {
	tag: [u8; TAG_LEN],
	payload: T,
}
```

## Value traits and `to_native`

Generated fixed companions (`ProfileZc`) conditionally implement `PartialEq`, `Eq`, `Hash`, and `Debug` over active content — two buffers with identical active values compare equal regardless of inactive capacity. They also provide `to_native()` (via `FromZc`) to materialize an owned `Profile` value for tests, logging, snapshots, or off-chain inspection.

If these fixed maximums would waste material account rent, switch to a [compact account](./compact-accounts.md).
