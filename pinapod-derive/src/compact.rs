#![allow(
	clippy::match_wildcard_for_single_variants,
	clippy::needless_pass_by_value,
	clippy::similar_names,
	clippy::too_many_lines,
	reason = "the upstream-compatible generator is clearer when its phases mirror the wire layout"
)]

use proc_macro2::TokenStream;
use quote::format_ident;
use quote::quote;

use crate::schema::CompactCodec;
use crate::schema::Schema;
use crate::type_map::FieldKind;
use crate::type_map::TailField;
use crate::type_map::TailPayload;
use crate::type_map::TailPresence;
use crate::type_map::map_to_pod_type;
use crate::type_map::option_inner_type;

/// Generate the compact-layout header, tail views, patch type, and trait
/// impls for one parsed struct schema.
///
/// Selects the descriptor-driven table engine when `#[pinapod(codec = "table")]`
/// is set or when `pinapod-derive`'s `compact-descriptor` feature is enabled
/// (unless overridden by `#[pinapod(codec = "inline")]`). Selection happens at
/// macro-expansion time so consumer crates never receive a feature `#[cfg]`.
pub fn generate(schema: &Schema) -> TokenStream {
	let use_descriptor = match schema.codec {
		Some(CompactCodec::Table) => true,
		Some(CompactCodec::Inline) => false,
		None => cfg!(feature = "compact-descriptor"),
	};

	if use_descriptor {
		generate_descriptor(schema)
	} else {
		generate_specialized(schema)
	}
}

/// Generate the specialized unrolled inline compact codec for one struct schema.
pub fn generate_specialized(schema: &Schema) -> TokenStream {
	let struct_name = &schema.name;
	let vis = &schema.vis;
	let module_name = format_ident!("__pinapod_compact_{}", struct_name);
	let header_name = format_ident!("{}Header", struct_name);
	let ref_name = format_ident!("{}Ref", struct_name);
	let mut_name = format_ident!("{}Mut", struct_name);
	let patch_name = format_ident!("{}Patch", struct_name);
	let (_, ty_generics, _) = schema.generics.split_for_impl();

	let header_ty = quote! { #header_name #ty_generics };

	let header_ts = generate_header(schema, &header_name);
	let trait_impl_ts = generate_trait_impl(schema, &header_ty, &ref_name);
	let ref_ts = generate_ref(schema, &header_ty, &ref_name);
	let mut_ts = generate_mut(schema, &header_ty, &ref_name, &mut_name);
	let patch_ts = generate_patch(schema, &header_ty, &ref_name, &patch_name);
	let diagnose_ts = generate_diagnose(schema, &header_ty);

	let support_ts = generate_support();
	let allow_large_stack = crate::host_allow_large_stack_frames();

	quote! {
		#[doc(hidden)]
		#[allow(dead_code, non_snake_case, unused_imports)]
		#allow_large_stack
		mod #module_name {
			use super::*;

			// The glob above imports the schema module's names, and a glob
			// import loses to these explicit bindings: the bare `Result`,
			// `Option`, `Some`, `None`, `Ok`, `Err`, and primitive names the
			// generated body spells can no longer resolve to a schema-module
			// item. Without them, a schema module defining (or glob-importing)
			// an `Ok`-shaped function rebinds every validation return the
			// generated code spells. The fixed generator states the same
			// immunity with fully qualified spellings; a module-wrapped
			// generator binds the names once instead.
			use ::core::option::Option::{self, None, Some};
			use ::core::result::Result::{self, Err, Ok};
			use ::core::primitive::{bool, isize, str, u8, u16, u32, u64, usize};

			#support_ts
			#header_ts
			#trait_impl_ts
			#ref_ts
			#mut_ts
			#patch_ts
			// Emitted after the views and patch so the layout-walk contract
			// test's region — `validate_layout` up to the next `pub struct` —
			// keeps measuring only the two validation depths.
			#diagnose_ts
		}

		#[allow(unused_imports)]
		#vis use #module_name::{#header_name, #patch_name, #ref_name};
	}
}

