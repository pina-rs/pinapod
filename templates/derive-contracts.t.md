<!-- {@podCompactFieldGrammar} -->

- `String<N>`
- `Vec<T, N>` when `T` has a fixed representation
- `Option<T>` when `T` has a fixed representation
- `Option<String<N>>`
- `Option<Vec<T, N>>` when `T` has a fixed representation
- `Vec<String<M>, N>`

<!-- {/podCompactFieldGrammar} -->

<!-- {@podPrefixAttributeRejection} -->

The derive rejects `#[pinapod(prefix = u16)]`. Prefix width belongs in the field type, so the declaration shows the exact wire representation and preserves the width through nested fields.

<!-- {/podPrefixAttributeRejection} -->

<!-- {@podInitializeZeroingContract} -->

Initialization zeroes the complete destination before configuration and validates the finished representation once. If configuration or validation fails, it zeroes the destination again, so a rejected initialization leaves canonical zero bytes rather than a partial value.

<!-- {/podInitializeZeroingContract} -->

<!-- {@podContainerRecognitionRule} -->

The derive classifies a field as a dynamic container when it is spelled as an unqualified `String`, `Vec`, or `Option`, a path through the resolved `pinapod` dependency (including `pinapod::pod::`), or a `pina::` re-export. Every other type is treated as a fixed inline type and must implement `ZcField`.

Because recognition matches path segments, avoid naming a local module `pinapod` or `pina` with custom `String`/`Vec`/`Option` types, or reference them via an unambiguous path. A type name alone never grants a built-in mapping: a caller-local `struct i8(bool)` still fails to compile as a schema field.

<!-- {/podContainerRecognitionRule} -->

<!-- {@podDeriveStructOptions} -->

- `compact` — generate a compact layout with a fixed header and packed dynamic tails. Without it, the schema uses a fixed layout of `Type::SIZE` bytes.
- `no_inherent` — suppress inherent schema helper methods so an enclosing framework can expose account-aware methods with the same names while keeping all `PinaPodFixed` / `PinaPodCompact` trait implementations. Structs only.
- `crate = path::to::pinapod` — override the resolved `pinapod` crate path when re-exporting `PinaPod` through another crate.

<!-- {/podDeriveStructOptions} -->

<!-- {@podDeriveFieldOptions} -->

- `skip_accessor` — keep the field in storage and validation, but generate no convenience accessor method.
- `skip_patch` — keep the field in compact storage and validation, but omit it from the generated patch builder. Frameworks use this for metadata such as account discriminators that application code must not overwrite.

<!-- {/podDeriveFieldOptions} -->

<!-- {@podPinaUpdateResizableAccount} -->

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
