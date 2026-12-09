# Discriminators and Versioning

PinaPod schemas describe one value. On-chain accounts typically prefix that value with an account discriminator and, for long-lived state, a schema version tag. Neither concept belongs inside PinaPod's wire format itself, so PinaPod never injects hidden headers: your program or framework owns the prefix bytes and checks them explicitly.

## Check a discriminator before parsing

`read_prefix` validates a fixed schema over the first `Type::SIZE` bytes of a slice, making it the natural fit after splitting off a leading discriminator:

```rust
use pinapod::PinaPod;

#[derive(PinaPod)]
struct Profile {
	authority: [u8; 32],
	display_name: pinapod::String<32>,
}

const PROFILE_DISCRIMINATOR: &[u8; 8] = b"PROFILE\x00";

enum AccountError {
	WrongAccount,
	InvalidProfile(pinapod::PinaPodError),
}

fn read_profile(data: &[u8]) -> Result<&ProfileZc, AccountError> {
	let (discriminator, rest) = data.split_at_checked(8).ok_or(AccountError::WrongAccount)?;

	if discriminator != PROFILE_DISCRIMINATOR {
		return Err(AccountError::WrongAccount);
	}

	Profile::read_prefix(rest).map_err(AccountError::InvalidProfile)
}
```

Checking the discriminator first rejects mismatched accounts before paying for schema validation, and `split_at_checked` avoids unchecked slice indexing. Use `Profile::read_exact(rest)` instead if the account format forbids trailing bytes after the payload.

## Embed the discriminator as a leading field

A discriminator written once at creation can also live at offset `0` inside the schema:

```rust
#[derive(PinaPod)]
#[pinapod(compact)]
struct ProfileAccount {
	#[pinapod(skip_accessor, skip_patch)]
	discriminator: [u8; 8],
	authority: [u8; 32],
	display_name: pinapod::String<32>,
}
```

Because PinaPod validation accepts any `[u8; 8]` byte pattern, always compare the stored discriminator bytes against the expected discriminator before using the account. Write the discriminator once during initialization (or let your framework write it). Marking the field `#[pinapod(skip_accessor, skip_patch)]` keeps it in storage and validation while omitting it from convenience accessors and compact patches (note that fixed schemas have no compact patch — a mutable fixed reader `&mut Zc` still exposes its companion fields directly unless wrapped by a framework). Pina marks its account discriminators this way.

## Version a schema with a leading enum

Version the account type with a leading `#[repr(u8)]` enum whose variants name each schema generation:

```rust
use pinapod::PinaPod;

#[derive(PinaPod)]
#[repr(u8)]
enum JournalVersion {
	V1 = 1,
	V2 = 2,
}

#[derive(PinaPod)]
struct JournalV1 {
	revision: u64,
	entries: pinapod::Vec<u64, 64>,
}

#[derive(PinaPod)]
struct JournalV2 {
	revision: u64,
	entries: pinapod::Vec<u64, 256>,
	note: Option<pinapod::String<128>>,
}
```

`JournalVersion::read_prefix` validates the first byte, and the program dispatches to `JournalV1` or `JournalV2` on the remaining slice. Unknown future versions fail cleanly with `PinaPodError::InvalidDiscriminant` instead of misparsing bytes. When building with Pina, Pina's managed ABI migrations automate version envelopes, transitions, and compatibility checks on top of this pattern.