/// Generate the attributing counterpart of `validate` for one compact schema.
///
/// The walk uses only the checked helpers — unlike the reader accessors, it
/// runs on bytes that may be invalid, so no validate-before-use license
/// applies. Every rejection carries the field name it was attributed to;
/// allocation-level failures carry the schema's own name. The acceptance
/// contract is pinned by tests: `diagnose` accepts and rejects exactly what
/// `validate` does, with the same error variant.
fn generate_diagnose(schema: &Schema, header_ty: &TokenStream) -> TokenStream {
	let struct_name = &schema.name;
	let (impl_generics, ty_generics, where_clause) = schema.generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let struct_name_literal = struct_name.to_string();

	let inline_probes: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			let name_literal = name.to_string();
			let pod_ty = map_to_pod_type(&f.ty);
			quote! {
				<#pod_ty as pinapod::ZcValidate>::validate_ref(&__hdr.#name)
					.map_err(|error| pinapod::Diagnostic::new(#name_literal, error))?;
			}
		})
		.collect();

	let mut tail_probes: Vec<TokenStream> = Vec::new();

	for f in schema.tail_fields() {
		let fname = &f.name;
		let fname_literal = fname.to_string();

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				// The prefix width is a property of the header field type and
				// the checked decode below; the probe never names it.
				payload: TailPayload::String { max, .. },
			}) => {
				let len_name = format_ident!("__{}_len", fname);
				tail_probes.push(quote! {
					let __len = __pinapod_decode_prefix(&__hdr.#len_name)
						.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;

					if __len > #max {
						return Err(pinapod::Diagnostic::new(
							#fname_literal,
							pinapod::PinaPodError::InvalidLength,
						));
					}

					let __end = __pinapod_checked_add(__tail_offset, __len)
						.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
					let __tail = data
						.get(__tail_offset..__end)
						.ok_or(pinapod::Diagnostic::new(
							#fname_literal,
							pinapod::PinaPodError::BufferTooSmall,
						))?;

					if core::str::from_utf8(__tail).is_err() {
						return Err(pinapod::Diagnostic::new(
							#fname_literal,
							pinapod::PinaPodError::InvalidUtf8,
						));
					}

					__tail_offset = __end;
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, max, .. },
			}) => {
				let len_name = format_ident!("__{}_len", fname);
				let mapped_elem = map_to_pod_type(elem);
				tail_probes.push(quote! {
					let __count = __pinapod_decode_prefix(&__hdr.#len_name)
						.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;

					if __count > #max {
						return Err(pinapod::Diagnostic::new(
							#fname_literal,
							pinapod::PinaPodError::InvalidLength,
						));
					}

					let __elem_size = core::mem::size_of::<#mapped_elem>();
					let __byte_len = __pinapod_checked_mul(__count, __elem_size)
						.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
					let __end = __pinapod_checked_add(__tail_offset, __byte_len)
						.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
					let __tail = data
						.get(__tail_offset..__end)
						.ok_or(pinapod::Diagnostic::new(
							#fname_literal,
							pinapod::PinaPodError::BufferTooSmall,
						))?;

					// SAFETY: `__byte_len` is `__count * __elem_size` and the
					// bounds check above proved it fits `__tail`, so the first
					// `__count` elements lie inside the slice, and `ZcElem`
					// guarantees alignment one and bit-pattern validity.
					let __elems = unsafe {
						core::slice::from_raw_parts(
							__tail.as_ptr() as *const #mapped_elem,
							__count,
						)
					};

					<#mapped_elem as pinapod::ZcValidate>::validate_slice(__elems)
						.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
					__tail_offset = __end;
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { max, pfx },
			}) => {
				let tag_name = format_ident!("__{}_tag", fname);
				tail_probes.push(quote! {
					match __hdr.#tag_name[0] {
						0 => {}
						1 => {
							let __len = __pinapod_read_prefix(data, __tail_offset, #pfx)
								.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;

							if __len > #max {
								return Err(pinapod::Diagnostic::new(
									#fname_literal,
									pinapod::PinaPodError::InvalidLength,
								));
							}

							let __payload_offset = __pinapod_checked_add(__tail_offset, #pfx)
								.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
							let __payload_end = __pinapod_checked_add(__payload_offset, __len)
								.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
							let __payload = data
								.get(__payload_offset..__payload_end)
								.ok_or(pinapod::Diagnostic::new(
									#fname_literal,
									pinapod::PinaPodError::BufferTooSmall,
								))?;

							if core::str::from_utf8(__payload).is_err() {
								return Err(pinapod::Diagnostic::new(
									#fname_literal,
									pinapod::PinaPodError::InvalidUtf8,
								));
							}

							__tail_offset = __payload_end;
						}
						_ => {
							return Err(pinapod::Diagnostic::new(
								#fname_literal,
								pinapod::PinaPodError::InvalidTag,
							));
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, max, pfx },
			}) => {
				let tag_name = format_ident!("__{}_tag", fname);
				let mapped_elem = map_to_pod_type(elem);
				tail_probes.push(quote! {
					match __hdr.#tag_name[0] {
						0 => {}
						1 => {
							let __count = __pinapod_read_prefix(data, __tail_offset, #pfx)
								.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;

							if __count > #max {
								return Err(pinapod::Diagnostic::new(
									#fname_literal,
									pinapod::PinaPodError::InvalidLength,
								));
							}

							let __elem_size = core::mem::size_of::<#mapped_elem>();
							let __payload_offset = __pinapod_checked_add(__tail_offset, #pfx)
								.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
							let __byte_len = __pinapod_checked_mul(__count, __elem_size)
								.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
							let __payload_end = __pinapod_checked_add(__payload_offset, __byte_len)
								.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
							let __payload = data
								.get(__payload_offset..__payload_end)
								.ok_or(pinapod::Diagnostic::new(
									#fname_literal,
									pinapod::PinaPodError::BufferTooSmall,
								))?;

							// SAFETY: same bounds argument as the always-present
							// vector tail above, on the checked end offset.
							let __elems = unsafe {
								core::slice::from_raw_parts(
									__payload.as_ptr() as *const #mapped_elem,
									__count,
								)
							};

							<#mapped_elem as pinapod::ZcValidate>::validate_slice(__elems)
								.map_err(|error| pinapod::Diagnostic::new(#fname_literal, error))?;
							__tail_offset = __payload_end;
						}
						_ => {
							return Err(pinapod::Diagnostic::new(
								#fname_literal,
								pinapod::PinaPodError::InvalidTag,
							));
						}
					}
				});
			}
			_ => unreachable!(),
		}
	}

	quote! {
		impl #impl_generics #struct_name #ty_generics #where_clause_with_bounds {
			/// Validate and attribute: names the first field a reader would
			/// reject, over the same acceptance contract as
			/// [`PinaPodCompact::validate`](pinapod::PinaPodCompact::validate).
			///
			/// The allocation checks are attributed to this schema's own name,
			/// because no field owns them. This walk uses checked arithmetic
			/// throughout — unlike the reader accessors, it deliberately runs
			/// on bytes that may be invalid.
			pub fn diagnose(data: &[u8]) -> Result<(), pinapod::Diagnostic> {
				if let Err(error) =
					<Self as pinapod::PinaPodCompact>::validate_storage_len(data.len())
				{
					return Err(pinapod::Diagnostic::new(#struct_name_literal, error));
				}

				// SAFETY: `validate_storage_len` proved the allocation holds at
				// least the header, and `ZcElem` permits forming the reference
				// before validation.
				let __hdr: &#header_ty = unsafe { &*(data.as_ptr() as *const #header_ty) };

				#( #inline_probes )*

				let mut __tail_offset = core::mem::size_of::<#header_ty>();

				#( #tail_probes )*

				Ok(())
			}
		}
	}
}

fn generate_support() -> TokenStream {
	quote! {
		#[inline(always)]
		fn __pinapod_checked_add(
			left: usize,
			right: usize,
		) -> Result<usize, pinapod::PinaPodError> {
			left.checked_add(right).ok_or(pinapod::PinaPodError::Overflow)
		}

		#[inline(always)]
		fn __pinapod_checked_mul(
			left: usize,
			right: usize,
		) -> Result<usize, pinapod::PinaPodError> {
			left.checked_mul(right).ok_or(pinapod::PinaPodError::Overflow)
		}

		const fn __pinapod_gcd(mut left: usize, mut right: usize) -> usize {
			while right != 0 {
				let remainder = left % right;
				left = right;
				right = remainder;
			}

			left
		}

		#[inline(always)]
		fn __pinapod_prefix_max(width: usize) -> Option<usize> {
			match width {
				1 => Some(u8::MAX as usize),
				2 => Some(u16::MAX as usize),
				4 => usize::try_from(u32::MAX).ok(),
				8 => Some(usize::MAX),
				_ => None,
			}
		}

		#[inline(always)]
		fn __pinapod_check_prefix(
			value: usize,
			width: usize,
		) -> Result<(), pinapod::PinaPodError> {
			match __pinapod_prefix_max(width) {
				Some(max) if value <= max => Ok(()),
				_ => Err(pinapod::PinaPodError::Overflow),
			}
		}

		#[inline(always)]
		fn __pinapod_decode_prefix(bytes: &[u8]) -> Result<usize, pinapod::PinaPodError> {
			let value = match bytes {
				[a] => u64::from(*a),
				[a, b] => u64::from(u16::from_le_bytes([*a, *b])),
				[a, b, c, d] => u64::from(u32::from_le_bytes([*a, *b, *c, *d])),
				[a, b, c, d, e, f, g, h] => {
					u64::from_le_bytes([*a, *b, *c, *d, *e, *f, *g, *h])
				}
				_ => return Err(pinapod::PinaPodError::InvalidLength),
			};

			// A stored length wider than the target usize is an invalid
			// representation, matching the handwritten runtime's
			// `try_decode_len`, not caller-requested arithmetic overflow.
			usize::try_from(value).map_err(|_| pinapod::PinaPodError::InvalidLength)
		}

		#[inline(always)]
		fn __pinapod_read_prefix(
			data: &[u8],
			offset: usize,
			width: usize,
		) -> Result<usize, pinapod::PinaPodError> {
			let end = __pinapod_checked_add(offset, width)?;
			let bytes = data
				.get(offset..end)
				.ok_or(pinapod::PinaPodError::BufferTooSmall)?;
			__pinapod_decode_prefix(bytes)
		}

		#[inline(always)]
		fn __pinapod_write_prefix(
			data: &mut [u8],
			offset: usize,
			width: usize,
			value: usize,
		) -> Result<(), pinapod::PinaPodError> {
			__pinapod_check_prefix(value, width)?;
			let end = __pinapod_checked_add(offset, width)?;
			let destination = data
				.get_mut(offset..end)
				.ok_or(pinapod::PinaPodError::BufferTooSmall)?;
			let bytes = (value as u64).to_le_bytes();
			destination.copy_from_slice(&bytes[..width]);
			Ok(())
		}

	}
}

// ---------------------------------------------------------------------------
// Header generation
// ---------------------------------------------------------------------------
fn generate_header(schema: &Schema, header_name: &syn::Ident) -> TokenStream {
	let generics = &schema.generics;
	let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
	let mut fields = Vec::new();

	let inline_field_names: Vec<&syn::Ident> = schema.inline_fields().map(|f| &f.name).collect();
	let inline_pod_types: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| map_to_pod_type(&f.ty))
		.collect();

	for f in schema.inline_fields() {
		let name = &f.name;
		let vis = &f.vis;
		let pod_ty = map_to_pod_type(&f.ty);
		fields.push(quote! { #vis #name: #pod_ty });
	}

	for f in schema.tail_fields() {
		match &f.kind {
			FieldKind::Tail(tail) => {
				match tail.presence() {
					TailPresence::Always => {
						let len_name = format_ident!("__{}_len", f.name);
						let pfx = tail.payload().pfx();
						fields.push(quote! { #len_name: [u8; #pfx] });
					}
					TailPresence::OptionTag => {
						let tag_name = format_ident!("__{}_tag", f.name);
						fields.push(quote! { #tag_name: [u8; 1] });
					}
				}
			}
			_ => unreachable!(),
		}
	}

	let pod_bounds: Vec<_> = inline_pod_types
		.iter()
		.map(|pod_ty| quote! { #pod_ty: pinapod::ZcElem })
		.collect();
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, pod_bounds.iter());
	let (marker_field, _) = generic_marker_tokens(&schema.generics);

	let align_assert = if schema.generics.params.is_empty() {
		quote! {
			const _: () = assert!(core::mem::align_of::<#header_name>() == 1);
		}
	} else {
		quote! {}
	};

	quote! {
		#[repr(C)]
		pub struct #header_name #generics #where_clause_with_bounds {
			#( #fields, )*
			#marker_field
		}

		#align_assert

		impl #impl_generics Copy for #header_name #ty_generics #where_clause_with_bounds {}

		impl #impl_generics Clone for #header_name #ty_generics #where_clause_with_bounds {
			fn clone(&self) -> Self {
				*self
			}
		}

		impl #impl_generics pinapod::ZcValidate for #header_name #ty_generics #where_clause_with_bounds {
			const TRIVIALLY_VALID: ::core::primitive::bool =
				true #(&& <#inline_pod_types as pinapod::ZcValidate>::TRIVIALLY_VALID)*;

			#[inline(always)]
			fn validate_ref(value: &Self) -> Result<(), pinapod::PinaPodError> {
				if Self::TRIVIALLY_VALID {
					return Ok(());
				}
				#(<#inline_pod_types as pinapod::ZcValidate>::validate_ref(&value.#inline_field_names)?;)*
				Ok(())
			}
		}

		// SAFETY: the header is `#[repr(C)]` and every field is an
		// alignment-one `ZcElem`; length and tag fields are byte arrays.
		unsafe impl #impl_generics pinapod::ZcElem for #header_name #ty_generics #where_clause_with_bounds {}
	}
}

// ---------------------------------------------------------------------------
// Shared validation fragment builders
// ---------------------------------------------------------------------------
fn build_schema_proofs(schema: &Schema) -> Vec<TokenStream> {
	schema
		.tail_fields()
		.map(|field| {
			let source = &field.ty;
			let marker = compact_marker_type(field);
			let capacity_checks = compact_capacity_checks(field);
			quote! {
				let __pinapod_type_check: fn(#source) -> #marker = |value| value;
				let _ = __pinapod_type_check;
				#capacity_checks
			}
		})
		.collect()
}

/// Build the per-field layout and semantic tail validation fragments.
///
/// The tail walks come in two depths, and the two must never drift apart.
/// `validate` / `validate_with_len` / `preflight_lens` run the full semantic
/// walk; `validate_layout` runs only the prefix decode, the capacity check,
/// and the chained bounds that a tail relocation consumes. Both are emitted
/// from the same per-field fragments: `layout_stmts` is exactly the statement
/// list `validate_layout` runs, and `full_stmts` is that same fragment
/// followed by the checks only the full walk adds.
fn build_tail_validation_fragments(
	schema: &Schema,
	capture_old_encoded: bool,
) -> (Vec<TokenStream>, Vec<TokenStream>) {
	build_tail_validation_fragments_inner(schema, capture_old_encoded, false)
}

fn build_tail_validation_fragments_with_offsets(schema: &Schema) -> Vec<TokenStream> {
	build_tail_validation_fragments_inner(schema, true, true).1
}

fn build_tail_validation_fragments_inner(
	schema: &Schema,
	capture_old_encoded: bool,
	capture_old_offset: bool,
) -> (Vec<TokenStream>, Vec<TokenStream>) {
	let mut tail_layout_validations = Vec::new();
	let mut tail_validations = Vec::new();

	for (tail_idx, f) in schema.tail_fields().enumerate() {
		let old_off = format_ident!("__old_off_{}", f.name);
		let old_off_capture = if capture_old_offset && tail_idx > 0 {
			quote! { let #old_off: usize = __tail_offset; }
		} else {
			TokenStream::new()
		};
		let old_size = format_ident!("__old_encoded_{}", f.name);
		let (layout_stmts, full_stmts) = match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { max, pfx },
			}) => {
				let len_name = format_ident!("__{}_len", f.name);
				let decode_len = if *pfx <= 2 {
					read_len_expr(&len_name, *pfx)
				} else {
					quote! { __pinapod_decode_prefix(&__hdr.#len_name)? }
				};
				let tail_end =
					bounded_tail_end_expr(quote! { __tail_offset }, quote! { #len_name }, *pfx);
				let layout_stmts = quote! {
					let #len_name = #decode_len;

					if #len_name > #max {
						return Err(pinapod::PinaPodError::InvalidLength);
					}

					let __tail_end = #tail_end;
					if __tail_end > data.len() {
						return Err(pinapod::PinaPodError::BufferTooSmall);
					}
					__tail_offset = __tail_end;
				};
				let capture = if capture_old_encoded {
					quote! { let #old_size: usize = #len_name; }
				} else {
					TokenStream::new()
				};
				let full_stmts = quote! {
					let __tail_start = __tail_offset;
					#layout_stmts

					// SAFETY: `__tail_start <= __tail_end <= data.len()` and
					// `__tail_end - __tail_start == #len_name` was proved above.
					let __tail = unsafe {
						core::slice::from_raw_parts(data.as_ptr().add(__tail_start), #len_name)
					};
					pinapod::traits::validate_from_utf8_max::<#max>(__tail)?;
					#capture
				};
				(layout_stmts, full_stmts)
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, max, pfx },
			}) => {
				let len_name = format_ident!("__{}_len", f.name);
				let decode_len = if *pfx <= 2 {
					read_len_expr(&len_name, *pfx)
				} else {
					quote! { __pinapod_decode_prefix(&__hdr.#len_name)? }
				};
				let mapped_elem = map_to_pod_type(elem);
				let byte_len = bounded_byte_len_expr(quote! { #len_name }, &mapped_elem, *pfx);
				let tail_end =
					bounded_tail_end_expr(quote! { __tail_offset }, quote! { __byte_len }, *pfx);
				let layout_stmts = quote! {
					let #len_name = #decode_len;

					if #len_name > #max {
						return Err(pinapod::PinaPodError::InvalidLength);
					}

					let __elem_size = core::mem::size_of::<#mapped_elem>();
					let __byte_len = #byte_len;
					let __tail_end = #tail_end;
					if __tail_end > data.len() {
						return Err(pinapod::PinaPodError::BufferTooSmall);
					}
					__tail_offset = __tail_end;
				};
				let capture = if capture_old_encoded {
					quote! { let #old_size: usize = __byte_len; }
				} else {
					TokenStream::new()
				};
				let full_stmts = quote! {
					let __tail_start = __tail_offset;
					#layout_stmts
					if !<#mapped_elem as pinapod::ZcValidate>::TRIVIALLY_VALID {
						// SAFETY: `__byte_len` is `#len_name * __elem_size`, which
						// the bounds check above proved fits `data[__tail_start..__tail_end]`,
						// and `ZcElem` guarantees alignment one and bit-pattern validity.
						let __elems = unsafe {
							core::slice::from_raw_parts(
								data.as_ptr().add(__tail_start) as *const #mapped_elem,
								#len_name,
							)
						};
						<#mapped_elem as pinapod::ZcValidate>::validate_slice(__elems)?;
					}
					#capture
				};
				(layout_stmts, full_stmts)
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { max, pfx },
			}) => {
				let tag_name = format_ident!("__{}_tag", f.name);
				let read_len =
					bounded_read_prefix_stmt(quote! { __tail_offset }, quote! { __byte_len }, *pfx);
				let payload_offset =
					bounded_tail_end_expr(quote! { __tail_offset }, quote! { #pfx }, *pfx);
				let payload_end =
					bounded_tail_end_expr(quote! { __payload_offset }, quote! { __byte_len }, *pfx);
				let bounds = quote! {
					#read_len

					if __byte_len > #max {
						return Err(pinapod::PinaPodError::InvalidLength);
					}

					let __payload_offset = #payload_offset;
					let __payload_end = #payload_end;
					if __payload_end > data.len() {
						return Err(pinapod::PinaPodError::BufferTooSmall);
					}
					__tail_offset = __payload_end;
				};
				let semantic = quote! {
					// SAFETY: `__payload_offset + __byte_len == __payload_end <= data.len()`.
					let __payload = unsafe {
						core::slice::from_raw_parts(data.as_ptr().add(__payload_offset), __byte_len)
					};
					pinapod::traits::validate_from_utf8_max::<#max>(__payload)?;
				};
				let layout_match = quote! {
					match __hdr.#tag_name[0] {
						0 => {}
						1 => {
							#bounds
						}
						_ => return Err(pinapod::PinaPodError::InvalidTag),
					}
				};
				let full_match = if capture_old_encoded {
					quote! {
						let #old_size: usize = match __hdr.#tag_name[0] {
							0 => 0,
							1 => {
								let __prev_offset = __tail_offset;
								#bounds
								#semantic
								__tail_offset - __prev_offset
							}
							_ => return Err(pinapod::PinaPodError::InvalidTag),
						};
					}
				} else {
					quote! {
						match __hdr.#tag_name[0] {
							0 => {}
							1 => {
								#bounds
								#semantic
							}
							_ => return Err(pinapod::PinaPodError::InvalidTag),
						}
					}
				};
				(layout_match, full_match)
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, max, pfx },
			}) => {
				let tag_name = format_ident!("__{}_tag", f.name);
				let mapped_elem = map_to_pod_type(elem);
				let read_count =
					bounded_read_prefix_stmt(quote! { __tail_offset }, quote! { __count }, *pfx);
				let payload_offset =
					bounded_tail_end_expr(quote! { __tail_offset }, quote! { #pfx }, *pfx);
				let payload_end =
					bounded_tail_end_expr(quote! { __payload_offset }, quote! { __byte_len }, *pfx);
				let byte_len = bounded_byte_len_expr(quote! { __count }, &mapped_elem, *pfx);
				let bounds = quote! {
					#read_count

					if __count > #max {
						return Err(pinapod::PinaPodError::InvalidLength);
					}

					let __elem_size = core::mem::size_of::<#mapped_elem>();
					let __payload_offset = #payload_offset;
					let __byte_len = #byte_len;
					let __payload_end = #payload_end;
					if __payload_end > data.len() {
						return Err(pinapod::PinaPodError::BufferTooSmall);
					}
					__tail_offset = __payload_end;
				};
				let semantic = quote! {
					if !<#mapped_elem as pinapod::ZcValidate>::TRIVIALLY_VALID {
						// SAFETY: `__byte_len` is `__count * __elem_size`, which
						// the bounds check above proved fits `data[__payload_offset..__payload_end]`,
						// and `ZcElem` guarantees alignment one and bit-pattern validity.
						let __elems = unsafe {
							core::slice::from_raw_parts(
								data.as_ptr().add(__payload_offset) as *const #mapped_elem,
								__count,
							)
						};
						<#mapped_elem as pinapod::ZcValidate>::validate_slice(__elems)?;
					}
				};
				let layout_match = quote! {
					match __hdr.#tag_name[0] {
						0 => {}
						1 => {
							#bounds
						}
						_ => return Err(pinapod::PinaPodError::InvalidTag),
					}
				};
				let full_match = if capture_old_encoded {
					quote! {
						let #old_size: usize = match __hdr.#tag_name[0] {
							0 => 0,
							1 => {
								let __prev_offset = __tail_offset;
								#bounds
								#semantic
								__tail_offset - __prev_offset
							}
							_ => return Err(pinapod::PinaPodError::InvalidTag),
						};
					}
				} else {
					quote! {
						match __hdr.#tag_name[0] {
							0 => {}
							1 => {
								#bounds
								#semantic
							}
							_ => return Err(pinapod::PinaPodError::InvalidTag),
						}
					}
				};
				(layout_match, full_match)
			}
			_ => unreachable!(),
		};

		tail_layout_validations.push(layout_stmts);
		tail_validations.push(quote! {
			#old_off_capture
			#full_stmts
		});
	}

	(tail_layout_validations, tail_validations)
}

// ---------------------------------------------------------------------------
// PinaPodCompact trait impl
// ---------------------------------------------------------------------------
fn generate_trait_impl(
	schema: &Schema,
	header_ty: &TokenStream,
	ref_name: &syn::Ident,
) -> TokenStream {
	let struct_name = &schema.name;
	let (impl_generics, ty_generics, where_clause) = schema.generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let max_size = compact_max_size(schema, header_ty);
	let tail_alignment = compact_tail_alignment(schema);
	let elided_lifetime: syn::Lifetime = syn::parse_quote!('_);
	let ref_elided_ty = type_with_leading_lifetime(ref_name, &schema.generics, &elided_lifetime);
	let schema_proofs = build_schema_proofs(schema);
	let (tail_layout_validations, _) = build_tail_validation_fragments(schema, false);

	quote! {
		impl #impl_generics pinapod::PinaPod for #struct_name #ty_generics #where_clause_with_bounds {}

		unsafe impl #impl_generics pinapod::PinaPodCompact for #struct_name #ty_generics #where_clause_with_bounds {
			type Header = #header_ty;
			const MIN_SIZE: usize = core::mem::size_of::<#header_ty>();
			const MAX_SIZE: usize = #max_size;
			const TAIL_ALIGNMENT: usize = #tail_alignment;
			const HEADER_SIZE: usize = core::mem::size_of::<#header_ty>();

			#[inline]
			fn validate(data: &[u8]) -> Result<(), pinapod::PinaPodError> {
				#( #schema_proofs )*
				<#ref_elided_ty as __PinaPodRefInternal>::validate_with_len(data).map(|_| ())
			}

			// Only the preconditions a tail relocation consumes: the
			// allocation, the header's prefixes and tags, and the chained tail
			// bounds. No element walk, no UTF-8, and no header field check
			// beyond what those bounds read. Emitted from the same per-field
			// fragments as `validate`, so the two walks cannot disagree about
			// a bound.
			//
			// The `schema_proofs` are deliberately not repeated here: they are
			// compile-time schema assertions, and the sibling `validate` in
			// this same impl block carries them, so repeating them would only
			// duplicate the diagnostic for a schema that cannot compile at all.
			#[inline]
			fn validate_layout(data: &[u8]) -> Result<(), pinapod::PinaPodError> {
				// `MIN_SIZE` equals `HEADER_SIZE`, so this also proves the
				// header cast below is in bounds.
				Self::validate_storage_len(data.len())?;
				let __hdr = unsafe { &*(data.as_ptr() as *const #header_ty) };
				let mut __tail_offset = core::mem::size_of::<#header_ty>();
				#( #tail_layout_validations )*
				Ok(())
			}
		}
	}
}

// ---------------------------------------------------------------------------
// Ref generation
// ---------------------------------------------------------------------------
fn generate_ref(schema: &Schema, header_ty: &TokenStream, ref_name: &syn::Ident) -> TokenStream {
	let struct_name = &schema.name;
	let (_, struct_ty_generics, where_clause) = schema.generics.split_for_impl();
	let data_lifetime = fresh_lifetime(&schema.generics, "__pinapod_data");
	let ref_generics = generics_with_lifetime(&schema.generics, &data_lifetime);
	let (ref_impl_generics, ref_ty_generics, _) = ref_generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let (marker_field, marker_init) = generic_marker_tokens(&schema.generics);

	let tail_fields: Vec<_> = schema.tail_fields().collect();
	// The view exposes shared pod borrows through byte casts. Model them so
	// auto traits and lifetimes follow both the header and vector elements,
	// which have no typed storage in the header itself.
	let tail_pod_types: Vec<_> = tail_fields
		.iter()
		.filter_map(|field| {
			match &field.kind {
				FieldKind::Tail(TailField::Segment {
					payload: TailPayload::Vec { elem, .. },
					..
				}) => Some(map_to_pod_type(elem)),
				_ => None,
			}
		})
		.collect();
	let (_, tail_validations) = build_tail_validation_fragments(schema, false);
	let mut accessors = Vec::new();

	// Companion surface: materialization into the declared struct plus the
	// value traits over active content. Materialization reads inline fields
	// through the header and tail fields through the accessors, so a view
	// materializes exactly what it exposes.
	let mut to_native_inits: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			let ty = &f.ty;
			quote! { #name: <#ty as pinapod::FromZc>::from_zc(&self.header().#name)?, }
		})
		.collect();

	let mut eq_checks: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			quote! { self.header().#name == other.header().#name }
		})
		.collect();

	let mut hash_stmts: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			quote! { self.header().#name.hash(state); }
		})
		.collect();

	let mut debug_fields: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			quote! { .field(stringify!(#name), &self.header().#name) }
		})
		.collect();

	for f in schema.tail_fields() {
		let fname = &f.name;
		let declared = &f.ty;

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { .. },
			}) => {
				to_native_inits.push(quote! {
					#fname: {
						let mut value = <#declared as ::core::default::Default>::default();
						value.try_set(self.#fname())?;
						value
					},
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { .. },
			}) => {
				to_native_inits.push(quote! {
					#fname: {
						let mut value = <#declared as ::core::default::Default>::default();
						value.try_set_from_slice(self.#fname())?;
						value
					},
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { .. },
			}) => {
				let inner = option_inner_type(declared);
				to_native_inits.push(quote! {
					#fname: match self.#fname() {
						Some(value) => {
							let mut field = <#inner as ::core::default::Default>::default();
							field.try_set(value)?;
							Some(field)
						}
						None => None,
					},
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { .. },
			}) => {
				let inner = option_inner_type(declared);
				to_native_inits.push(quote! {
					#fname: match self.#fname() {
						Some(value) => {
							let mut field = <#inner as ::core::default::Default>::default();
							field.try_set_from_slice(value)?;
							Some(field)
						}
						None => None,
					},
				});
			}
			_ => unreachable!(),
		}

		eq_checks.push(quote! { self.#fname() == other.#fname() });
		hash_stmts.push(quote! { self.#fname().hash(state); });
		debug_fields.push(quote! { .field(stringify!(#fname), &self.#fname()) });
	}

	// Where clauses for the conditional impls: the layout bounds every impl
	// needs, plus the trait bound each one adds on the stored pods. The
	// module-level helper is shadowed by the local binding above, so the
	// composition is stated here once.
	let compose_where = |extra: Vec<TokenStream>| -> TokenStream {
		let mut predicates = match where_clause {
			Some(existing) => {
				existing
					.predicates
					.iter()
					.map(|predicate| quote! { #predicate })
					.collect::<Vec<_>>()
			}
			None => Vec::new(),
		};

		predicates.extend(bounds.iter().cloned());
		predicates.extend(extra);

		if predicates.is_empty() {
			return quote! {};
		}

		quote! { where #(#predicates,)* }
	};

	let inline_pods: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| map_to_pod_type(&f.ty))
		.collect();

	let tail_elem_pods: Vec<TokenStream> = schema
		.tail_fields()
		.filter_map(|f| {
			match &f.kind {
				FieldKind::Tail(TailField::Segment {
					payload: TailPayload::Vec { elem, .. },
					..
				}) => Some(map_to_pod_type(elem)),
				_ => None,
			}
		})
		.collect();

	let value_bound = |trait_path: TokenStream| -> Vec<TokenStream> {
		inline_pods
			.iter()
			.chain(tail_elem_pods.iter())
			.map(|pod| quote! { #pod: #trait_path })
			.collect()
	};

	let ref_partial_eq_where = compose_where(value_bound(quote! { ::core::cmp::PartialEq }));
	let ref_eq_where = compose_where(value_bound(quote! { ::core::cmp::Eq }));
	let ref_hash_where = compose_where(value_bound(quote! { ::core::hash::Hash }));
	let ref_debug_where = compose_where(value_bound(quote! { ::core::fmt::Debug }));
	let ref_to_native_where = compose_where(
		schema
			.inline_fields()
			.map(|f| {
				let ty = &f.ty;
				quote! { #ty: pinapod::FromZc }
			})
			.collect(),
	);
	let struct_name_literal = struct_name.to_string();
	let to_native_inits = to_native_inits;
	let eq_checks = eq_checks;
	let hash_stmts = hash_stmts;
	let debug_fields = debug_fields;

	for (i, f) in tail_fields.iter().enumerate() {
		let fname = &f.name;
		let offset_computation = compute_offset_tokens(header_ty, &tail_fields, i);

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { pfx, .. },
			}) => {
				let len_name = format_ident!("__{}_len", fname);
				let read_len = read_len_expr(&len_name, *pfx);
				accessors.push(quote! {
					/// The active string bytes of this tail field.
					#[inline]
					pub fn #fname(&self) -> &#data_lifetime str {
						let __hdr = self.header();
						let __byte_len = #read_len;
						#offset_computation
						unsafe {
							let __ptr = self.data.as_ptr().add(__offset);
							let __slice = core::slice::from_raw_parts(__ptr, __byte_len);
							core::str::from_utf8_unchecked(__slice)
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, pfx, .. },
			}) => {
				let len_name = format_ident!("__{}_len", fname);
				let read_len = read_len_expr(&len_name, *pfx);
				let mapped_elem = map_to_pod_type(elem);
				accessors.push(quote! {
					/// The active elements of this tail field.
					#[inline]
					pub fn #fname(&self) -> &#data_lifetime [#mapped_elem] {
						let __hdr = self.header();
						let __count = #read_len;
						#offset_computation
						unsafe {
							let __ptr = self.data.as_ptr().add(__offset) as *const #mapped_elem;
							core::slice::from_raw_parts(__ptr, __count)
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { pfx, .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", fname);
				let read_len = read_self_data_len_expr(quote! { __offset }, *pfx);
				accessors.push(quote! {
					/// The active string bytes, or `None` when the option tag is
					/// absent.
					#[inline]
					pub fn #fname(&self) -> Option<&#data_lifetime str> {
						let __hdr = self.header();
						if __hdr.#tag_name[0] == 0 {
							return None;
						}

						#offset_computation
						let __byte_len = #read_len;
						let __payload_offset = __offset + #pfx;
						unsafe {
							let __ptr = self.data.as_ptr().add(__payload_offset);
							let __slice = core::slice::from_raw_parts(__ptr, __byte_len);
							Some(core::str::from_utf8_unchecked(__slice))
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, pfx, .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", fname);
				let read_len = read_self_data_len_expr(quote! { __offset }, *pfx);
				let mapped_elem = map_to_pod_type(elem);
				accessors.push(quote! {
					/// The active elements, or `None` when the option tag is
					/// absent.
					#[inline]
					pub fn #fname(&self) -> Option<&#data_lifetime [#mapped_elem]> {
						let __hdr = self.header();
						if __hdr.#tag_name[0] == 0 {
							return None;
						}

						#offset_computation
						let __count = #read_len;
						let __payload_offset = __offset + #pfx;
						unsafe {
							let __ptr = self.data.as_ptr().add(__payload_offset) as *const #mapped_elem;
							Some(core::slice::from_raw_parts(__ptr, __count))
						}
					}
				});
			}
			_ => unreachable!(),
		}
	}

	quote! {
		pub struct #ref_name #ref_generics #where_clause_with_bounds {
			data: &#data_lifetime [u8],
			encoded_len: usize,
			__pinapod_borrow_marker: core::marker::PhantomData<
				&#data_lifetime (#header_ty, #(#tail_pod_types,)*)
			>,
			#marker_field
		}

		impl #ref_impl_generics core::ops::Deref for #ref_name #ref_ty_generics #where_clause_with_bounds {
			type Target = #header_ty;
			#[inline(always)]
			fn deref(&self) -> &#header_ty {
				self.header()
			}
		}

		trait __PinaPodRefInternal {
			fn validate_with_len(data: &[u8]) -> Result<usize, pinapod::PinaPodError>;
		}

		impl #ref_impl_generics __PinaPodRefInternal for #ref_name #ref_ty_generics #where_clause_with_bounds {
			#[inline]
			fn validate_with_len(data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				// `MIN_SIZE` equals `HEADER_SIZE`, so this also proves the
				// header cast below is in bounds.
				<#struct_name #struct_ty_generics as pinapod::PinaPodCompact>::validate_storage_len(
					data.len(),
				)?;
				let __hdr = unsafe { &*(data.as_ptr() as *const #header_ty) };
				<#header_ty as pinapod::ZcValidate>::validate_ref(__hdr)?;
				let mut __tail_offset = core::mem::size_of::<#header_ty>();
				#( #tail_validations )*
				Ok(__tail_offset)
			}
		}

		impl #ref_impl_generics #ref_name #ref_ty_generics #where_clause_with_bounds {
			/// Validate `data` and return a read-only view over it.
			#[inline]
			pub fn new(data: &#data_lifetime [u8]) -> Result<Self, pinapod::PinaPodError> {
				let encoded_len = <Self as __PinaPodRefInternal>::validate_with_len(data)?;
				Ok(Self {
					data,
					encoded_len,
					__pinapod_borrow_marker: core::marker::PhantomData,
					#marker_init
				})
			}

			#[inline(always)]
			fn header(&self) -> &#data_lifetime #header_ty {
				unsafe { &*(self.data.as_ptr() as *const #header_ty) }
			}

			/// The encoded length of the active value, excluding spare capacity.
			#[inline(always)]
			pub fn encoded_len(&self) -> usize {
				self.encoded_len
			}

			/// The physical allocation length the view was built from.
			#[inline(always)]
			pub fn storage_len(&self) -> usize {
				self.data.len()
			}

			/// The bytes a compact update may still claim without a resize.
			#[inline(always)]
			pub fn spare_capacity(&self) -> usize {
				// Plain subtraction: `new` validated the same bytes, which
				// proves the encoded length is at most the slice length. A
				// constructor that skips validation would turn this into a
				// panic, and there is none: the fields are private and `new`
				// is the only constructor.
				self.data.len() - self.encoded_len
			}

			#( #accessors )*
		}

		// Materialization carries its own impl block because it adds the
		// `FromZc` bounds on inline fields, which the layout impls above do
		// not carry; a generic inline field without the bound keeps compiling
		// and simply has no `to_native`.
		impl #ref_impl_generics #ref_name #ref_ty_generics #ref_to_native_where {
			/// Materialize the declared schema type from this view.
			///
			/// The result is a fully owned, self-contained value: snapshots,
			/// logging, tests, and off-chain decoding all want a shape a
			/// borrowed view cannot serve. The value copies the active tail
			/// content into the declared containers, so it never borrows the
			/// account bytes.
			#[inline]
			pub fn to_native(
				&self,
			) -> Result<#struct_name #struct_ty_generics, pinapod::PinaPodError> {
				Ok(#struct_name {
					#( #to_native_inits )*
				})
			}
		}

		// The value traits compare, hash, and print *active* content: two
		// views over equal encodings are equal regardless of spare capacity,
		// and a Debug render never discloses vacated bytes.
		impl #ref_impl_generics ::core::cmp::PartialEq for #ref_name #ref_ty_generics #ref_partial_eq_where {
			fn eq(&self, other: &Self) -> bool {
				true
				#(&& #eq_checks)*
			}
		}

		impl #ref_impl_generics ::core::cmp::Eq for #ref_name #ref_ty_generics #ref_eq_where {}

		impl #ref_impl_generics ::core::hash::Hash for #ref_name #ref_ty_generics #ref_hash_where {
			fn hash<__State: ::core::hash::Hasher>(&self, state: &mut __State) {
				#( #hash_stmts )*
			}
		}

		impl #ref_impl_generics ::core::fmt::Debug for #ref_name #ref_ty_generics #ref_debug_where {
			fn fmt(&self, formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
				formatter
					.debug_struct(#struct_name_literal)
					#( #debug_fields )*
					.finish()
			}
		}
	}
}

// ---------------------------------------------------------------------------
// Mut generation
// ---------------------------------------------------------------------------
fn generate_mut(
	schema: &Schema,
	header_ty: &TokenStream,
	ref_name: &syn::Ident,
	mut_name: &syn::Ident,
) -> TokenStream {
	let (_, _, where_clause) = schema.generics.split_for_impl();
	let data_lifetime = fresh_lifetime(&schema.generics, "__pinapod_data");
	let mut_generics = generics_with_lifetime(&schema.generics, &data_lifetime);
	let (mut_impl_generics, mut_ty_generics, _) = mut_generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let elided_lifetime: syn::Lifetime = syn::parse_quote!('_);
	let ref_elided_ty = type_with_leading_lifetime(ref_name, &schema.generics, &elided_lifetime);
	let (marker_field, marker_init) = generic_marker_tokens(&schema.generics);

	let tail_fields: Vec<_> = schema.tail_fields().collect();
	let inline_mut_accessors: Vec<_> = schema
		.inline_fields()
		.map(|field| {
			let name = &field.name;
			let method = format_ident!("{}_mut", name);
			let pod_ty = map_to_pod_type(&field.ty);
			quote! {
				/// Mutably borrow this inline field's stored value.
				#[inline]
				pub fn #method(&mut self) -> &mut #pod_ty {
					&mut self.header_mut().#name
				}
			}
		})
		.collect();

	// Edit descriptor fields.
	let mut edit_fields = Vec::new();

	for f in &tail_fields {
		let edit_name = format_ident!("__{}_edit", f.name);

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				payload: TailPayload::String { .. } | TailPayload::Vec { .. },
				..
			}) => {
				edit_fields.push(quote! { #edit_name: Option<(*const u8, usize)> });
			}
			_ => unreachable!(),
		}
	}

	let edit_inits: Vec<_> = tail_fields
		.iter()
		.map(|f| {
			let edit_name = format_ident!("__{}_edit", f.name);
			quote! { #edit_name: None }
		})
		.collect();

	// Setter methods.
	let mut setters = Vec::new();

	for f in &tail_fields {
		let fname = &f.name;
		let setter_name = format_ident!("set_{}", fname);
		let edit_name = format_ident!("__{}_edit", fname);

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { max, pfx },
			}) => {
				setters.push(quote! {
					/// Stage a replacement string for this tail field.
					#[inline]
                    pub fn #setter_name(&mut self, value: &#data_lifetime str) -> Result<(), pinapod::PinaPodError> {
						if value.len() > #max || __pinapod_check_prefix(value.len(), #pfx).is_err() {
							return Err(pinapod::PinaPodError::Overflow);
						}

						self.#edit_name = Some((value.as_ptr(), value.len()));
						Ok(())
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, max, pfx },
			}) => {
				let mapped_elem = map_to_pod_type(elem);
				setters.push(quote! {
                    #[inline]
                    pub fn #setter_name(&mut self, value: &#data_lifetime [#mapped_elem]) -> Result<(), pinapod::PinaPodError> {
                        if value.len() > #max || __pinapod_check_prefix(value.len(), #pfx).is_err() {
                            return Err(pinapod::PinaPodError::Overflow);
                        }

                        // Through `validate_slice` rather than a local loop, so a
                        // trivially valid element removes the walk here exactly as
                        // it does in the runtime's array and patch paths.
                        <#mapped_elem as pinapod::ZcValidate>::validate_slice(value)?;
                        self.#edit_name = Some((
                            value.as_ptr() as *const u8,
                            value.len(),
                        ));
                        Ok(())
                    }
                });
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { max, pfx },
			}) => {
				setters.push(quote! {
					/// Stage a present string or clear the option; `None` removes
					/// the tail on commit.
					#[inline]
                    pub fn #setter_name(&mut self, value: Option<&#data_lifetime str>) -> Result<(), pinapod::PinaPodError> {
						if let Some(value) = value {
							if value.len() > #max || __pinapod_check_prefix(value.len(), #pfx).is_err() {
								return Err(pinapod::PinaPodError::Overflow);
							}

							self.#edit_name = Some((value.as_ptr(), value.len()));
						} else {
							self.#edit_name = Some((core::ptr::null(), 0));
						}

						Ok(())
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, max, pfx },
			}) => {
				let mapped_elem = map_to_pod_type(elem);
				setters.push(quote! {
                    #[inline]
                    pub fn #setter_name(&mut self, value: Option<&#data_lifetime [#mapped_elem]>) -> Result<(), pinapod::PinaPodError> {
                        if let Some(value) = value {
                            if value.len() > #max || __pinapod_check_prefix(value.len(), #pfx).is_err() {
                                return Err(pinapod::PinaPodError::Overflow);
                            }

                            // Through `validate_slice` rather than a local loop, so a
                            // trivially valid element removes the walk here exactly as
                            // it does in the runtime's array and patch paths.
                            <#mapped_elem as pinapod::ZcValidate>::validate_slice(value)?;
                            self.#edit_name = Some((
                                value.as_ptr() as *const u8,
                                value.len(),
                            ));
                        } else {
                            self.#edit_name = Some((core::ptr::null(), 0));
                        }

                        Ok(())
                    }
                });
			}
			_ => unreachable!(),
		}
	}

	// `try_projected_size` is the read-only half of commit preflight. Keeping
	// it private lets the staged writer disappear when the atomic Patch API
	// replaces it without making layout-planning internals public.
	let mut projected_steps = Vec::new();

	for (i, f) in tail_fields.iter().enumerate() {
		let edit_name = format_ident!("__{}_edit", f.name);
		let len_name = format_ident!("__{}_len", f.name);
		let offset_computation = compute_offset_tokens(header_ty, &tail_fields, i);

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { pfx, .. },
			}) => {
				let read_len = read_len_expr(&len_name, *pfx);
				projected_steps.push(quote! {
					if let Some((_, __new_len)) = self.#edit_name {
						let __hdr = self.header();
						let __old_len = #read_len;
						__total = __total
							.checked_sub(__old_len)
							.ok_or(pinapod::PinaPodError::Overflow)?;
						__total = __pinapod_checked_add(__total, __new_len)?;
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, pfx, .. },
			}) => {
				let read_len = read_len_expr(&len_name, *pfx);
				let mapped_elem = map_to_pod_type(elem);
				projected_steps.push(quote! {
					if let Some((_, __new_count)) = self.#edit_name {
						let __hdr = self.header();
						let __old_count = #read_len;
						let __old_len = __pinapod_checked_mul(
							__old_count,
							core::mem::size_of::<#mapped_elem>(),
						)?;
						let __new_len = __pinapod_checked_mul(
							__new_count,
							core::mem::size_of::<#mapped_elem>(),
						)?;
						__total = __total
							.checked_sub(__old_len)
							.ok_or(pinapod::PinaPodError::Overflow)?;
						__total = __pinapod_checked_add(__total, __new_len)?;
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { pfx, .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", f.name);
				let old_size = old_option_string_size_expr(&tag_name, *pfx, quote! { __offset });
				projected_steps.push(quote! {
					if let Some((__ptr, __byte_len)) = self.#edit_name {
						let __hdr = self.header();
						#offset_computation
						let __old_len = #old_size;
						let __new_len = if __ptr.is_null() {
							0
						} else {
							__pinapod_checked_add(#pfx, __byte_len)?
						};

						__total = __total
							.checked_sub(__old_len)
							.ok_or(pinapod::PinaPodError::Overflow)?;
						__total = __pinapod_checked_add(__total, __new_len)?;
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, pfx, .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", f.name);
				let mapped_elem = map_to_pod_type(elem);
				let old_size =
					old_option_vec_size_expr(&tag_name, *pfx, quote! { __offset }, &mapped_elem);
				projected_steps.push(quote! {
					if let Some((__ptr, __count)) = self.#edit_name {
						let __hdr = self.header();
						#offset_computation
						let __old_len = #old_size;
						let __new_len = if __ptr.is_null() {
							0
						} else {
							__pinapod_checked_add(
								#pfx,
								__pinapod_checked_mul(
									__count,
									core::mem::size_of::<#mapped_elem>(),
								)?,
							)?
						};

						__total = __total
							.checked_sub(__old_len)
							.ok_or(pinapod::PinaPodError::Overflow)?;
						__total = __pinapod_checked_add(__total, __new_len)?;
					}
				});
			}
			_ => unreachable!(),
		}
	}

	// commit()
	let commit_body = generate_commit_body(schema, header_ty, &tail_fields);

	quote! {
		struct #mut_name #mut_generics #where_clause_with_bounds {
			data: &#data_lifetime mut [u8],
			total_len: usize,
			#( #edit_fields, )*
			#marker_field
		}

		impl #mut_impl_generics core::ops::Deref for #mut_name #mut_ty_generics #where_clause_with_bounds {
			type Target = #header_ty;
			#[inline(always)]
			fn deref(&self) -> &#header_ty {
				self.header()
			}
		}

		impl #mut_impl_generics #mut_name #mut_ty_generics #where_clause_with_bounds {
			/// Validate `data` and return a staged writer over it.
			#[inline]
			pub fn new(data: &#data_lifetime mut [u8]) -> Result<Self, pinapod::PinaPodError> {
				let total_len = <#ref_elided_ty as __PinaPodRefInternal>::validate_with_len(data)?;
				Ok(Self {
					data,
					total_len,
					#( #edit_inits, )*
					#marker_init
				})
			}

			/// # Safety
			/// Caller must ensure `data` is at least `HEADER_SIZE` bytes,
			/// contains a valid compact header, and `total_len` equals the
			/// validated encoded length of `data` (`<= data.len()`).
			#[inline(always)]
			unsafe fn new_unchecked_with_len(
				data: &#data_lifetime mut [u8],
				total_len: usize,
			) -> Self {
				Self {
					data,
					total_len,
					#( #edit_inits, )*
					#marker_init
				}
			}

			#[inline(always)]
			fn header(&self) -> &#header_ty {
				unsafe { &*(self.data.as_ptr() as *const #header_ty) }
			}

			#[inline(always)]
			fn header_mut(&mut self) -> &mut #header_ty {
				unsafe { &mut *(self.data.as_mut_ptr() as *mut #header_ty) }
			}

			#( #inline_mut_accessors )*

			#( #setters )*

			#[inline]
			fn try_projected_size(&self) -> Result<usize, pinapod::PinaPodError> {
				let mut __total = self.total_len;
				#( #projected_steps )*
				Ok(__total)
			}

			/// The allocation size the staged edits need, saturating instead of
			/// reporting an error.
			#[inline]
			pub fn projected_size(&self) -> usize {
				self.try_projected_size().unwrap_or(usize::MAX)
			}

			#commit_body
		}
	}
}

