# Framework Integration

PinaPod is designed to sit cleanly underneath a Solana program framework such as [Pina](https://pina.rs/) without forcing duplicate derive macros, leaked internal helpers, or conflicting validation boundaries.

## Re-exporting PinaPod through a framework

Direct consumers can rename the `pinapod` dependency in `Cargo.toml` and `#[derive(PinaPod)]` resolves it automatically. When a framework re-exports `pinapod` under its own namespace, pass `crate = ...` and optionally `no_inherent`:

```rust
#[derive(pina::PinaPod)]
#[pinapod(crate = pina::pinapod, no_inherent)]
struct FrameworkAccount {
	#[pinapod(skip_accessor, skip_patch)]
	discriminator: [u8; 8],
	authority: [u8; 32],
	amount: u64,
}
```

### Struct options

<!-- {=podDeriveStructOptions} -->

- `compact` — generate a compact layout with a fixed header and packed dynamic tails. Without it, the schema uses a fixed layout of `Type::SIZE` bytes.
- `no_inherent` — suppress inherent schema helper methods so an enclosing framework can expose account-aware methods with the same names while keeping all `PinaPodFixed` / `PinaPodCompact` trait implementations. Structs only.
- `crate = path::to::pinapod` — override the resolved `pinapod` crate path when re-exporting `PinaPod` through another crate.

<!-- {/podDeriveStructOptions} -->

### Field options

<!-- {=podDeriveFieldOptions} -->

- `skip_accessor` — keep the field in storage and validation, but generate no convenience accessor method.
- `skip_patch` — keep the field in compact storage and validation, but omit it from the generated patch builder. Frameworks use this for metadata such as account discriminators that application code must not overwrite.

<!-- {/podDeriveFieldOptions} -->

Suppressing inherent helpers with `no_inherent` lets the framework define account-aware methods (such as `from_account_info` or `AccountType::SIZE`) with no name collisions while still relying on `PinaPodFixed`, `PinaPodCompact`, and `size_of::<<T as PinaPodFixed>::Zc>()` generically.

## Keep one validation boundary

Split responsibilities cleanly between the framework and PinaPod so bytes are never validated twice:

- **Framework boundary**: account ownership, program ID, account discriminator, signer and writable checks, lamport rent calculations, and Solana account reallocation.
- **PinaPod boundary**: physical compact allocation bounds (`MIN_SIZE..=MAX_SIZE`, `TAIL_ALIGNMENT`), header and tail layout checks, option tags, enum discriminants, UTF-8, and nested element validation.

Mutable loaders must reject non-writable accounts before returning a mutable view, and every borrowed account-data guard must be dropped before any resize or CPI and re-borrowed afterwards.

## Managing compact account resizes

A framework can drive compact updates through `PinaPodPatch<T>` without knowing anything about the schema's fields or tail layout. Because the patch borrows only caller inputs — never account bytes — it stays live across a reallocation:

1. Borrow account data mutably and call `patch.try_update_or_len(data)?`.
   - `Ok(Ok(encoded_len))`: the update fit and committed in a single pass. Drop the borrow and shrink the account to `encoded_len` if required.
   - `Ok(Err(required_len))`: the account must grow first.
2. Drop the account-data borrow and reallocate the account (adjusting rent lamports) to `required_len`.
3. Borrow the resized slice mutably and call `patch.update(resized_data)?`.
4. Drop the borrow.

Pina exposes this complete lifecycle in one builder:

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

## Cross-language client parity

When a framework generates Rust, TypeScript, or Dart clients from an IDL, carry container capacities and prefix widths as structured schema metadata rather than prose. Generated codecs should enforce the exact same wire boundary as PinaPod:

- Reject strings or vectors exceeding their declared capacity `N`.
- Reject length prefixes exceeding remaining buffer bytes.
- Reject invalid UTF-8 in active string bytes.
- Reject option tags or boolean bytes outside `0` and `1`.
- Reject compact allocations outside `MIN_SIZE..=MAX_SIZE` or misaligned to `TAIL_ALIGNMENT`.

Verify cross-language parity with shared golden and malformed byte fixtures covering `None`, `Some(empty)`, multiple unequal tails, exact capacity, one-over-capacity, and `Vec<String<M>, N>` entries of varying logical lengths.