fn generate_patch(
	schema: &Schema,
	header_ty: &TokenStream,
	ref_name: &syn::Ident,
	patch_name: &syn::Ident,
) -> TokenStream {
	let struct_name = &schema.name;
	let patch_lifetime = fresh_lifetime(&schema.generics, "__pinapod_patch");
	let call_lifetime = fresh_lifetime(&schema.generics, "__pinapod_call");
	let write_offset_ident = fresh_ident(&schema.generics, "__pinapod_write_offset");
	let patch_generics = generics_with_lifetime(&schema.generics, &patch_lifetime);
	let (patch_impl_generics, patch_ty_generics, patch_where_clause) =
		patch_generics.split_for_impl();
	let (impl_generics, ty_generics, where_clause) = schema.generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let patch_where_clause_with_bounds =
		where_clause_with_bounds(patch_where_clause, bounds.iter());
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let patch_call_ty = type_with_leading_lifetime(patch_name, &schema.generics, &call_lifetime);
	let ref_call_ty = type_with_leading_lifetime(ref_name, &schema.generics, &call_lifetime);
	let elided_lifetime: syn::Lifetime = syn::parse_quote!('_);
	let patch_elided_ty =
		type_with_leading_lifetime(patch_name, &schema.generics, &elided_lifetime);
	let (marker_field, marker_init) = generic_marker_tokens(&schema.generics);

	let tail_fields: Vec<_> = schema.tail_fields().collect();
	let mut fields = Vec::new();
	let mut field_inits = Vec::new();
	let mut builders = Vec::new();
	let mut input_validations = Vec::new();
	let (_, preflight_tail_validations) = build_tail_validation_fragments(schema, true);
	let update_tail_validations = build_tail_validation_fragments_with_offsets(schema);
	let mut updated_steps = Vec::new();
	let mut update_new_positions = Vec::new();
	let mut update_phase_2 = Vec::new();
	let mut update_hdr_tail_writes = Vec::new();
	let mut initial_steps = Vec::new();
	let mut init_inline_writes = Vec::new();
	let mut init_tail_header_writes = Vec::new();
	let mut init_tail_payload_writes = Vec::new();

	for field in &schema.fields {
		if field.skip_patch {
			if let FieldKind::Tail(tail) = &field.kind {
				let old_size = format_ident!("__old_encoded_{}", field.name);
				let new_off = format_ident!("__new_off_{}", field.name);
				let new_len = format_ident!("__new_len_{}", field.name);
				updated_steps.push(quote! {
					updated_len = __pinapod_checked_add(updated_len, #old_size)?;
				});
				update_new_positions.push(quote! {
					let #new_off: usize = expected_len;
					let #new_len: usize = #old_size;
					expected_len = __pinapod_checked_add(expected_len, #new_len)?;
				});
				match tail.presence() {
					TailPresence::Always => {
						let len_name = format_ident!("__{}_len", field.name);
						let pfx = tail.payload().pfx();
						init_tail_header_writes.push(quote! {
							__hdr.#len_name = [0u8; #pfx];
						});
					}
					TailPresence::OptionTag => {
						let tag_name = format_ident!("__{}_tag", field.name);
						init_tail_header_writes.push(quote! {
							__hdr.#tag_name = [0u8];
						});
					}
				}
			}

			continue;
		}

		let name = &field.name;
		field_inits.push(quote! { #name: None });

		match &field.kind {
			FieldKind::Inline => {
				let pod_ty = map_to_pod_type(&field.ty);
				fields.push(quote! { #name: Option<#pod_ty> });
				if let Some(inner) = option_inner_type(&field.ty) {
					builders.push(quote! {
						#[inline(always)]
						pub fn #name(
							mut self,
							value: impl pinapod::traits::IntoPodOption<#inner>,
						) -> Self {
							self.#name = Some(
								pinapod::traits::IntoPodOption::into_pod_option(value),
							);
							self
						}
					});
				} else if let syn::Type::Array(array) = &field.ty {
					// Native and pod element spellings both resolve through
					// the blanket `IntoPodArray` impl.
					let element = &array.elem;
					let length = &array.len;
					builders.push(quote! {
						#[inline(always)]
						pub fn #name(
							mut self,
							value: impl pinapod::traits::IntoPodArray<#element, #length>,
						) -> Self {
							self.#name = Some(
								pinapod::traits::IntoPodArray::into_pod_array(value),
							);
							self
						}
					});
				} else {
					builders.push(quote! {
						#[inline(always)]
						pub fn #name(mut self, value: impl Into<#pod_ty>) -> Self {
							self.#name = Some(value.into());
							self
						}
					});
				}

				input_validations.push(quote! {
					if let Some(value) = &self.#name {
						<#pod_ty as pinapod::ZcValidate>::validate_ref(value)?;
					}
				});
				init_inline_writes.push(quote! {
					if let Some(value) = self.#name {
						__hdr.#name = value;
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { max, pfx },
			}) => {
				let len_name = format_ident!("__{}_len", name);
				let new_off = format_ident!("__new_off_{}", name);
				let new_len = format_ident!("__new_len_{}", name);
				fields.push(quote! { #name: Option<&#patch_lifetime str> });
				builders.push(quote! {
					#[inline(always)]
					pub fn #name(mut self, value: &#patch_lifetime str) -> Self {
						self.#name = Some(value);
						self
					}
				});
				input_validations.push(quote! {
					if let Some(value) = self.#name {
						if value.len() > #max {
							return Err(pinapod::PinaPodError::Overflow);
						}

						__pinapod_check_prefix(value.len(), #pfx)?;
					}
				});
				let old_size = format_ident!("__old_encoded_{}", name);
				updated_steps.push(quote! {
					let __field_len = match self.#name {
						Some(value) => value.len(),
						None => #old_size,
					};
					updated_len = __pinapod_checked_add(updated_len, __field_len)?;
				});
				update_new_positions.push(quote! {
					let #new_off: usize = expected_len;
					let #new_len: usize = match self.#name {
						Some(value) => value.len(),
						None => #old_size,
					};
					expected_len = __pinapod_checked_add(expected_len, #new_len)?;
				});
				update_phase_2.push(quote! {
					if let Some(value) = self.#name {
						let __len = value.len();
						if __len > 0 {
							unsafe {
								pinapod::traits::copy_nonoverlapping_fast(
									value.as_ptr(),
									__buf_ptr.add(#new_off),
									__len,
								);
							}
						}
					}
				});
				let write_hdr_len = write_hdr_ref_len_stmt(&len_name, *pfx, quote! { __len });
				update_hdr_tail_writes.push(quote! {
					if let Some(value) = self.#name {
						let __len = value.len();
						#write_hdr_len
					}
				});
				initial_steps.push(quote! {
					if let Some(value) = self.#name {
						initialized_len = __pinapod_checked_add(initialized_len, value.len())?;
					}
				});
				init_tail_header_writes.push(quote! {
					let __len = match self.#name {
						Some(value) => value.len(),
						None => 0,
					};
					#write_hdr_len
				});
				init_tail_payload_writes.push(quote! {
					if let Some(value) = self.#name {
						let __len = value.len();
						if __len > 0 {
							unsafe {
								pinapod::traits::copy_nonoverlapping_fast(
									value.as_ptr(),
									__buf_ptr.add(#write_offset_ident),
									__len,
								);
							}
							#write_offset_ident += __len;
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, max, pfx },
			}) => {
				let len_name = format_ident!("__{}_len", name);
				let new_off = format_ident!("__new_off_{}", name);
				let new_len = format_ident!("__new_len_{}", name);
				let mapped_elem = map_to_pod_type(elem);
				let replace = format_ident!("replace_{}", name);
				fields.push(quote! { #name: Option<&#patch_lifetime [#mapped_elem]> });
				builders.push(quote! {
					#[inline(always)]
					pub fn #replace(mut self, value: &#patch_lifetime [#mapped_elem]) -> Self {
						self.#name = Some(value);
						self
					}
				});
				input_validations.push(quote! {
					if let Some(value) = self.#name {
						if value.len() > #max {
							return Err(pinapod::PinaPodError::Overflow);
						}

						__pinapod_check_prefix(value.len(), #pfx)?;
						if core::mem::size_of::<#mapped_elem>() == 0 {
							return Err(pinapod::PinaPodError::InvalidLength);
						}

						<#mapped_elem as pinapod::ZcValidate>::validate_slice(value)?;
					}
				});
				let old_size = format_ident!("__old_encoded_{}", name);
				let new_byte_len =
					bounded_byte_len_expr(quote! { value.len() }, &mapped_elem, *pfx);
				updated_steps.push(quote! {
					let __field_len = match self.#name {
						Some(value) => #new_byte_len,
						None => #old_size,
					};
					updated_len = __pinapod_checked_add(updated_len, __field_len)?;
				});
				update_new_positions.push(quote! {
					let #new_off: usize = expected_len;
					let #new_len: usize = match self.#name {
						Some(value) => #new_byte_len,
						None => #old_size,
					};
					expected_len = __pinapod_checked_add(expected_len, #new_len)?;
				});
				update_phase_2.push(quote! {
					if let Some(value) = self.#name {
						if #new_len > 0 {
							unsafe {
								pinapod::traits::copy_nonoverlapping_fast(
									value.as_ptr() as *const u8,
									__buf_ptr.add(#new_off),
									#new_len,
								);
							}
						}
					}
				});
				let write_hdr_len = write_hdr_ref_len_stmt(&len_name, *pfx, quote! { __count });
				update_hdr_tail_writes.push(quote! {
					if let Some(value) = self.#name {
						let __count = value.len();
						#write_hdr_len
					}
				});
				initial_steps.push(quote! {
					if let Some(value) = self.#name {
						let new_len = #new_byte_len;
						initialized_len = __pinapod_checked_add(initialized_len, new_len)?;
					}
				});
				init_tail_header_writes.push(quote! {
					let __count = match self.#name {
						Some(value) => value.len(),
						None => 0,
					};
					#write_hdr_len
				});
				init_tail_payload_writes.push(quote! {
					if let Some(value) = self.#name {
						let __byte_len = value.len() * core::mem::size_of::<#mapped_elem>();
						if __byte_len > 0 {
							unsafe {
								pinapod::traits::copy_nonoverlapping_fast(
									value.as_ptr() as *const u8,
									__buf_ptr.add(#write_offset_ident),
									__byte_len,
								);
							}
							#write_offset_ident += __byte_len;
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { max, pfx },
			}) => {
				let tag_name = format_ident!("__{}_tag", name);
				let new_off = format_ident!("__new_off_{}", name);
				let new_len = format_ident!("__new_len_{}", name);
				fields.push(quote! { #name: Option<Option<&#patch_lifetime str>> });
				builders.push(quote! {
					#[inline(always)]
					pub fn #name(mut self, value: Option<&#patch_lifetime str>) -> Self {
						self.#name = Some(value);
						self
					}
				});
				input_validations.push(quote! {
					if let Some(Some(value)) = self.#name {
						if value.len() > #max {
							return Err(pinapod::PinaPodError::Overflow);
						}

						__pinapod_check_prefix(value.len(), #pfx)?;
					}
				});
				let old_size = format_ident!("__old_encoded_{}", name);
				let new_some_len =
					bounded_tail_end_expr(quote! { #pfx }, quote! { new.len() }, *pfx);
				let init_some_len =
					bounded_tail_end_expr(quote! { #pfx }, quote! { value.len() }, *pfx);
				updated_steps.push(quote! {
					let __field_len = match self.#name {
						Some(Some(new)) => #new_some_len,
						Some(None) => 0,
						None => #old_size,
					};
					updated_len = __pinapod_checked_add(updated_len, __field_len)?;
				});
				update_new_positions.push(quote! {
					let #new_off: usize = expected_len;
					let #new_len: usize = match self.#name {
						Some(Some(new)) => #new_some_len,
						Some(None) => 0,
						None => #old_size,
					};
					expected_len = __pinapod_checked_add(expected_len, #new_len)?;
				});
				let update_write_pfx = write_ptr_prefix_stmt(
					quote! { __buf_ptr },
					quote! { #new_off },
					*pfx,
					quote! { __len },
				);
				update_phase_2.push(quote! {
					if let Some(Some(value)) = self.#name {
						let __len = value.len();
						unsafe {
							#update_write_pfx
							if __len > 0 {
								pinapod::traits::copy_nonoverlapping_fast(
									value.as_ptr(),
									__buf_ptr.add(#new_off + #pfx),
									__len,
								);
							}
						}
					}
				});
				update_hdr_tail_writes.push(quote! {
					if let Some(value) = self.#name {
						__hdr.#tag_name[0] = if value.is_some() { 1 } else { 0 };
					}
				});
				initial_steps.push(quote! {
					if let Some(Some(value)) = self.#name {
						let new_len = #init_some_len;
						initialized_len = __pinapod_checked_add(initialized_len, new_len)?;
					}
				});
				init_tail_header_writes.push(quote! {
					__hdr.#tag_name[0] = match self.#name {
						Some(Some(_)) => 1,
						_ => 0,
					};
				});
				let write_pfx = write_ptr_prefix_stmt(
					quote! { __buf_ptr },
					quote! { #write_offset_ident },
					*pfx,
					quote! { __len },
				);
				init_tail_payload_writes.push(quote! {
					if let Some(Some(value)) = self.#name {
						let __len = value.len();
						unsafe {
							#write_pfx
							if __len > 0 {
								pinapod::traits::copy_nonoverlapping_fast(
									value.as_ptr(),
									__buf_ptr.add(#write_offset_ident + #pfx),
									__len,
								);
							}
						}
						#write_offset_ident += #pfx + __len;
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, max, pfx },
			}) => {
				let tag_name = format_ident!("__{}_tag", name);
				let new_off = format_ident!("__new_off_{}", name);
				let new_len = format_ident!("__new_len_{}", name);
				let mapped_elem = map_to_pod_type(elem);
				let replace = format_ident!("replace_{}", name);
				fields.push(quote! { #name: Option<Option<&#patch_lifetime [#mapped_elem]>> });
				builders.push(quote! {
					#[inline(always)]
					pub fn #replace(
						mut self,
						value: Option<&#patch_lifetime [#mapped_elem]>,
					) -> Self {
						self.#name = Some(value);
						self
					}
				});
				input_validations.push(quote! {
					if let Some(Some(value)) = self.#name {
						if value.len() > #max {
							return Err(pinapod::PinaPodError::Overflow);
						}

						__pinapod_check_prefix(value.len(), #pfx)?;
						if core::mem::size_of::<#mapped_elem>() == 0 {
							return Err(pinapod::PinaPodError::InvalidLength);
						}

						<#mapped_elem as pinapod::ZcValidate>::validate_slice(value)?;
					}
				});
				let old_size = format_ident!("__old_encoded_{}", name);
				let new_vec_bytes = bounded_byte_len_expr(quote! { new.len() }, &mapped_elem, *pfx);
				let new_some_len = bounded_tail_end_expr(quote! { #pfx }, new_vec_bytes, *pfx);
				let init_vec_bytes =
					bounded_byte_len_expr(quote! { value.len() }, &mapped_elem, *pfx);
				let init_some_len = bounded_tail_end_expr(quote! { #pfx }, init_vec_bytes, *pfx);
				updated_steps.push(quote! {
					let __field_len = match self.#name {
						Some(Some(new)) => #new_some_len,
						Some(None) => 0,
						None => #old_size,
					};
					updated_len = __pinapod_checked_add(updated_len, __field_len)?;
				});
				update_new_positions.push(quote! {
					let #new_off: usize = expected_len;
					let #new_len: usize = match self.#name {
						Some(Some(new)) => #new_some_len,
						Some(None) => 0,
						None => #old_size,
					};
					expected_len = __pinapod_checked_add(expected_len, #new_len)?;
				});
				let update_write_pfx = write_ptr_prefix_stmt(
					quote! { __buf_ptr },
					quote! { #new_off },
					*pfx,
					quote! { __count },
				);
				update_phase_2.push(quote! {
					if let Some(Some(value)) = self.#name {
						let __count = value.len();
						let __byte_len = #new_len - #pfx;
						unsafe {
							#update_write_pfx
							if __byte_len > 0 {
								pinapod::traits::copy_nonoverlapping_fast(
									value.as_ptr() as *const u8,
									__buf_ptr.add(#new_off + #pfx),
									__byte_len,
								);
							}
						}
					}
				});
				update_hdr_tail_writes.push(quote! {
					if let Some(value) = self.#name {
						__hdr.#tag_name[0] = if value.is_some() { 1 } else { 0 };
					}
				});
				initial_steps.push(quote! {
					if let Some(Some(value)) = self.#name {
						let new_len = #init_some_len;
						initialized_len = __pinapod_checked_add(initialized_len, new_len)?;
					}
				});
				init_tail_header_writes.push(quote! {
					__hdr.#tag_name[0] = match self.#name {
						Some(Some(_)) => 1,
						_ => 0,
					};
				});
				let write_pfx = write_ptr_prefix_stmt(
					quote! { __buf_ptr },
					quote! { #write_offset_ident },
					*pfx,
					quote! { __count },
				);
				init_tail_payload_writes.push(quote! {
					if let Some(Some(value)) = self.#name {
						let __count = value.len();
						let __byte_len = __count * core::mem::size_of::<#mapped_elem>();
						unsafe {
							#write_pfx
							if __byte_len > 0 {
								pinapod::traits::copy_nonoverlapping_fast(
									value.as_ptr() as *const u8,
									__buf_ptr.add(#write_offset_ident + #pfx),
									__byte_len,
								);
							}
						}
						#write_offset_ident += #pfx + __byte_len;
					}
				});
			}
		}
	}

	let mut update_phase_1a = Vec::new();
	let mut update_phase_1b = Vec::new();

	if tail_fields.len() > 1 {
		for f in &tail_fields[1..] {
			let fname = &f.name;
			let old_off = format_ident!("__old_off_{}", fname);
			let new_off = format_ident!("__new_off_{}", fname);
			let old_len = format_ident!("__old_encoded_{}", fname);
			let unedited_guard = if f.skip_patch {
				quote! { #new_off < #old_off && #old_len > 0 }
			} else {
				quote! { self.#fname.is_none() && #new_off < #old_off && #old_len > 0 }
			};
			update_phase_1a.push(quote! {
				if #unedited_guard {
					unsafe {
						core::ptr::copy(
							__buf_ptr.add(#old_off) as *const u8,
							__buf_ptr.add(#new_off),
							#old_len,
						);
					}
				}
			});
		}

		for f in tail_fields[1..].iter().rev() {
			let fname = &f.name;
			let old_off = format_ident!("__old_off_{}", fname);
			let new_off = format_ident!("__new_off_{}", fname);
			let old_len = format_ident!("__old_encoded_{}", fname);
			let unedited_guard = if f.skip_patch {
				quote! { #new_off > #old_off && #old_len > 0 }
			} else {
				quote! { self.#fname.is_none() && #new_off > #old_off && #old_len > 0 }
			};
			update_phase_1b.push(quote! {
				if #unedited_guard {
					unsafe {
						core::ptr::copy(
							__buf_ptr.add(#old_off) as *const u8,
							__buf_ptr.add(#new_off),
							#old_len,
						);
					}
				}
			});
		}
	}

	let update_encoded_len_expr = if let Some(last_f) = tail_fields.last() {
		let last_new_off = format_ident!("__new_off_{}", last_f.name);
		let last_new_len = format_ident!("__new_len_{}", last_f.name);
		quote! { #last_new_off + #last_new_len }
	} else {
		quote! { core::mem::size_of::<#header_ty>() }
	};

	let init_payload_block = if init_tail_payload_writes.is_empty() {
		quote! { core::mem::size_of::<#header_ty>() }
	} else {
		quote! {
			{
				let mut #write_offset_ident = core::mem::size_of::<#header_ty>();
				let __buf_ptr = data.as_mut_ptr();
				#( #init_tail_payload_writes )*
				#write_offset_ident
			}
		}
	};

	let inherent = if schema.no_inherent {
		TokenStream::new()
	} else {
		quote! {
			impl #impl_generics #struct_name #ty_generics #where_clause_with_bounds {
				pub const HEADER_SIZE: usize =
					<Self as pinapod::PinaPodCompact>::HEADER_SIZE;
				pub const MIN_SIZE: usize =
					<Self as pinapod::PinaPodCompact>::MIN_SIZE;
				pub const MAX_SIZE: usize =
					<Self as pinapod::PinaPodCompact>::MAX_SIZE;
				pub const TAIL_ALIGNMENT: usize =
					<Self as pinapod::PinaPodCompact>::TAIL_ALIGNMENT;

				#[inline]
				pub fn read_prefix<#call_lifetime>(
					data: &#call_lifetime [u8],
				) -> Result<#ref_call_ty, pinapod::PinaPodError> {
					<#ref_call_ty>::new(data)
				}

				#[inline]
				pub fn updated_len(
					data: &[u8],
					patch: &#patch_elided_ty,
				) -> Result<usize, pinapod::PinaPodError> {
					patch.updated_len(data)
				}

				#[inline]
				pub fn update<#call_lifetime>(
					data: &#call_lifetime mut [u8],
					patch: &#call_lifetime #patch_call_ty,
				) -> Result<usize, pinapod::PinaPodError> {
					patch.update(data)
				}

				#[inline]
				pub fn initialize<#call_lifetime>(
					data: &#call_lifetime mut [u8],
					patch: &#call_lifetime #patch_call_ty,
				) -> Result<usize, pinapod::PinaPodError> {
					patch.initialize(data)
				}
			}
		}
	};

	quote! {
		pub struct #patch_name #patch_generics #patch_where_clause_with_bounds {
			#( #fields, )*
			__pinapod_lifetime: core::marker::PhantomData<&#patch_lifetime ()>,
			#marker_field
		}

		trait __PinaPodPatchInternal {
			fn preflight_lens(&self, data: &[u8]) -> Result<(usize, usize), pinapod::PinaPodError>;
		}

		impl #patch_impl_generics __PinaPodPatchInternal for #patch_name #patch_ty_generics #patch_where_clause_with_bounds {
			/// Single-pass validation and preflight returning `(old_encoded_len, updated_len)`.
			#[inline]
			fn preflight_lens(&self, data: &[u8]) -> Result<(usize, usize), pinapod::PinaPodError> {
				self.validate_inputs()?;
				<#struct_name #ty_generics as pinapod::PinaPodCompact>::validate_storage_len(
					data.len(),
				)?;
				let __hdr = unsafe { &*(data.as_ptr() as *const #header_ty) };
				<#header_ty as pinapod::ZcValidate>::validate_ref(__hdr)?;
				let mut __tail_offset = core::mem::size_of::<#header_ty>();
				#( #preflight_tail_validations )*
				let mut updated_len = core::mem::size_of::<#header_ty>();
				#( #updated_steps )*
				Ok((__tail_offset, updated_len))
			}
		}

		impl #patch_impl_generics #patch_name #patch_ty_generics #patch_where_clause_with_bounds {
			/// An empty patch; every field stays at its stored value.
			#[inline(always)]
			pub fn new() -> Self {
				Self {
					#( #field_inits, )*
					__pinapod_lifetime: core::marker::PhantomData,
					#marker_init
				}
			}

			#( #builders )*

			#[inline]
			fn validate_inputs(&self) -> Result<(), pinapod::PinaPodError> {
				#( #input_validations )*
				Ok(())
			}

			/// The allocation size applying this patch would produce, without
			/// changing `data`.
			#[inline]
			pub fn updated_len(&self, data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				<Self as __PinaPodPatchInternal>::preflight_lens(self, data)
					.map(|(_, updated_len)| updated_len)
			}

			#[inline]
			fn initialized_len(&self) -> Result<usize, pinapod::PinaPodError> {
				self.validate_inputs()?;
				let mut initialized_len = core::mem::size_of::<#header_ty>();
				#( #initial_steps )*
				Ok(initialized_len)
			}

			/// Apply the patch in place when `data` is large enough, or return
			/// `Ok(Err(required_len))` without mutating `data` when `data` must
			/// grow first.
			#[inline]
			#[allow(unused_mut, unused_variables)]
			pub fn try_update_or_len(
				&self,
				data: &mut [u8],
			) -> Result<Result<usize, usize>, pinapod::PinaPodError> {
				self.validate_inputs()?;
				<#struct_name #ty_generics as pinapod::PinaPodCompact>::validate_storage_len(
					data.len(),
				)?;
				let __hdr = unsafe { &*(data.as_ptr() as *const #header_ty) };
				<#header_ty as pinapod::ZcValidate>::validate_ref(__hdr)?;
				let mut __tail_offset = core::mem::size_of::<#header_ty>();
				#( #update_tail_validations )*
				let old_total = __tail_offset;

				let mut expected_len = core::mem::size_of::<#header_ty>();
				#( #update_new_positions )*

				if expected_len > data.len() {
					return Ok(Err(expected_len));
				}

				// SAFETY: Every old tail range fits within `old_total <= data.len()`
				// and every new tail range fits within `expected_len <= data.len()`,
				// and the shared header reference above is no longer live.
				let __buf_ptr = data.as_mut_ptr();

				// Move unedited tails that shift to a lower offset (forward order).
				#( #update_phase_1a )*

				// Move unedited tails that shift to a higher offset (reverse order).
				#( #update_phase_1b )*

				// Copy edited tails into their final positions.
				#( #update_phase_2 )*

				if expected_len < old_total {
					unsafe {
						core::ptr::write_bytes(
							__buf_ptr.add(expected_len),
							0,
							old_total - expected_len,
						);
					}
				}

				{
					let __hdr = unsafe { &mut *(__buf_ptr as *mut #header_ty) };
					#( #update_hdr_tail_writes )*
					#( #init_inline_writes )*
				}

				let encoded_len = #update_encoded_len_expr;

				// The preflight and the commit compute the new length from the
				// same edits over the same checked arithmetic, so a mismatch is
				// an internal generator defect, not an input condition. Failing
				// loudly is still the right release-mode answer: the caller
				// would otherwise trust and persist a length the bytes do not
				// support, and the next validated read would reject the account.
				if encoded_len != expected_len {
					return Err(pinapod::PinaPodError::InvalidLength);
				}

				Ok(Ok(encoded_len))
			}

			/// Apply the patch in place and return the new encoded length.
			#[inline]
			pub fn update(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				match self.try_update_or_len(data)? {
					Ok(encoded_len) => Ok(encoded_len),
					Err(_) => Err(pinapod::PinaPodError::BufferTooSmall),
				}
			}

			#[inline]
			fn try_initialize(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				<#struct_name #ty_generics as pinapod::PinaPodCompact>::validate_storage_len(
					data.len(),
				)?;
				let expected_len = self.initialized_len()?;

				if expected_len > data.len() {
					return Err(pinapod::PinaPodError::BufferTooSmall);
				}

				<#struct_name #ty_generics as pinapod::PinaPodCompact>::validate_storage_len(
					expected_len,
				)?;

				// Write inline fields, validate the completed header (catching
				// any unset inline field whose zeroed state is invalid, such as
				// a non-zero-based enum), and write every tail's length or tag.
				// Supplied strings are already valid UTF-8 and supplied vectors
				// were already validated in `validate_inputs`, so no post-write
				// tail re-validation is needed.
				{
					// SAFETY: `validate_storage_len` proved `data.len() >= HEADER_SIZE`,
					// and `Header: ZcElem` guarantees alignment one and bit validity.
					let __hdr = unsafe { &mut *(data.as_mut_ptr() as *mut #header_ty) };
					#( #init_inline_writes )*
					<#header_ty as pinapod::ZcValidate>::validate_ref(__hdr)?;
					#( #init_tail_header_writes )*
				}

				let encoded_len = #init_payload_block;

				// Same preflight-versus-commit consistency guard as `update`; a
				// mismatch here also means the destination no longer holds what
				// `initialize` promised, and the caller's failure path zeroes it.
				if encoded_len != expected_len {
					return Err(pinapod::PinaPodError::InvalidLength);
				}

				Ok(encoded_len)
			}

			/// Write the patch into an already-zeroed allocation and return the
			/// encoded length. A failure leaves the destination zeroed rather
			/// than partially patched.
			#[inline]
			pub fn initialize_zeroed(
				&self,
				data: &mut [u8],
			) -> Result<usize, pinapod::PinaPodError> {
				let result = self.try_initialize(data);

				if result.is_err() {
					data.fill(0);
				}

				result
			}

			/// Write the patch into a fresh or zeroed allocation and return the
			/// encoded length. A failure leaves the destination zeroed rather
			/// than partially patched.
			#[inline]
			pub fn initialize(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				data.fill(0);
				self.initialize_zeroed(data)
			}
		}

		impl #patch_impl_generics
			pinapod::PinaPodPatch<#struct_name #ty_generics>
			for #patch_name #patch_ty_generics
			#patch_where_clause_with_bounds
		{
			#[inline]
			fn updated_len(&self, data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::updated_len(self, data)
			}

			#[inline]
			fn update(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::update(self, data)
			}

			#[inline]
			fn initialize(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::initialize(self, data)
			}

			#[inline]
			fn try_update_or_len(
				&self,
				data: &mut [u8],
			) -> Result<Result<usize, usize>, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::try_update_or_len(self, data)
			}

			#[inline]
			fn initialize_zeroed(
				&self,
				data: &mut [u8],
			) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::initialize_zeroed(self, data)
			}
		}

		#inherent
	}
}

fn type_with_leading_lifetime(
	name: &syn::Ident,
	generics: &syn::Generics,
	lifetime: &syn::Lifetime,
) -> TokenStream {
	let arguments: Vec<_> = generics
		.params
		.iter()
		.map(|parameter| {
			match parameter {
				syn::GenericParam::Lifetime(parameter) => {
					let lifetime = &parameter.lifetime;
					quote! { #lifetime }
				}
				syn::GenericParam::Type(parameter) => {
					let ident = &parameter.ident;
					quote! { #ident }
				}
				syn::GenericParam::Const(parameter) => {
					let ident = &parameter.ident;
					quote! { #ident }
				}
			}
		})
		.collect();
	quote! { #name<#lifetime #(, #arguments)*> }
}

fn write_header_len_stmt(len_name: &syn::Ident, pfx: usize, val: TokenStream) -> TokenStream {
	match pfx {
		1 => quote! { self.header_mut().#len_name = [#val as u8]; },
		2 => quote! { self.header_mut().#len_name = (#val as u16).to_le_bytes(); },
		4 => quote! { self.header_mut().#len_name = (#val as u32).to_le_bytes(); },
		8 => quote! { self.header_mut().#len_name = (#val as u64).to_le_bytes(); },
		_ => unreachable!("invalid PFX: {}", pfx),
	}
}

fn write_hdr_ref_len_stmt(len_name: &syn::Ident, pfx: usize, val: TokenStream) -> TokenStream {
	match pfx {
		1 => quote! { __hdr.#len_name = [#val as u8]; },
		2 => quote! { __hdr.#len_name = (#val as u16).to_le_bytes(); },
		4 => quote! { __hdr.#len_name = (#val as u32).to_le_bytes(); },
		_ => {
			debug_assert_eq!(pfx, 8);
			quote! { __hdr.#len_name = (#val as u64).to_le_bytes(); }
		}
	}
}

fn write_ptr_prefix_stmt(
	buf_ptr: TokenStream,
	offset: TokenStream,
	pfx: usize,
	val: TokenStream,
) -> TokenStream {
	match pfx {
		1 => quote! { *#buf_ptr.add(#offset) = #val as u8; },
		2 => quote! { *(#buf_ptr.add(#offset) as *mut [u8; 2]) = (#val as u16).to_le_bytes(); },
		4 => quote! { *(#buf_ptr.add(#offset) as *mut [u8; 4]) = (#val as u32).to_le_bytes(); },
		8 => quote! { *(#buf_ptr.add(#offset) as *mut [u8; 8]) = (#val as u64).to_le_bytes(); },
		_ => unreachable!("invalid PFX: {}", pfx),
	}
}

fn generate_commit_body(
	schema: &Schema,
	header_ty: &TokenStream,
	tail_fields: &[&crate::schema::SchemaField],
) -> TokenStream {
	let struct_name = &schema.name;
	let (_, ty_generics, _) = schema.generics.split_for_impl();

	if tail_fields.is_empty() {
		return quote! {
			#[inline]
			pub fn commit(&mut self) -> Result<usize, pinapod::PinaPodError> {
				// A tail-free commit relocates nothing, but it still runs the
				// commit-entry check so the fail-closed contract does not
				// depend on the schema's shape. There is no tail bounds work
				// to skip.
				pinapod::traits::commit_entry_validate::<#struct_name #ty_generics>(self.data)?;
				Ok(core::mem::size_of::<#header_ty>())
			}
		};
	}

	let header_size = quote! { core::mem::size_of::<#header_ty>() };

	let mut setup_positions = Vec::new();

	for (i, f) in tail_fields.iter().enumerate() {
		let fname = &f.name;
		let edit_name = format_ident!("__{}_edit", fname);
		let len_name = format_ident!("__{}_len", fname);
		let old_off_var = format_ident!("__old_off_{}", fname);
		let new_off_var = format_ident!("__new_off_{}", fname);
		let old_len_var = format_ident!("__old_len_{}", fname);
		let new_len_var = format_ident!("__new_len_{}", fname);

		let offsets = if i == 0 {
			quote! {
				let #old_off_var: usize = #header_size;
				let #new_off_var: usize = #header_size;
			}
		} else {
			let prev_f = &tail_fields[i - 1];
			let prev_old_off = format_ident!("__old_off_{}", prev_f.name);
			let prev_new_off = format_ident!("__new_off_{}", prev_f.name);
			let prev_old_len = format_ident!("__old_len_{}", prev_f.name);
			let prev_new_len = format_ident!("__new_len_{}", prev_f.name);

			quote! {
				let #old_off_var: usize = __pinapod_checked_add(#prev_old_off, #prev_old_len)?;
				let #new_off_var: usize = __pinapod_checked_add(#prev_new_off, #prev_new_len)?;
			}
		};

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { pfx, .. },
			}) => {
				let read_len = read_len_expr(&len_name, *pfx);
				setup_positions.push(quote! {
					#offsets
					let #old_len_var: usize = {
						let __hdr = self.header();
						#read_len
					};
					let #new_len_var: usize = match self.#edit_name {
						Some((_, __bl)) => __bl,
						None => #old_len_var,
					};
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, pfx, .. },
			}) => {
				let read_len = read_len_expr(&len_name, *pfx);
				let mapped_elem = map_to_pod_type(elem);
				let old_byte_len = bounded_byte_len_expr(quote! { __count }, &mapped_elem, *pfx);
				let new_byte_len = bounded_byte_len_expr(quote! { __count }, &mapped_elem, *pfx);
				setup_positions.push(quote! {
					#offsets
					let #old_len_var: usize = {
						let __hdr = self.header();
						let __count = #read_len;
						#old_byte_len
					};
					let #new_len_var: usize = match self.#edit_name {
						Some((_, __count)) => #new_byte_len,
						None => #old_len_var,
					};
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { pfx, .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", fname);
				let old_size = if *pfx <= 2 {
					let read_len = read_self_data_len_expr(quote! { #old_off_var }, *pfx);
					quote! {
						if __hdr.#tag_name[0] != 0 {
							#pfx + #read_len
						} else {
							0
						}
					}
				} else {
					old_option_string_size_expr(&tag_name, *pfx, quote! { #old_off_var })
				};
				let new_some = bounded_tail_end_expr(quote! { #pfx }, quote! { __bl }, *pfx);
				setup_positions.push(quote! {
					#offsets
					let #old_len_var: usize = {
						let __hdr = self.header();
						#old_size
					};
					let #new_len_var: usize = match self.#edit_name {
						Some((ptr, __bl)) => {
							if ptr.is_null() {
								0
							} else {
								#new_some
							}
						}
						None => #old_len_var,
					};
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, pfx, .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", fname);
				let mapped_elem = map_to_pod_type(elem);
				let old_size = if *pfx <= 2 {
					let read_len = read_self_data_len_expr(quote! { #old_off_var }, *pfx);
					quote! {
						if __hdr.#tag_name[0] != 0 {
							#pfx + #read_len * core::mem::size_of::<#mapped_elem>()
						} else {
							0
						}
					}
				} else {
					old_option_vec_size_expr(&tag_name, *pfx, quote! { #old_off_var }, &mapped_elem)
				};
				let new_vec_bytes = bounded_byte_len_expr(quote! { __count }, &mapped_elem, *pfx);
				let new_some = bounded_tail_end_expr(quote! { #pfx }, new_vec_bytes, *pfx);
				setup_positions.push(quote! {
					#offsets
					let #old_len_var: usize = {
						let __hdr = self.header();
						#old_size
					};
					let #new_len_var: usize = match self.#edit_name {
						Some((ptr, __count)) => {
							if ptr.is_null() {
								0
							} else {
								#new_some
							}
						}
						None => #old_len_var,
					};
				});
			}
			_ => unreachable!(),
		}
	}

	let last_f = tail_fields.last().unwrap();
	let last_old_off = format_ident!("__old_off_{}", last_f.name);
	let last_old_len = format_ident!("__old_len_{}", last_f.name);
	let last_new_off = format_ident!("__new_off_{}", last_f.name);
	let last_new_len = format_ident!("__new_len_{}", last_f.name);

	// Phase 1a: unedited fields that shift backward, in forward iteration order.
	// Phase 1b: unedited fields that shift forward, in reverse iteration order.
	// Tail 0 starts at `HEADER_SIZE` in both layouts and can never shift, so
	// both passes skip index 0.
	let mut phase_1a = Vec::new();

	for f in &tail_fields[1..] {
		let fname = &f.name;
		let edit_name = format_ident!("__{}_edit", fname);
		let old_off_var = format_ident!("__old_off_{}", fname);
		let new_off_var = format_ident!("__new_off_{}", fname);
		let old_len_var = format_ident!("__old_len_{}", fname);
		phase_1a.push(quote! {
			if self.#edit_name.is_none()
				&& #new_off_var < #old_off_var
				&& #old_len_var > 0
			{
				unsafe {
					core::ptr::copy(
						__buf_ptr.add(#old_off_var) as *const u8,
						__buf_ptr.add(#new_off_var),
						#old_len_var,
					);
				}
			}
		});
	}

	let mut phase_1b = Vec::new();

	for f in tail_fields[1..].iter().rev() {
		let fname = &f.name;
		let edit_name = format_ident!("__{}_edit", fname);
		let old_off_var = format_ident!("__old_off_{}", fname);
		let new_off_var = format_ident!("__new_off_{}", fname);
		let old_len_var = format_ident!("__old_len_{}", fname);
		phase_1b.push(quote! {
			if self.#edit_name.is_none()
				&& #new_off_var > #old_off_var
				&& #old_len_var > 0
			{
				unsafe {
					core::ptr::copy(
						__buf_ptr.add(#old_off_var) as *const u8,
						__buf_ptr.add(#new_off_var),
						#old_len_var,
					);
				}
			}
		});
	}

	// Phase 2: write edited fields to their final positions.
	// Every `__new_off_* + __new_len_* <= __final_total <= self.data.len()` was
	// proved monotonically above, and caller-provided edit sources cannot alias
	// the exclusively borrowed `self.data`.
	let mut phase_2 = Vec::new();

	for f in tail_fields {
		let fname = &f.name;
		let edit_name = format_ident!("__{}_edit", fname);
		let new_off_var = format_ident!("__new_off_{}", fname);
		let new_len_var = format_ident!("__new_len_{}", fname);

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { .. },
			}) => {
				phase_2.push(quote! {
					if let Some((__src_ptr, __new_byte_len)) = self.#edit_name {
						if __new_byte_len > 0 {
							unsafe {
								core::ptr::copy_nonoverlapping(
									__src_ptr,
									__buf_ptr.add(#new_off_var),
									__new_byte_len,
								);
							}
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { .. },
			}) => {
				phase_2.push(quote! {
					if let Some((__src_ptr, _)) = self.#edit_name {
						if #new_len_var > 0 {
							unsafe {
								core::ptr::copy_nonoverlapping(
									__src_ptr,
									__buf_ptr.add(#new_off_var),
									#new_len_var,
								);
							}
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { pfx, .. },
			}) => {
				let write_pfx = write_ptr_prefix_stmt(
					quote! { __buf_ptr },
					quote! { #new_off_var },
					*pfx,
					quote! { __new_byte_len },
				);
				phase_2.push(quote! {
					if let Some((__src_ptr, __new_byte_len)) = self.#edit_name {
						if !__src_ptr.is_null() {
							__pinapod_check_prefix(__new_byte_len, #pfx)?;
							unsafe {
								#write_pfx
								if __new_byte_len > 0 {
									core::ptr::copy_nonoverlapping(
										__src_ptr,
										__buf_ptr.add(#new_off_var + #pfx),
										__new_byte_len,
									);
								}
							}
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { pfx, .. },
			}) => {
				let write_pfx = write_ptr_prefix_stmt(
					quote! { __buf_ptr },
					quote! { #new_off_var },
					*pfx,
					quote! { __count },
				);
				phase_2.push(quote! {
					if let Some((__src_ptr, __count)) = self.#edit_name {
						if !__src_ptr.is_null() {
							__pinapod_check_prefix(__count, #pfx)?;
							let __new_byte_len = #new_len_var - #pfx;
							unsafe {
								#write_pfx
								if __new_byte_len > 0 {
									core::ptr::copy_nonoverlapping(
										__src_ptr,
										__buf_ptr.add(#new_off_var + #pfx),
										__new_byte_len,
									);
								}
							}
						}
					}
				});
			}
			_ => unreachable!(),
		}
	}

	// Update header length prefixes for edited fields.
	let mut update_lens = Vec::new();

	for f in tail_fields {
		let edit_name = format_ident!("__{}_edit", f.name);
		let len_name = format_ident!("__{}_len", f.name);
		let pfx_lit = tail_pfx(&f.kind);

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { .. },
			}) => {
				let write_len =
					write_header_len_stmt(&len_name, pfx_lit, quote! { __new_byte_len });
				update_lens.push(quote! {
					if let Some((_, __new_byte_len)) = self.#edit_name {
						__pinapod_check_prefix(__new_byte_len, #pfx_lit)?;
						#write_len
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { .. },
			}) => {
				let write_len = write_header_len_stmt(&len_name, pfx_lit, quote! { __count });
				update_lens.push(quote! {
					if let Some((_, __count)) = self.#edit_name {
						__pinapod_check_prefix(__count, #pfx_lit)?;
						#write_len
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { .. } | TailPayload::Vec { .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", f.name);
				update_lens.push(quote! {
					if let Some((ptr, _)) = self.#edit_name {
						self.header_mut().#tag_name[0] = if ptr.is_null() { 0 } else { 1 };
					}
				});
			}
			_ => unreachable!(),
		}
	}

	let clear_edits: Vec<_> = tail_fields
		.iter()
		.map(|f| {
			let edit_name = format_ident!("__{}_edit", f.name);
			quote! { self.#edit_name = None; }
		})
		.collect();

	quote! {
		#[inline]
		pub fn commit(&mut self) -> Result<usize, pinapod::PinaPodError> {
			// Construction proves the buffer held a valid representation, but
			// that proof is call-site discipline rather than a type invariant:
			// `new_unchecked_with_len` exists for the patch paths, and a future
			// construction site could skip validation. Revalidating here makes
			// a stale or tampered writer fail closed before any pointer
			// arithmetic runs.
			//
			// The depth is selected by `commit_entry_validate`, not named
			// here: it defaults to the layout walk, which is the complete
			// precondition for relocation, and the
			// `compact-commit-full-validation` feature widens it to the full
			// semantic walk. A `#[cfg]` cannot be written into this expansion
			// because it would resolve against the *consumer's* features.
			pinapod::traits::commit_entry_validate::<#struct_name #ty_generics>(self.data)?;
			#( #setup_positions )*

			// Because every offset accumulates non-negative lengths via checked
			// addition from `HEADER_SIZE`, proving the final old and new
			// endpoints fit `self.total_len` and `self.data.len()` proves every
			// intermediate tail range is in bounds.
			let __old_final: usize = __pinapod_checked_add(#last_old_off, #last_old_len)?;
			let __old_total = self.total_len;

			if __old_final > __old_total || __old_total > self.data.len() {
				return Err(pinapod::PinaPodError::BufferTooSmall);
			}

			let __final_total: usize = __pinapod_checked_add(#last_new_off, #last_new_len)?;

			if __final_total > self.data.len() {
				return Err(pinapod::PinaPodError::BufferTooSmall);
			}

			let __buf_ptr = self.data.as_mut_ptr();

			// Move unedited fields that shift to a lower offset. Forward
			// iteration is safe here because writing to a lower address never
			// clobbers the source bytes of a later unedited field.
			#( #phase_1a )*

			// Move unedited fields that shift to a higher offset. Reverse
			// iteration is required so earlier fields still read untouched
			// source bytes even after later fields have been moved forward.
			#( #phase_1b )*

			// All unedited tail bytes are now at their final positions, so we
			// can safely copy caller-provided data into the edited slots
			// without risking aliasing with remaining unedited data.
			#( #phase_2 )*

			if __final_total < __old_total {
				unsafe {
					core::ptr::write_bytes(
						__buf_ptr.add(__final_total),
						0,
						__old_total - __final_total,
					);
				}
			}

			#( #update_lens )*

			self.total_len = __final_total;
			#( #clear_edits )*

			Ok(__final_total)
		}
	}
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------
fn compact_max_size(schema: &Schema, header_ty: &TokenStream) -> TokenStream {
	let steps = schema.tail_fields().map(|field| {
		let FieldKind::Tail(TailField::Segment { presence, payload }) = &field.kind else {
			unreachable!("compact maximum requested for an inline field")
		};
		let payload_max = match payload {
			TailPayload::String { max, .. } => quote! { (#max as usize) },
			TailPayload::Vec { elem, max, .. } => {
				let mapped_elem = map_to_pod_type(elem);
				quote! {
					match (#max as usize).checked_mul(core::mem::size_of::<#mapped_elem>()) {
						Some(value) => value,
						None => panic!("compact schema maximum size overflows usize"),
					}
				}
			}
		};
		let contribution = match presence {
			TailPresence::Always => payload_max,
			TailPresence::OptionTag => {
				let prefix = payload.pfx();
				quote! {
					match (#payload_max).checked_add(#prefix) {
						Some(value) => value,
						None => panic!("compact schema maximum size overflows usize"),
					}
				}
			}
		};

		quote! {
			__size = match __size.checked_add(#contribution) {
				Some(value) => value,
				None => panic!("compact schema maximum size overflows usize"),
			};
		}
	});

	quote! {{
		let mut __size = core::mem::size_of::<#header_ty>();
		#( #steps )*
		__size
	}}
}

fn compact_tail_alignment(schema: &Schema) -> TokenStream {
	let steps = schema.tail_fields().flat_map(|field| {
		let FieldKind::Tail(TailField::Segment { presence, payload }) = &field.kind else {
			unreachable!("compact alignment requested for an inline field")
		};
		let mut atoms = Vec::new();
		match payload {
			TailPayload::String { .. } => atoms.push(quote! { 1usize }),
			TailPayload::Vec { elem, .. } => {
				let mapped_elem = map_to_pod_type(elem);
				atoms.push(quote! { core::mem::size_of::<#mapped_elem>() });
			}
		}
		if matches!(presence, TailPresence::OptionTag) {
			let prefix = payload.pfx();
			atoms.push(quote! { #prefix });
		}

		atoms
	});

	quote! {{
		let mut __alignment = 0usize;
		#(
			__alignment = __pinapod_gcd(__alignment, #steps);
		)*

		if __alignment == 0 { 1 } else { __alignment }
	}}
}

fn compact_marker_type(field: &crate::schema::SchemaField) -> TokenStream {
	let FieldKind::Tail(TailField::Segment { presence, payload }) = &field.kind else {
		unreachable!("compact marker requested for an inline field")
	};

	let payload = match payload {
		TailPayload::String { max, pfx } => {
			quote! { pinapod::pod::PodString<#max, #pfx> }
		}
		TailPayload::Vec { elem, max, pfx } => {
			let mapped_elem = map_to_pod_type(elem);
			quote! { pinapod::pod::PodVecRepr<#mapped_elem, #max, #pfx> }
		}
	};

	match presence {
		TailPresence::Always => payload,
		TailPresence::OptionTag => quote! { core::option::Option<#payload> },
	}
}

fn compact_capacity_checks(field: &crate::schema::SchemaField) -> TokenStream {
	let FieldKind::Tail(TailField::Segment { payload, .. }) = &field.kind else {
		unreachable!("compact capacity check requested for an inline field")
	};

	match payload {
		TailPayload::String { max, pfx } => {
			quote! {
				let _ = pinapod::pod::PodString::<#max, #pfx>::VALID;
			}
		}
		TailPayload::Vec { elem, max, pfx } => {
			let mapped_elem = map_to_pod_type(elem);
			let bounded_size_assert = if *pfx <= 2 {
				// Licenses the un-checked `count * size_of::<T>()` in
				// validation: `count` is rejected above `max` first. The
				// division form keeps const evaluation overflow-free even
				// when `max` saturates `usize` on 32-bit targets. Wider
				// prefixes use the checked multiply, so no bound is needed.
				quote! {
					let _ = const {
						assert!(
							core::mem::size_of::<#mapped_elem>() == 0
								|| #max as usize
									<= isize::MAX as usize
										/ core::mem::size_of::<#mapped_elem>(),
							"compact vector maximum byte size must fit isize",
						);
					};
				}
			} else {
				TokenStream::new()
			};

			quote! {
				let _ = pinapod::pod::PodVec::<u8, #max, #pfx>::VALID;
				let _ = const {
					assert!(
						core::mem::size_of::<#mapped_elem>() != 0,
						"compact vector elements must not be zero-sized",
					);
				};
				#bounded_size_assert
			}
		}
	}
}

fn compact_bounds(schema: &Schema) -> Vec<TokenStream> {
	let mut bounds: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let pod_ty = map_to_pod_type(&f.ty);
			quote! { #pod_ty: pinapod::ZcElem }
		})
		.collect();

	bounds.extend(schema.tail_fields().filter_map(|f| {
		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				payload: TailPayload::Vec { elem, .. },
				..
			}) => {
				let mapped_elem = map_to_pod_type(elem);
				Some(quote! { #mapped_elem: pinapod::ZcElem })
			}
			_ => None,
		}
	}));

	bounds
}

fn where_clause_with_bounds<'a>(
	where_clause: Option<&syn::WhereClause>,
	bounds: impl IntoIterator<Item = &'a TokenStream>,
) -> TokenStream {
	let bounds: Vec<&TokenStream> = bounds.into_iter().collect();

	match (where_clause, bounds.is_empty()) {
		(Some(existing), false) => {
			let predicates = existing.predicates.iter();
			quote! { where #(#predicates,)* #(#bounds,)* }
		}
		(Some(existing), true) => quote! { #existing },
		(None, false) => quote! { where #(#bounds,)* },
		(None, true) => quote! {},
	}
}

fn generics_with_lifetime(generics: &syn::Generics, lifetime: &syn::Lifetime) -> syn::Generics {
	let mut generics = generics.clone();
	generics.params.insert(0, syn::parse_quote!(#lifetime));
	generics
}

fn fresh_lifetime(generics: &syn::Generics, base: &str) -> syn::Lifetime {
	let mut candidate = base.to_owned();
	let mut suffix = 0_u32;

	while generics
		.lifetimes()
		.any(|parameter| parameter.lifetime.ident == candidate)
	{
		suffix += 1;
		candidate = format!("{base}_{suffix}");
	}

	syn::Lifetime::new(&format!("'{candidate}"), proc_macro2::Span::call_site())
}

fn fresh_ident(generics: &syn::Generics, base: &str) -> syn::Ident {
	let mut candidate = base.to_owned();
	let mut suffix = 0_u32;

	while generics
		.const_params()
		.any(|parameter| parameter.ident == candidate)
	{
		suffix += 1;
		candidate = format!("{base}_{suffix}");
	}

	syn::Ident::new(&candidate, proc_macro2::Span::call_site())
}

fn generic_marker_tokens(generics: &syn::Generics) -> (TokenStream, TokenStream) {
	let marker_types: Vec<TokenStream> = generics
		.params
		.iter()
		.filter_map(|parameter| {
			match parameter {
				syn::GenericParam::Lifetime(parameter) => {
					let lifetime = &parameter.lifetime;
					Some(quote! { &#lifetime () })
				}
				syn::GenericParam::Type(parameter) => {
					let ident = &parameter.ident;
					Some(quote! { *const #ident })
				}
				syn::GenericParam::Const(_) => None,
			}
		})
		.collect();

	if marker_types.is_empty() {
		return (TokenStream::new(), TokenStream::new());
	}

	(
		quote! {
			__pinapod_type_marker: core::marker::PhantomData<fn(#(#marker_types),*)>,
		},
		quote! {
			__pinapod_type_marker: core::marker::PhantomData,
		},
	)
}

/// Emits the decode of a header length prefix, widened to `usize` with `as`.
///
/// The `as usize` truncates on a 32-bit target for an eight-byte prefix, but
/// every context this expression is spliced into runs only after `validate`
/// accepted the same prefix, and `validate` decodes through
/// `__pinapod_decode_prefix`, which rejects a stored length wider than `usize`
/// with `usize::try_from` — matching the handwritten runtime's
/// `try_decode_len`. A truncating replay therefore never sees an out-of-range
/// value. Prefer keeping that coupling over adding a checked decode here: this
/// expression also feeds non-`Result` read accessors.
fn read_len_expr(len_name: &syn::Ident, pfx: usize) -> TokenStream {
	match pfx {
		1 => quote! { __hdr.#len_name[0] as usize },
		2 => quote! { u16::from_le_bytes(__hdr.#len_name) as usize },
		4 => quote! { u32::from_le_bytes(__hdr.#len_name) as usize },
		8 => quote! { u64::from_le_bytes(__hdr.#len_name) as usize },
		_ => unreachable!("invalid PFX: {}", pfx),
	}
}

/// Emits the tail-end sum `offset + len` without an overflow check when the
/// prefix width makes the sum provably total on every pointer width.
///
/// For one- and two-byte prefixes the stored length is bounded by `u16::MAX`,
/// and the running offset is bounded by the account slice length, which Rust
/// guarantees is at most `isize::MAX`, so the sum cannot wrap. The subsequent
/// slice `get` still enforces the offset-plus-length bound. Four-byte prefixes
/// keep the checked form: on 32-bit targets the stored length may decode to
/// `u32::MAX`, which exceeds `isize::MAX`, so a plain sum could wrap before
/// `get` runs. Eight-byte prefixes keep the checked form because the stored
/// length may approach `usize::MAX`.
fn bounded_tail_end_expr(offset: TokenStream, len: TokenStream, pfx: usize) -> TokenStream {
	if pfx <= 2 {
		quote! { #offset + #len }
	} else {
		quote! { __pinapod_checked_add(#offset, #len)? }
	}
}

/// Emits `count * size_of::<T>()` without an overflow check for one- and
/// two-byte prefixes.
///
/// The emitted capacity check for the tail proves
/// `max <= isize::MAX / size_of::<T>()` at compile time (division form, so
/// const evaluation cannot overflow even where `max` saturates `usize`), and
/// every caller rejects `count > max` before this expression, so the product
/// cannot overflow. Wider prefixes keep the checked form because their stored
/// lengths may saturate `usize` (or exceed it on 32-bit targets).
fn bounded_byte_len_expr(count: TokenStream, mapped_elem: &TokenStream, pfx: usize) -> TokenStream {
	if pfx <= 2 {
		quote! { #count * core::mem::size_of::<#mapped_elem>() }
	} else {
		quote! { __pinapod_checked_mul(#count, core::mem::size_of::<#mapped_elem>())? }
	}
}

/// Emits statements binding `target` to the length prefix stored in `data` at
/// `offset` without the runtime-width helper.
///
/// For one- and two-byte prefixes a single compare proves the prefix is in
/// bounds (the running offset is bounded by the account slice, so the sum
/// cannot overflow), after which the constant-width decode reads bytes
/// directly. Four- and eight-byte prefixes keep `__pinapod_read_prefix`,
/// whose checked bounds and `usize::try_from` rejection of lengths wider
/// than `usize` remain load-bearing.
fn bounded_read_prefix_stmt(offset: TokenStream, target: TokenStream, pfx: usize) -> TokenStream {
	if pfx <= 2 {
		let read = read_data_len_expr(quote! { data }, offset.clone(), pfx);
		quote! {
			if #offset + #pfx > data.len() {
				return Err(pinapod::PinaPodError::BufferTooSmall);
			}

			let #target = #read;
		}
	} else {
		quote! { let #target = __pinapod_read_prefix(data, #offset, #pfx)?; }
	}
}

fn read_self_data_len_expr(offset: TokenStream, pfx: usize) -> TokenStream {
	read_data_len_expr(quote! { self.data }, offset, pfx)
}

fn read_data_len_expr(data: TokenStream, offset: TokenStream, pfx: usize) -> TokenStream {
	match pfx {
		1 => quote! { unsafe { *#data.as_ptr().add(#offset) as usize } },
		2 => {
			quote! {
				unsafe {
					u16::from_le_bytes(*(#data.as_ptr().add(#offset) as *const [u8; 2])) as usize
				}
			}
		}
		4 => {
			quote! {
				unsafe {
					u32::from_le_bytes(*(#data.as_ptr().add(#offset) as *const [u8; 4])) as usize
				}
			}
		}
		8 => {
			quote! {
				unsafe {
					u64::from_le_bytes(*(#data.as_ptr().add(#offset) as *const [u8; 8])) as usize
				}
			}
		}
		_ => unreachable!("invalid PFX: {}", pfx),
	}
}

fn old_option_string_size_expr(
	tag_name: &syn::Ident,
	pfx: usize,
	offset: TokenStream,
) -> TokenStream {
	quote! {
		match __hdr.#tag_name[0] {
			0 => 0,
			1 => {
				let __byte_len = __pinapod_read_prefix(self.data, #offset, #pfx)?;
				let __encoded_len = __pinapod_checked_add(#pfx, __byte_len)?;
				let __end = __pinapod_checked_add(#offset, __encoded_len)?;
				if __end > self.total_len {
					return Err(pinapod::PinaPodError::BufferTooSmall);
				}

				__encoded_len
			}
			_ => return Err(pinapod::PinaPodError::InvalidTag),
		}
	}
}

fn old_option_vec_size_expr(
	tag_name: &syn::Ident,
	pfx: usize,
	offset: TokenStream,
	mapped_elem: &TokenStream,
) -> TokenStream {
	quote! {
		match __hdr.#tag_name[0] {
			0 => 0,
			1 => {
				let __count = __pinapod_read_prefix(self.data, #offset, #pfx)?;
				let __byte_len = __pinapod_checked_mul(
					__count,
					core::mem::size_of::<#mapped_elem>(),
				)?;
				let __encoded_len = __pinapod_checked_add(#pfx, __byte_len)?;
				let __end = __pinapod_checked_add(#offset, __encoded_len)?;
				if __end > self.total_len {
					return Err(pinapod::PinaPodError::BufferTooSmall);
				}

				__encoded_len
			}
			_ => return Err(pinapod::PinaPodError::InvalidTag),
		}
	}
}

fn tail_pfx(kind: &FieldKind) -> usize {
	match kind {
		FieldKind::Tail(tail) => tail.payload().pfx(),
		_ => unreachable!(),
	}
}

/// Emits statements that advance `__offset` from the header size to the start
/// of tail `target_index`, reading each preceding tail's stored prefix.
///
/// The arithmetic is deliberately unchecked, and its license is the
/// validate-before-use coupling stated once here: every context these
/// statements are spliced into — read accessors and the projected-size
/// steps — only runs on bytes that a constructor (`Ref::new`, `Mut::new`,
/// or a patch preflight) already passed through `validate`. `validate` proves, with the checked helpers and in the same
/// field order, that every tail's end offset is at most `data.len()`, which
/// Rust bounds by `isize::MAX`. Because every summand here is non-negative and
/// the accessor's total equals the total `validate` proved in bounds, no
/// intermediate sum can exceed that total, so replaying the walk on the same
/// bytes cannot overflow — including the `pfx + payload` sums this walk
/// associates differently from `validate`'s `offset + pfx` then `+ payload`.
/// `Ref` and `Mut` keep their `data` and length fields private and are
/// constructible only through those validating constructors, so no accessor
/// can run ahead of validation.
///
/// Any edit that reorders validation, exposes a pre-validation constructor,
/// or lets the two walks disagree about a tail's end must re-derive this
/// argument; the checked forms in `validate` are the ones that prove it.
fn compute_offset_tokens(
	header_ty: &TokenStream,
	tail_fields: &[&crate::schema::SchemaField],
	target_index: usize,
) -> TokenStream {
	let header_size = quote! { core::mem::size_of::<#header_ty>() };
	let mut steps = Vec::new();

	for f in &tail_fields[..target_index] {
		let len_name = format_ident!("__{}_len", f.name);
		let pfx = tail_pfx(&f.kind);
		let read_len = read_len_expr(&len_name, pfx);

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { .. },
			}) => {
				steps.push(quote! {
					// Plain arithmetic: `validate` proved this length fits the
					// slice with checked math, in the same operand order.
					__offset += #read_len;
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, .. },
			}) => {
				let count_name = format_ident!("__{}_offset_count", f.name);
				let mapped_elem = map_to_pod_type(elem);
				steps.push(quote! {
					let #count_name = #read_len;
					// Plain arithmetic: `validate` proved this count times the
					// element size fits the slice with checked math, in the
					// same operand order.
					__offset += #count_name * core::mem::size_of::<#mapped_elem>();
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { pfx, .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", f.name);
				let read_len = read_self_data_len_expr(quote! { __offset }, *pfx);
				steps.push(quote! {
					if __hdr.#tag_name[0] != 0 {
						// Plain arithmetic: `validate` proved this prefix and
						// payload fit the slice with checked math, in the same
						// operand order.
						let __byte_len = #read_len;
						__offset += #pfx + __byte_len;
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, pfx, .. },
			}) => {
				let tag_name = format_ident!("__{}_tag", f.name);
				let mapped_elem = map_to_pod_type(elem);
				let read_len = read_self_data_len_expr(quote! { __offset }, *pfx);
				steps.push(quote! {
					if __hdr.#tag_name[0] != 0 {
						// Plain arithmetic: `validate` proved this prefix and
						// payload fit the slice with checked math, in the same
						// operand order.
						let __count = #read_len;
						__offset += #pfx + __count * core::mem::size_of::<#mapped_elem>();
					}
				});
			}
			_ => unreachable!(),
		}
	}

	quote! {
		let mut __offset = #header_size;
		#( #steps )*
	}
}

// ---------------------------------------------------------------------------
// Descriptor-driven compact code generator
// ---------------------------------------------------------------------------

/// Generate the compact-layout companion surface backed by the shared
/// `pinapod::descriptor` engine.
///
/// Non-generic schemas emit `const __DESC: CompactSchemaDesc<'static>` into
/// `.rodata` via `core::mem::offset_of!`. Generic schemas assemble
/// `CompactSchemaDesc<'_>` on the stack so type, const, and lifetime generics
/// work without const-item restrictions.
pub fn generate_descriptor(schema: &Schema) -> TokenStream {
	let struct_name = &schema.name;
	let vis = &schema.vis;
	let module_name = format_ident!("__pinapod_compact_{}", struct_name);
	let header_name = format_ident!("{}Header", struct_name);
	let ref_name = format_ident!("{}Ref", struct_name);
	let mut_name = format_ident!("{}Mut", struct_name);
	let patch_name = format_ident!("{}Patch", struct_name);
	let (_, ty_generics, _) = schema.generics.split_for_impl();

	let header_ty = quote! { #header_name #ty_generics };

	let header_ts = generate_header(schema, &header_name);
	let (desc_items, desc_binding) = generate_descriptor_table(schema, &header_ty);
	let trait_impl_ts =
		generate_descriptor_trait_impl(schema, &header_ty, &ref_name, &desc_binding);
	let ref_ts = generate_descriptor_ref(schema, &header_ty, &ref_name, &desc_binding);
	let mut_ts = generate_descriptor_mut_stub(schema, &ref_name, &mut_name);
	let patch_ts =
		generate_descriptor_patch(schema, &header_ty, &ref_name, &patch_name, &desc_binding);
	let diagnose_ts = generate_descriptor_diagnose(schema, &header_ty, &desc_binding);
	let allow_large_stack = crate::host_allow_large_stack_frames();

	quote! {
		#[doc(hidden)]
		#[allow(dead_code, non_snake_case, unused_imports)]
		#allow_large_stack
		mod #module_name {
			use super::*;

			use ::core::option::Option::{self, None, Some};
			use ::core::result::Result::{self, Err, Ok};
			use ::core::primitive::{bool, isize, str, u8, u16, u32, u64, usize};

			const fn __pinapod_gcd(mut left: usize, mut right: usize) -> usize {
				while right != 0 {
					let remainder = left % right;
					left = right;
					right = remainder;
				}

				left
			}

			#header_ts
			#desc_items
			#trait_impl_ts
			#ref_ts
			#mut_ts
			#patch_ts
			#diagnose_ts
		}

		#[allow(unused_imports)]
		#vis use #module_name::{#header_name, #patch_name, #ref_name};
	}
}

fn generate_descriptor_table(
	schema: &Schema,
	header_ty: &TokenStream,
) -> (TokenStream, TokenStream) {
	let struct_name = &schema.name;
	let (_, ty_generics, _) = schema.generics.split_for_impl();

	let tail_descs: Vec<TokenStream> = schema
		.tail_fields()
		.map(|f| {
			let fname = &f.name;

			match &f.kind {
				FieldKind::Tail(TailField::Segment {
					presence: TailPresence::Always,
					payload: TailPayload::String { max, pfx },
				}) => {
					let len_name = format_ident!("__{}_len", fname);
					let pfx_u8 = *pfx as u8;
					quote! {
						pinapod::descriptor::CompactTailDesc {
							kind: pinapod::descriptor::TailKind::String,
							hdr_offset: ::core::mem::offset_of!(#header_ty, #len_name),
							pfx: #pfx_u8,
							max: #max as usize,
							elem_size: 1,
							validate_elems: None,
						}
					}
				}
				FieldKind::Tail(TailField::Segment {
					presence: TailPresence::Always,
					payload: TailPayload::Vec { elem, max, pfx },
				}) => {
					let len_name = format_ident!("__{}_len", fname);
					let mapped_elem = map_to_pod_type(elem);
					let pfx_u8 = *pfx as u8;
					quote! {
						pinapod::descriptor::CompactTailDesc {
							kind: pinapod::descriptor::TailKind::Vec,
							hdr_offset: ::core::mem::offset_of!(#header_ty, #len_name),
							pfx: #pfx_u8,
							max: #max as usize,
							elem_size: ::core::mem::size_of::<#mapped_elem>(),
							validate_elems: if <#mapped_elem as pinapod::ZcValidate>::TRIVIALLY_VALID {
								None
							} else {
								Some(
									pinapod::traits::validate_elem_slice_bytes::<#mapped_elem>
										as fn(&[u8], usize) -> Result<(), pinapod::PinaPodError>,
								)
							},
						}
					}
				}
				FieldKind::Tail(TailField::Segment {
					presence: TailPresence::OptionTag,
					payload: TailPayload::String { max, pfx },
				}) => {
					let tag_name = format_ident!("__{}_tag", fname);
					let pfx_u8 = *pfx as u8;
					quote! {
						pinapod::descriptor::CompactTailDesc {
							kind: pinapod::descriptor::TailKind::OptionString,
							hdr_offset: ::core::mem::offset_of!(#header_ty, #tag_name),
							pfx: #pfx_u8,
							max: #max as usize,
							elem_size: 1,
							validate_elems: None,
						}
					}
				}
				FieldKind::Tail(TailField::Segment {
					presence: TailPresence::OptionTag,
					payload: TailPayload::Vec { elem, max, pfx },
				}) => {
					let tag_name = format_ident!("__{}_tag", fname);
					let mapped_elem = map_to_pod_type(elem);
					let pfx_u8 = *pfx as u8;
					quote! {
						pinapod::descriptor::CompactTailDesc {
							kind: pinapod::descriptor::TailKind::OptionVec,
							hdr_offset: ::core::mem::offset_of!(#header_ty, #tag_name),
							pfx: #pfx_u8,
							max: #max as usize,
							elem_size: ::core::mem::size_of::<#mapped_elem>(),
							validate_elems: if <#mapped_elem as pinapod::ZcValidate>::TRIVIALLY_VALID {
								None
							} else {
								Some(
									pinapod::traits::validate_elem_slice_bytes::<#mapped_elem>
										as fn(&[u8], usize) -> Result<(), pinapod::PinaPodError>,
								)
							},
						}
					}
				}
				_ => unreachable!(),
			}
		})
		.collect();

	let validate_header_expr = quote! {
		if <#header_ty as pinapod::ZcValidate>::TRIVIALLY_VALID {
			None
		} else {
			Some(
				pinapod::traits::validate_header_bytes::<#header_ty>
					as fn(&[u8]) -> Result<(), pinapod::PinaPodError>,
			)
		}
	};

	if schema.generics.params.is_empty() {
		let desc_items = quote! {
			const __PINAPOD_TAILS: &[pinapod::descriptor::CompactTailDesc] = &[
				#( #tail_descs, )*
			];

			const __DESC: pinapod::descriptor::CompactSchemaDesc<'static> =
				pinapod::descriptor::CompactSchemaDesc {
					header_size: ::core::mem::size_of::<#header_ty>(),
					min_size: ::core::mem::size_of::<#header_ty>(),
					max_size: <#struct_name as pinapod::PinaPodCompact>::MAX_SIZE,
					tail_alignment: <#struct_name as pinapod::PinaPodCompact>::TAIL_ALIGNMENT,
					validate_header: #validate_header_expr,
					tails: __PINAPOD_TAILS,
				};
		};
		let desc_binding = quote! {
			let __pinapod_desc = &__DESC;
		};
		(desc_items, desc_binding)
	} else {
		let tail_count = tail_descs.len();
		let desc_binding = quote! {
			let __pinapod_tails: [pinapod::descriptor::CompactTailDesc; #tail_count] = [
				#( #tail_descs, )*
			];
			let __pinapod_desc = &pinapod::descriptor::CompactSchemaDesc {
				header_size: ::core::mem::size_of::<#header_ty>(),
				min_size: ::core::mem::size_of::<#header_ty>(),
				max_size: <#struct_name #ty_generics as pinapod::PinaPodCompact>::MAX_SIZE,
				tail_alignment: <#struct_name #ty_generics as pinapod::PinaPodCompact>::TAIL_ALIGNMENT,
				validate_header: #validate_header_expr,
				tails: &__pinapod_tails,
			};
		};
		(TokenStream::new(), desc_binding)
	}
}

fn generate_descriptor_trait_impl(
	schema: &Schema,
	header_ty: &TokenStream,
	ref_name: &syn::Ident,
	desc_binding: &TokenStream,
) -> TokenStream {
	let struct_name = &schema.name;
	let (impl_generics, ty_generics, where_clause) = schema.generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let max_size = compact_max_size(schema, header_ty);
	let tail_alignment = compact_tail_alignment(schema);
	let elided_lifetime: syn::Lifetime = syn::parse_quote!('_);
	let ref_elided_ty = type_with_leading_lifetime(ref_name, &schema.generics, &elided_lifetime);
	let schema_proofs = build_schema_proofs(schema);
	let size_ident = fresh_ident(&schema.generics, "size");

	quote! {
		impl #impl_generics pinapod::PinaPod for #struct_name #ty_generics #where_clause_with_bounds {}

		unsafe impl #impl_generics pinapod::PinaPodCompact for #struct_name #ty_generics #where_clause_with_bounds {
			type Header = #header_ty;
			const MIN_SIZE: usize = ::core::mem::size_of::<#header_ty>();
			const MAX_SIZE: usize = #max_size;
			const TAIL_ALIGNMENT: usize = #tail_alignment;
			const HEADER_SIZE: usize = ::core::mem::size_of::<#header_ty>();

			#[inline]
			fn validate_storage_len(#size_ident: usize) -> Result<(), pinapod::PinaPodError> {
				#desc_binding
				pinapod::descriptor::validate_storage_len(__pinapod_desc, #size_ident)
			}

			#[inline]
			fn validate(data: &[u8]) -> Result<(), pinapod::PinaPodError> {
				#( #schema_proofs )*
				<#ref_elided_ty as __PinaPodRefInternal>::validate_with_len(data).map(|_| ())
			}

			#[inline]
			fn validate_layout(data: &[u8]) -> Result<(), pinapod::PinaPodError> {
				#desc_binding
				pinapod::descriptor::validate_layout(__pinapod_desc, data)
			}
		}
	}
}

fn generate_descriptor_ref(
	schema: &Schema,
	header_ty: &TokenStream,
	ref_name: &syn::Ident,
	desc_binding: &TokenStream,
) -> TokenStream {
	let struct_name = &schema.name;
	let (_, struct_ty_generics, where_clause) = schema.generics.split_for_impl();
	let data_lifetime = fresh_lifetime(&schema.generics, "__pinapod_data");
	let ref_generics = generics_with_lifetime(&schema.generics, &data_lifetime);
	let (ref_impl_generics, ref_ty_generics, _) = ref_generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let (marker_field, marker_init) = generic_marker_tokens(&schema.generics);

	let tail_fields: Vec<_> = schema.tail_fields().collect();
	let tail_pod_types: Vec<_> = tail_fields
		.iter()
		.filter_map(|field| {
			match &field.kind {
				FieldKind::Tail(TailField::Segment {
					payload: TailPayload::Vec { elem, .. },
					..
				}) => Some(map_to_pod_type(elem)),
				_ => None,
			}
		})
		.collect();

	let mut accessors = Vec::new();

	for (i, f) in tail_fields.iter().enumerate() {
		let fname = &f.name;

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { .. },
			}) => {
				accessors.push(quote! {
					/// The active string bytes of this tail field.
					#[inline]
					pub fn #fname(&self) -> &#data_lifetime str {
						#desc_binding
						let (__offset, __byte_len) =
							pinapod::descriptor::tail_range(__pinapod_desc, self.data, #i)
								.unwrap_or((0, 0));
						unsafe {
							let __ptr = self.data.as_ptr().add(__offset);
							let __slice = ::core::slice::from_raw_parts(__ptr, __byte_len);
							::core::str::from_utf8_unchecked(__slice)
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, .. },
			}) => {
				let mapped_elem = map_to_pod_type(elem);
				accessors.push(quote! {
					/// The active elements of this tail field.
					#[inline]
					pub fn #fname(&self) -> &#data_lifetime [#mapped_elem] {
						#desc_binding
						let (__offset, __count) =
							pinapod::descriptor::tail_range(__pinapod_desc, self.data, #i)
								.unwrap_or((0, 0));
						unsafe {
							let __ptr = self.data.as_ptr().add(__offset) as *const #mapped_elem;
							::core::slice::from_raw_parts(__ptr, __count)
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { .. },
			}) => {
				accessors.push(quote! {
					/// The active string bytes, or `None` when the option tag is
					/// absent.
					#[inline]
					pub fn #fname(&self) -> Option<&#data_lifetime str> {
						#desc_binding
						let (__offset, __byte_len) =
							pinapod::descriptor::tail_range(__pinapod_desc, self.data, #i)?;
						unsafe {
							let __ptr = self.data.as_ptr().add(__offset);
							let __slice = ::core::slice::from_raw_parts(__ptr, __byte_len);
							Some(::core::str::from_utf8_unchecked(__slice))
						}
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, .. },
			}) => {
				let mapped_elem = map_to_pod_type(elem);
				accessors.push(quote! {
					/// The active elements, or `None` when the option tag is
					/// absent.
					#[inline]
					pub fn #fname(&self) -> Option<&#data_lifetime [#mapped_elem]> {
						#desc_binding
						let (__offset, __count) =
							pinapod::descriptor::tail_range(__pinapod_desc, self.data, #i)?;
						unsafe {
							let __ptr = self.data.as_ptr().add(__offset) as *const #mapped_elem;
							Some(::core::slice::from_raw_parts(__ptr, __count))
						}
					}
				});
			}
			_ => unreachable!(),
		}
	}

	let mut to_native_inits: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			let ty = &f.ty;
			quote! { #name: <#ty as pinapod::FromZc>::from_zc(&self.header().#name)?, }
		})
		.collect();

	let mut eq_checks: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			quote! { self.header().#name == other.header().#name }
		})
		.collect();

	let mut hash_stmts: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			quote! { self.header().#name.hash(state); }
		})
		.collect();

	let mut debug_fields: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			quote! { .field(stringify!(#name), &self.header().#name) }
		})
		.collect();

	for f in schema.tail_fields() {
		let fname = &f.name;
		let declared = &f.ty;

		match &f.kind {
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { .. },
			}) => {
				to_native_inits.push(quote! {
					#fname: {
						let mut value = <#declared as ::core::default::Default>::default();
						value.try_set(self.#fname())?;
						value
					},
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { .. },
			}) => {
				to_native_inits.push(quote! {
					#fname: {
						let mut value = <#declared as ::core::default::Default>::default();
						value.try_set_from_slice(self.#fname())?;
						value
					},
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { .. },
			}) => {
				let inner = option_inner_type(declared);
				to_native_inits.push(quote! {
					#fname: match self.#fname() {
						Some(value) => {
							let mut field = <#inner as ::core::default::Default>::default();
							field.try_set(value)?;
							Some(field)
						}
						None => None,
					},
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { .. },
			}) => {
				let inner = option_inner_type(declared);
				to_native_inits.push(quote! {
					#fname: match self.#fname() {
						Some(value) => {
							let mut field = <#inner as ::core::default::Default>::default();
							field.try_set_from_slice(value)?;
							Some(field)
						}
						None => None,
					},
				});
			}
			_ => unreachable!(),
		}

		eq_checks.push(quote! { self.#fname() == other.#fname() });
		hash_stmts.push(quote! { self.#fname().hash(state); });
		debug_fields.push(quote! { .field(stringify!(#fname), &self.#fname()) });
	}

	let compose_where = |extra: Vec<TokenStream>| -> TokenStream {
		let mut predicates = match where_clause {
			Some(existing) => {
				existing
					.predicates
					.iter()
					.map(|predicate| quote! { #predicate })
					.collect::<Vec<_>>()
			}
			None => Vec::new(),
		};

		predicates.extend(bounds.iter().cloned());
		predicates.extend(extra);

		if predicates.is_empty() {
			return quote! {};
		}

		quote! { where #(#predicates,)* }
	};

	let inline_pods: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| map_to_pod_type(&f.ty))
		.collect();

	let value_bound = |trait_path: TokenStream| -> Vec<TokenStream> {
		inline_pods
			.iter()
			.chain(tail_pod_types.iter())
			.map(|pod| quote! { #pod: #trait_path })
			.collect()
	};

	let ref_partial_eq_where = compose_where(value_bound(quote! { ::core::cmp::PartialEq }));
	let ref_eq_where = compose_where(value_bound(quote! { ::core::cmp::Eq }));
	let ref_hash_where = compose_where(value_bound(quote! { ::core::hash::Hash }));
	let ref_debug_where = compose_where(value_bound(quote! { ::core::fmt::Debug }));
	let ref_to_native_where = compose_where(
		schema
			.inline_fields()
			.map(|f| {
				let ty = &f.ty;
				quote! { #ty: pinapod::FromZc }
			})
			.collect(),
	);
	let struct_name_literal = struct_name.to_string();

	quote! {
		pub struct #ref_name #ref_generics #where_clause_with_bounds {
			data: &#data_lifetime [u8],
			encoded_len: usize,
			__pinapod_borrow_marker: ::core::marker::PhantomData<
				&#data_lifetime (#header_ty, #(#tail_pod_types,)*)
			>,
			#marker_field
		}

		impl #ref_impl_generics ::core::ops::Deref for #ref_name #ref_ty_generics #where_clause_with_bounds {
			type Target = #header_ty;
			#[inline(always)]
			fn deref(&self) -> &#header_ty {
				self.header()
			}
		}

		trait __PinaPodRefInternal {
			fn validate_with_len(data: &[u8]) -> Result<usize, pinapod::PinaPodError>;
		}

		impl #ref_impl_generics __PinaPodRefInternal for #ref_name #ref_ty_generics #where_clause_with_bounds {
			#[inline]
			fn validate_with_len(data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				#desc_binding
				pinapod::descriptor::validate_with_len(__pinapod_desc, data)
			}
		}

		impl #ref_impl_generics #ref_name #ref_ty_generics #where_clause_with_bounds {
			/// Validate `data` and return a read-only view over it.
			#[inline]
			pub fn new(data: &#data_lifetime [u8]) -> Result<Self, pinapod::PinaPodError> {
				let encoded_len = <Self as __PinaPodRefInternal>::validate_with_len(data)?;
				Ok(Self {
					data,
					encoded_len,
					__pinapod_borrow_marker: ::core::marker::PhantomData,
					#marker_init
				})
			}

			#[inline(always)]
			fn header(&self) -> &#data_lifetime #header_ty {
				unsafe { &*(self.data.as_ptr() as *const #header_ty) }
			}

			/// The encoded length of the active value, excluding spare capacity.
			#[inline(always)]
			pub fn encoded_len(&self) -> usize {
				self.encoded_len
			}

			/// The physical allocation length the view was built from.
			#[inline(always)]
			pub fn storage_len(&self) -> usize {
				self.data.len()
			}

			/// The bytes a compact update may still claim without a resize.
			#[inline(always)]
			pub fn spare_capacity(&self) -> usize {
				self.data.len() - self.encoded_len
			}

			#( #accessors )*
		}

		impl #ref_impl_generics #ref_name #ref_ty_generics #ref_to_native_where {
			/// Materialize the declared schema type from this view.
			#[inline]
			pub fn to_native(
				&self,
			) -> Result<#struct_name #struct_ty_generics, pinapod::PinaPodError> {
				Ok(#struct_name {
					#( #to_native_inits )*
				})
			}
		}

		impl #ref_impl_generics ::core::cmp::PartialEq for #ref_name #ref_ty_generics #ref_partial_eq_where {
			fn eq(&self, other: &Self) -> bool {
				true
				#(&& #eq_checks)*
			}
		}

		impl #ref_impl_generics ::core::cmp::Eq for #ref_name #ref_ty_generics #ref_eq_where {}

		impl #ref_impl_generics ::core::hash::Hash for #ref_name #ref_ty_generics #ref_hash_where {
			fn hash<__State: ::core::hash::Hasher>(&self, state: &mut __State) {
				#( #hash_stmts )*
			}
		}

		impl #ref_impl_generics ::core::fmt::Debug for #ref_name #ref_ty_generics #ref_debug_where {
			fn fmt(&self, formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
				formatter
					.debug_struct(#struct_name_literal)
					#( #debug_fields )*
					.finish()
			}
		}
	}
}

/// Private stub preserving the module-private `*Mut` type contract without
/// emitting unused staged-commit codegen.
fn generate_descriptor_mut_stub(
	schema: &Schema,
	ref_name: &syn::Ident,
	mut_name: &syn::Ident,
) -> TokenStream {
	let (_, _, where_clause) = schema.generics.split_for_impl();
	let data_lifetime = fresh_lifetime(&schema.generics, "__pinapod_data");
	let mut_generics = generics_with_lifetime(&schema.generics, &data_lifetime);
	let (mut_impl_generics, mut_ty_generics, _) = mut_generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let elided_lifetime: syn::Lifetime = syn::parse_quote!('_);
	let ref_elided_ty = type_with_leading_lifetime(ref_name, &schema.generics, &elided_lifetime);
	let (marker_field, marker_init) = generic_marker_tokens(&schema.generics);

	quote! {
		struct #mut_name #mut_generics #where_clause_with_bounds {
			data: &#data_lifetime mut [u8],
			#marker_field
		}

		impl #mut_impl_generics #mut_name #mut_ty_generics #where_clause_with_bounds {
			#[inline]
			pub fn new(data: &#data_lifetime mut [u8]) -> Result<Self, pinapod::PinaPodError> {
				let _ = <#ref_elided_ty as __PinaPodRefInternal>::validate_with_len(data)?;
				Ok(Self {
					data,
					#marker_init
				})
			}
		}
	}
}

fn generate_descriptor_patch(
	schema: &Schema,
	header_ty: &TokenStream,
	ref_name: &syn::Ident,
	patch_name: &syn::Ident,
	desc_binding: &TokenStream,
) -> TokenStream {
	let struct_name = &schema.name;
	let patch_lifetime = fresh_lifetime(&schema.generics, "__pinapod_patch");
	let call_lifetime = fresh_lifetime(&schema.generics, "__pinapod_call");
	let patch_generics = generics_with_lifetime(&schema.generics, &patch_lifetime);
	let (patch_impl_generics, patch_ty_generics, patch_where_clause) =
		patch_generics.split_for_impl();
	let (impl_generics, ty_generics, where_clause) = schema.generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let patch_where_clause_with_bounds =
		where_clause_with_bounds(patch_where_clause, bounds.iter());
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let patch_call_ty = type_with_leading_lifetime(patch_name, &schema.generics, &call_lifetime);
	let ref_call_ty = type_with_leading_lifetime(ref_name, &schema.generics, &call_lifetime);
	let elided_lifetime: syn::Lifetime = syn::parse_quote!('_);
	let patch_elided_ty =
		type_with_leading_lifetime(patch_name, &schema.generics, &elided_lifetime);
	let (marker_field, marker_init) = generic_marker_tokens(&schema.generics);

	let mut fields = Vec::new();
	let mut field_inits = Vec::new();
	let mut builders = Vec::new();
	let mut inline_input_validations = Vec::new();
	let mut init_inline_writes = Vec::new();
	let mut tail_edit_exprs = Vec::new();

	for field in &schema.fields {
		if field.skip_patch {
			if matches!(field.kind, FieldKind::Tail(_)) {
				tail_edit_exprs.push(quote! { pinapod::descriptor::TailEdit::Keep });
			}

			continue;
		}

		let name = &field.name;
		field_inits.push(quote! { #name: None });

		match &field.kind {
			FieldKind::Inline => {
				let pod_ty = map_to_pod_type(&field.ty);
				fields.push(quote! { #name: Option<#pod_ty> });

				if let Some(inner) = option_inner_type(&field.ty) {
					builders.push(quote! {
						#[inline(always)]
						pub fn #name(
							mut self,
							value: impl pinapod::traits::IntoPodOption<#inner>,
						) -> Self {
							self.#name = Some(
								pinapod::traits::IntoPodOption::into_pod_option(value),
							);
							self
						}
					});
				} else if let syn::Type::Array(array) = &field.ty {
					let element = &array.elem;
					let length = &array.len;
					builders.push(quote! {
						#[inline(always)]
						pub fn #name(
							mut self,
							value: impl pinapod::traits::IntoPodArray<#element, #length>,
						) -> Self {
							self.#name = Some(
								pinapod::traits::IntoPodArray::into_pod_array(value),
							);
							self
						}
					});
				} else {
					builders.push(quote! {
						#[inline(always)]
						pub fn #name(mut self, value: impl Into<#pod_ty>) -> Self {
							self.#name = Some(value.into());
							self
						}
					});
				}

				inline_input_validations.push(quote! {
					if let Some(value) = &self.#name {
						<#pod_ty as pinapod::ZcValidate>::validate_ref(value)?;
					}
				});
				init_inline_writes.push(quote! {
					if let Some(value) = self.#name {
						__hdr.#name = value;
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::String { .. },
			}) => {
				fields.push(quote! { #name: Option<&#patch_lifetime str> });
				builders.push(quote! {
					#[inline(always)]
					pub fn #name(mut self, value: &#patch_lifetime str) -> Self {
						self.#name = Some(value);
						self
					}
				});
				tail_edit_exprs.push(quote! {
					match self.#name {
						Some(value) => pinapod::descriptor::TailEdit::Replace {
							bytes: value.as_bytes(),
							count: value.len(),
						},
						None => pinapod::descriptor::TailEdit::Keep,
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::Always,
				payload: TailPayload::Vec { elem, .. },
			}) => {
				let mapped_elem = map_to_pod_type(elem);
				let replace = format_ident!("replace_{}", name);
				fields.push(quote! { #name: Option<&#patch_lifetime [#mapped_elem]> });
				builders.push(quote! {
					#[inline(always)]
					pub fn #replace(mut self, value: &#patch_lifetime [#mapped_elem]) -> Self {
						self.#name = Some(value);
						self
					}
				});
				tail_edit_exprs.push(quote! {
					match self.#name {
						Some(value) => pinapod::descriptor::TailEdit::Replace {
							bytes: unsafe { pinapod::traits::elem_slice_as_bytes(value) },
							count: value.len(),
						},
						None => pinapod::descriptor::TailEdit::Keep,
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::String { .. },
			}) => {
				fields.push(quote! { #name: Option<Option<&#patch_lifetime str>> });
				builders.push(quote! {
					#[inline(always)]
					pub fn #name(mut self, value: Option<&#patch_lifetime str>) -> Self {
						self.#name = Some(value);
						self
					}
				});
				tail_edit_exprs.push(quote! {
					match self.#name {
						Some(Some(value)) => pinapod::descriptor::TailEdit::Replace {
							bytes: value.as_bytes(),
							count: value.len(),
						},
						Some(None) => pinapod::descriptor::TailEdit::Clear,
						None => pinapod::descriptor::TailEdit::Keep,
					}
				});
			}
			FieldKind::Tail(TailField::Segment {
				presence: TailPresence::OptionTag,
				payload: TailPayload::Vec { elem, .. },
			}) => {
				let mapped_elem = map_to_pod_type(elem);
				let replace = format_ident!("replace_{}", name);
				fields.push(quote! { #name: Option<Option<&#patch_lifetime [#mapped_elem]>> });
				builders.push(quote! {
					#[inline(always)]
					pub fn #replace(
						mut self,
						value: Option<&#patch_lifetime [#mapped_elem]>,
					) -> Self {
						self.#name = Some(value);
						self
					}
				});
				tail_edit_exprs.push(quote! {
					match self.#name {
						Some(Some(value)) => pinapod::descriptor::TailEdit::Replace {
							bytes: unsafe { pinapod::traits::elem_slice_as_bytes(value) },
							count: value.len(),
						},
						Some(None) => pinapod::descriptor::TailEdit::Clear,
						None => pinapod::descriptor::TailEdit::Keep,
					}
				});
			}
		}
	}

	let tail_count = tail_edit_exprs.len();

	let validate_inline_method = if inline_input_validations.is_empty() {
		quote! {
			#[inline(always)]
			fn validate_inline(&self) -> Result<(), pinapod::PinaPodError> {
				Ok(())
			}
		}
	} else {
		quote! {
			#[inline(always)]
			fn validate_inline(&self) -> Result<(), pinapod::PinaPodError> {
				if <#header_ty as pinapod::ZcValidate>::TRIVIALLY_VALID {
					return Ok(());
				}

				#( #inline_input_validations )*
				Ok(())
			}
		}
	};

	let write_inline_method = if init_inline_writes.is_empty() {
		quote! {
			#[inline(always)]
			fn write_inline(&self, _data: &mut [u8]) {}
		}
	} else {
		quote! {
			#[inline(always)]
			fn write_inline(&self, __data: &mut [u8]) {
				let __hdr = unsafe { &mut *(__data.as_mut_ptr() as *mut #header_ty) };
				#( #init_inline_writes )*
			}
		}
	};

	let inherent = if schema.no_inherent {
		TokenStream::new()
	} else {
		quote! {
			impl #impl_generics #struct_name #ty_generics #where_clause_with_bounds {
				pub const HEADER_SIZE: usize =
					<Self as pinapod::PinaPodCompact>::HEADER_SIZE;
				pub const MIN_SIZE: usize =
					<Self as pinapod::PinaPodCompact>::MIN_SIZE;
				pub const MAX_SIZE: usize =
					<Self as pinapod::PinaPodCompact>::MAX_SIZE;
				pub const TAIL_ALIGNMENT: usize =
					<Self as pinapod::PinaPodCompact>::TAIL_ALIGNMENT;

				#[inline]
				pub fn read_prefix<#call_lifetime>(
					data: &#call_lifetime [u8],
				) -> Result<#ref_call_ty, pinapod::PinaPodError> {
					<#ref_call_ty>::new(data)
				}

				#[inline]
				pub fn updated_len(
					data: &[u8],
					patch: &#patch_elided_ty,
				) -> Result<usize, pinapod::PinaPodError> {
					patch.updated_len(data)
				}

				#[inline]
				pub fn update<#call_lifetime>(
					data: &#call_lifetime mut [u8],
					patch: &#call_lifetime #patch_call_ty,
				) -> Result<usize, pinapod::PinaPodError> {
					patch.update(data)
				}

				#[inline]
				pub fn initialize<#call_lifetime>(
					data: &#call_lifetime mut [u8],
					patch: &#call_lifetime #patch_call_ty,
				) -> Result<usize, pinapod::PinaPodError> {
					patch.initialize(data)
				}
			}
		}
	};

	quote! {
		pub struct #patch_name #patch_generics #patch_where_clause_with_bounds {
			#( #fields, )*
			__pinapod_lifetime: ::core::marker::PhantomData<&#patch_lifetime ()>,
			#marker_field
		}

		trait __PinaPodPatchInternal {
			fn validate_inline(&self) -> Result<(), pinapod::PinaPodError>;
			fn write_inline(&self, data: &mut [u8]);
			fn tail_edits(&self) -> [pinapod::descriptor::TailEdit<'_>; #tail_count];
			fn preflight_lens(&self, data: &[u8]) -> Result<(usize, usize), pinapod::PinaPodError>;
		}

		impl #patch_impl_generics __PinaPodPatchInternal for #patch_name #patch_ty_generics #patch_where_clause_with_bounds {
			#validate_inline_method
			#write_inline_method

			#[inline(always)]
			fn tail_edits(&self) -> [pinapod::descriptor::TailEdit<'_>; #tail_count] {
				[ #( #tail_edit_exprs, )* ]
			}

			#[inline]
			fn preflight_lens(&self, data: &[u8]) -> Result<(usize, usize), pinapod::PinaPodError> {
				#desc_binding
				<Self as __PinaPodPatchInternal>::validate_inline(self)?;
				let __edits = <Self as __PinaPodPatchInternal>::tail_edits(self);
				pinapod::descriptor::preflight_lens(__pinapod_desc, data, &__edits, None)
			}
		}

		impl #patch_impl_generics #patch_name #patch_ty_generics #patch_where_clause_with_bounds {
			/// An empty patch; every field stays at its stored value.
			#[inline(always)]
			pub fn new() -> Self {
				Self {
					#( #field_inits, )*
					__pinapod_lifetime: ::core::marker::PhantomData,
					#marker_init
				}
			}

			#( #builders )*

			/// The allocation size applying this patch would produce, without
			/// changing `data`.
			#[inline]
			pub fn updated_len(&self, data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				<Self as __PinaPodPatchInternal>::preflight_lens(self, data)
					.map(|(_, updated_len)| updated_len)
			}

			/// Apply the patch in place when `data` is large enough, or return
			/// `Ok(Err(required_len))` without mutating `data` when `data` must
			/// grow first.
			#[inline]
			pub fn try_update_or_len(
				&self,
				data: &mut [u8],
			) -> Result<Result<usize, usize>, pinapod::PinaPodError> {
				#desc_binding
				<Self as __PinaPodPatchInternal>::validate_inline(self)?;
				let __edits = <Self as __PinaPodPatchInternal>::tail_edits(self);
				let mut __plans = [pinapod::descriptor::TailPlan::default(); #tail_count];
				let __result = pinapod::descriptor::try_update_or_len(
					__pinapod_desc,
					data,
					&__edits,
					&mut __plans,
					None,
					None,
				)?;

				if __result.is_ok() {
					<Self as __PinaPodPatchInternal>::write_inline(self, data);
				}

				Ok(__result)
			}

			/// Apply the patch in place and return the new encoded length.
			#[inline]
			pub fn update(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				match self.try_update_or_len(data)? {
					Ok(encoded_len) => Ok(encoded_len),
					Err(_) => Err(pinapod::PinaPodError::BufferTooSmall),
				}
			}

			/// Write the patch into an already-zeroed allocation and return the
			/// encoded length. A failure leaves the destination zeroed rather
			/// than partially patched.
			#[inline]
			pub fn initialize_zeroed(
				&self,
				data: &mut [u8],
			) -> Result<usize, pinapod::PinaPodError> {
				#desc_binding
				if let Err(__error) =
					pinapod::descriptor::validate_storage_len(__pinapod_desc, data.len())
				{
					data.fill(0);
					return Err(__error);
				}

				if let Err(__error) = <Self as __PinaPodPatchInternal>::validate_inline(self) {
					data.fill(0);
					return Err(__error);
				}

				<Self as __PinaPodPatchInternal>::write_inline(self, data);
				let __edits = <Self as __PinaPodPatchInternal>::tail_edits(self);
				pinapod::descriptor::initialize_zeroed(__pinapod_desc, data, &__edits, None, None)
			}

			/// Write the patch into a fresh or zeroed allocation and return the
			/// encoded length. A failure leaves the destination zeroed rather
			/// than partially patched.
			#[inline]
			pub fn initialize(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				data.fill(0);
				self.initialize_zeroed(data)
			}
		}

		impl #patch_impl_generics
			pinapod::PinaPodPatch<#struct_name #ty_generics>
			for #patch_name #patch_ty_generics
			#patch_where_clause_with_bounds
		{
			#[inline]
			fn updated_len(&self, data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::updated_len(self, data)
			}

			#[inline]
			fn update(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::update(self, data)
			}

			#[inline]
			fn initialize(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::initialize(self, data)
			}

			#[inline]
			fn try_update_or_len(
				&self,
				data: &mut [u8],
			) -> Result<Result<usize, usize>, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::try_update_or_len(self, data)
			}

			#[inline]
			fn initialize_zeroed(
				&self,
				data: &mut [u8],
			) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #patch_ty_generics>::initialize_zeroed(self, data)
			}
		}

		#inherent
	}
}

fn generate_descriptor_diagnose(
	schema: &Schema,
	header_ty: &TokenStream,
	desc_binding: &TokenStream,
) -> TokenStream {
	let struct_name = &schema.name;
	let (impl_generics, ty_generics, where_clause) = schema.generics.split_for_impl();
	let bounds = compact_bounds(schema);
	let where_clause_with_bounds = where_clause_with_bounds(where_clause, bounds.iter());
	let struct_name_literal = struct_name.to_string();

	let inline_probes: Vec<TokenStream> = schema
		.inline_fields()
		.map(|f| {
			let name = &f.name;
			let name_literal = name.to_string();
			let pod_ty = map_to_pod_type(&f.ty);
			quote! {
				<#pod_ty as pinapod::ZcValidate>::validate_ref(&__hdr.#name)
					.map_err(|error| pinapod::Diagnostic::new(#name_literal, error))?;
			}
		})
		.collect();

	let tail_name_literals: Vec<String> =
		schema.tail_fields().map(|f| f.name.to_string()).collect();

	let diagnose_header_binding = if inline_probes.is_empty() {
		quote! {
			let __diagnose_header: Option<pinapod::descriptor::DiagnoseHeaderFn<'_>> = None;
		}
	} else {
		quote! {
			let __diagnose_header_fn = |__hdr_bytes: &[u8]| -> Result<(), pinapod::Diagnostic> {
				let __hdr: &#header_ty = unsafe { &*(__hdr_bytes.as_ptr() as *const #header_ty) };
				#( #inline_probes )*
				Ok(())
			};
			let __diagnose_header: Option<pinapod::descriptor::DiagnoseHeaderFn<'_>> =
				if <#header_ty as pinapod::ZcValidate>::TRIVIALLY_VALID {
					None
				} else {
					Some(&__diagnose_header_fn)
				};
		}
	};

	quote! {
		impl #impl_generics #struct_name #ty_generics #where_clause_with_bounds {
			/// Validate and attribute: names the first field a reader would
			/// reject, over the same acceptance contract as
			/// [`PinaPodCompact::validate`](pinapod::PinaPodCompact::validate).
			pub fn diagnose(data: &[u8]) -> Result<(), pinapod::Diagnostic> {
				#desc_binding
				const __TAIL_NAMES: &[&str] = &[ #( #tail_name_literals, )* ];
				#diagnose_header_binding
				pinapod::descriptor::diagnose(
					__pinapod_desc,
					#struct_name_literal,
					__TAIL_NAMES,
					__diagnose_header,
					data,
				)
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn preflight_walk_skips_non_tail_fields_and_names_each_old_size() {
		let input: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct Mixed {
				revision: u64,
				#[pinapod(skip_patch)]
				fixed_meta: pinapod::String<4>,
				label: pinapod::String<4>,
				tags: Option<pinapod::Vec<u8, 4>>,
				note: Option<pinapod::String<8>>,
			}
		};
		let schema = Schema::parse(&input).unwrap();

		let (_, full) = build_tail_validation_fragments(&schema, true);
		let walk = quote! { #( #full )* }.to_string();

		// The inline field contributes no old-size local; every tail (including
		// skip_patch and optional tails) emits exactly one `__old_encoded_*` binding.
		assert!(!walk.contains("__old_encoded_revision"));
		assert_eq!(walk.matches("let __old_encoded_fixed_meta").count(), 1);
		assert_eq!(walk.matches("let __old_encoded_label").count(), 1);
		assert_eq!(walk.matches("let __old_encoded_tags").count(), 1);
		assert_eq!(walk.matches("let __old_encoded_note").count(), 1);
		// Optional tails capture their encoded delta from `__tail_offset - __prev_offset`.
		assert!(walk.contains("__tail_offset - __prev_offset"));
	}

	#[test]
	fn generic_markers_cover_lifetimes_and_types_without_const_layout_changes() {
		let generics: syn::Generics = syn::parse_quote!(<'source, T, const CAPACITY: usize>);

		let (field, init) = generic_marker_tokens(&generics);
		let field = field.to_string();

		assert!(field.contains("'source"));
		assert!(field.contains("* const T"));
		assert!(!field.contains("CAPACITY"));
		assert!(init.to_string().contains("PhantomData"));
	}

	#[test]
	fn concrete_compact_types_do_not_receive_a_marker() {
		let generics = syn::Generics::default();

		let (field, init) = generic_marker_tokens(&generics);

		assert!(field.is_empty());
		assert!(init.is_empty());
	}

	#[test]
	fn generated_commits_revalidate_the_buffer_before_relocating_tails() {
		let with_tails: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct Journal {
				revision: u64,
				entries: pinapod::Vec<u64, 4>,
			}
		};
		let without_tails: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct HeaderOnly {
				revision: u64,
			}
		};

		// The commit entry runs the commit-entry check, which defaults to the
		// layout walk and is widened by the `compact-commit-full-validation`
		// feature. It must run before any offset setup. Relocation consumes
		// only the buffer length, the header size, and the stored prefixes, so
		// the full semantic walk here would be element-proportional cost for a
		// prefix-proportional hazard. Every value-exposing boundary keeps
		// calling the full `validate`.
		for (input, header, label) in [
			(
				&with_tails,
				quote! { JournalHeader },
				"a tail-bearing commit",
			),
			(
				&without_tails,
				quote! { HeaderOnlyHeader },
				"a tail-free commit",
			),
		] {
			let schema = Schema::parse(input).unwrap();
			let tail_fields: Vec<&crate::schema::SchemaField> = schema.tail_fields().collect();
			let commit = generate_commit_body(&schema, &header, &tail_fields).to_string();

			assert!(
				commit.contains("commit_entry_validate :: <"),
				"{label} must run the commit-entry check before its offset walk"
			);
			assert!(
				!commit.contains("PinaPodCompact > :: validate (self . data)"),
				"{label} must not name a depth directly, because a `#[cfg]` here would resolve \
				 against the consumer's features"
			);
			let check = commit
				.find("commit_entry_validate")
				.expect("the commit-entry check is emitted");

			if let Some(offsets) = commit.find("__old_off_") {
				assert!(
					check < offsets,
					"{label} must check the buffer before any offset arithmetic runs"
				);
			}
		}
	}

	#[test]
	fn generated_updates_fail_closed_when_preflight_and_commit_lengths_diverge() {
		let input: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct Ledger {
				revision: u64,
				label: pinapod::String<4>,
			}
		};
		let schema = Schema::parse(&input).unwrap();

		let generated = generate_specialized(&schema).to_string();

		assert!(
			!generated.contains("debug_assert_eq ! (encoded_len , expected_len)"),
			"the preflight consistency guard must hold in release builds, not only under debug \
			 assertions"
		);
		assert_eq!(
			generated.matches("if encoded_len != expected_len").count(),
			2,
			"both update and try_initialize must reject a diverging commit length"
		);
	}

	#[test]
	fn generated_layout_walk_keeps_every_bound_and_drops_every_semantic_check() {
		// `validate_layout` is the commit-entry check, so it must keep exactly
		// the statements a tail relocation consumes and nothing else. The risk
		// this test exists for is drift: a bound tightened in `validate` and
		// left stale in `validate_layout` would be a memory-safety bug, while a
		// semantic check leaking back in would restore the element-proportional
		// cost this split removes.
		let input: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct Journal {
				revision: u64,
				title: pinapod::String<24>,
				entries: pinapod::Vec<u64, 8>,
				note: Option<pinapod::String<64>>,
			}
		};
		let schema = Schema::parse(&input).unwrap();
		let generated = generate_specialized(&schema).to_string();

		let layout_start = generated
			.find("fn validate_layout")
			.expect("the derive must emit a layout walk");
		// `validate_layout` is the last function in the `PinaPodCompact` impl,
		// so the next emitted item ends the region. Bounding it this way keeps
		// later impls (`Ref`, `Mut`, `Patch`) — which legitimately contain
		// UTF-8 checks and element walks — out of the assertions below.
		let layout_end = generated[layout_start..]
			.find("pub struct")
			.map_or(generated.len(), |offset| layout_start + offset);
		let layout = &generated[layout_start..layout_end];

		for bound in [
			// Every chained tail bound must survive, or relocation computes an
			// offset the buffer may not support.
			"BufferTooSmall",
			"InvalidLength",
			// The optional tail's tag decides which bounds apply, so the tag
			// read and its rejection must both stay.
			"InvalidTag",
		] {
			assert!(
				layout.contains(bound),
				"the layout walk must keep the `{bound}` bound"
			);
		}

		for semantic in [
			// The semantic checks belong to the value-exposing boundaries.
			"from_utf8",
			"validate_slice",
			"ZcValidate > :: validate_ref",
		] {
			assert!(
				!layout.contains(semantic),
				"the layout walk must not run the semantic check `{semantic}`"
			);
		}

		// The full walk keeps both halves, so the two depths differ by exactly
		// the semantic work.
		for kept in ["from_utf8", "validate_slice", "BufferTooSmall"] {
			assert!(generated.contains(kept), "the full walk must keep `{kept}`");
		}
	}

	#[test]
	fn generated_compact_covers_wide_prefixes_option_vec_and_skip_patch() {
		let input: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct RichCompact {
				flag: Option<u32>,
				bytes: [u8; 4],
				wide_label: pinapod::PodString<70000, 4>,
				wide_items: pinapod::PodVec<u32, 70000, 4>,
				opt_items: Option<pinapod::Vec<u32, 8>>,
				opt_wide_label: Option<pinapod::PodString<70000, 4>>,
				opt_wide_items: Option<pinapod::PodVec<u32, 70000, 4>>,
				#[pinapod(skip_patch)]
				immutable_note: pinapod::String<16>,
			}
		};
		let schema = Schema::parse(&input).unwrap();
		let generated = generate_specialized(&schema).to_string();

		assert!(generated.contains("fn preflight_lens"));
		assert!(generated.contains("__pinapod_decode_prefix"));
		assert!(generated.contains("replace_opt_items"));
		assert!(generated.contains("__old_encoded_immutable_note"));
		assert!(generated.contains("IntoPodOption"));
		assert!(generated.contains("IntoPodArray"));
	}

	#[test]
	fn generated_compact_avoids_const_param_cursor_collisions() {
		let header_only: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct HeaderOnly<const __write_offset: usize> {
				bytes: [u8; __write_offset],
			}
		};
		let header_schema = Schema::parse(&header_only).unwrap();
		let header_generated = generate_specialized(&header_schema).to_string();
		assert!(!header_generated.contains("__pinapod_write_offset"));

		let colliding_tail: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct TailCursor<const __pinapod_write_offset: usize> {
				label: pinapod::String<__pinapod_write_offset>,
			}
		};
		let tail_schema = Schema::parse(&colliding_tail).unwrap();
		let tail_generated = generate_specialized(&tail_schema).to_string();
		assert!(tail_generated.contains("__pinapod_write_offset_1"));
	}

	#[test]
	fn generate_dispatches_codec_overrides_without_emitting_consumer_cfgs() {
		let inline_input: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact, codec = "inline")]
			struct InlineForced {
				revision: u64,
				label: pinapod::String<16>,
			}
		};
		let table_input: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact, codec = "table")]
			struct TableForced {
				revision: u64,
				label: pinapod::String<16>,
			}
		};
		let default_input: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact)]
			struct DefaultCodec {
				revision: u64,
				label: pinapod::String<16>,
			}
		};

		let inline_out = generate(&Schema::parse(&inline_input).unwrap()).to_string();
		let table_out = generate(&Schema::parse(&table_input).unwrap()).to_string();
		let default_out = generate(&Schema::parse(&default_input).unwrap()).to_string();

		assert!(!inline_out.contains("CompactSchemaDesc"));
		assert!(!inline_out.contains("compact-descriptor"));
		assert!(table_out.contains("const __DESC : pinapod :: descriptor :: CompactSchemaDesc"));
		assert!(!table_out.contains("compact-descriptor"));
		assert!(!default_out.contains("compact-descriptor"));
		assert_eq!(
			default_out.contains("CompactSchemaDesc"),
			cfg!(feature = "compact-descriptor")
		);
	}

	#[test]
	fn generated_descriptor_covers_all_tail_kinds_skip_patch_no_inherent_and_generics() {
		let concrete: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact, codec = "table")]
			struct RichTable {
				flag: Option<u32>,
				bytes: [u8; 4],
				revision: u64,
				label: pinapod::String<16>,
				items: pinapod::Vec<u32, 8>,
				opt_label: Option<pinapod::String<16>>,
				opt_items: Option<pinapod::Vec<u32, 8>>,
				#[pinapod(skip_patch)]
				frozen: pinapod::String<8>,
			}
		};
		let concrete_out = generate_descriptor(&Schema::parse(&concrete).unwrap()).to_string();

		assert!(concrete_out.contains("const __DESC : pinapod :: descriptor :: CompactSchemaDesc"));
		assert!(concrete_out.contains("offset_of !"));
		assert!(concrete_out.contains("TailKind :: String"));
		assert!(concrete_out.contains("TailKind :: Vec"));
		assert!(concrete_out.contains("TailKind :: OptionString"));
		assert!(concrete_out.contains("TailKind :: OptionVec"));
		assert!(concrete_out.contains("descriptor :: validate_storage_len"));
		assert!(concrete_out.contains("descriptor :: validate_layout"));
		assert!(concrete_out.contains("descriptor :: validate_with_len"));
		assert!(concrete_out.contains("descriptor :: preflight_lens"));
		assert!(concrete_out.contains("descriptor :: try_update_or_len"));
		assert!(concrete_out.contains("descriptor :: initialize_zeroed"));
		assert!(concrete_out.contains("descriptor :: tail_range"));
		assert!(concrete_out.contains("descriptor :: diagnose"));
		assert!(concrete_out.contains("IntoPodOption"));
		assert!(concrete_out.contains("IntoPodArray"));

		// Generic struct with no inline fields and `no_inherent` builds the
		// descriptor on the stack without `const __DESC` or inherent helpers.
		let generic_no_inline: syn::DeriveInput = syn::parse_quote! {
			#[pinapod(compact, no_inherent, codec = "table")]
			struct GenericTails<T, const N: usize>
			where
				T: pinapod::ZcField,
			{
				items: pinapod::Vec<T, N>,
			}
		};
		let generic_out =
			generate_descriptor(&Schema::parse(&generic_no_inline).unwrap()).to_string();
		assert!(!generic_out.contains("const __DESC"));
		assert!(
			generic_out.contains(
				"let __pinapod_tails : [pinapod :: descriptor :: CompactTailDesc ; 1usize]"
			)
		);
		assert!(!generic_out.contains("pub fn read_prefix"));
	}

	#[test]
	fn generated_compact_module_allows_host_large_stack_frames() {
		for generated in [
			generate_specialized(
				&Schema::parse(&syn::parse_quote! {
					#[pinapod(compact)]
					struct CompactRecord {
						owner: [u8; 32],
						label: pinapod::String<64>,
					}
				})
				.unwrap(),
			)
			.to_string(),
			generate_descriptor(
				&Schema::parse(&syn::parse_quote! {
					#[pinapod(compact, codec = "table")]
					struct TableCompactRecord {
						owner: [u8; 32],
						label: pinapod::String<64>,
					}
				})
				.unwrap(),
			)
			.to_string(),
		] {
			assert!(
				generated.contains(
					r#"cfg_attr (not (target_arch = "bpf") , allow (clippy :: large_stack_frames))"#
				),
				"expected host-only large_stack_frames allow on compact module: {generated}"
			);
			assert!(
				!generated.contains("solana"),
				"generated cfg_attr must not reference custom target_os values: {generated}"
			);
		}
	}
}
