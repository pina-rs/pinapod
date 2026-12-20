#![allow(
	clippy::manual_let_else,
	clippy::needless_pass_by_value,
	clippy::single_match_else,
	clippy::too_many_lines,
	tail_expr_drop_order,
	reason = "the upstream-compatible generator keeps parsing and token emission phases together"
)]

use proc_macro2::TokenStream;
use quote::format_ident;
use quote::quote;
use syn::Data;
use syn::DeriveInput;
use syn::Expr;
use syn::Fields;
use syn::Type;
use syn::Variant;

use crate::type_map::FieldKind;
use crate::type_map::TailField;
use crate::type_map::TailPayload;
use crate::type_map::TailPresence;
use crate::type_map::classify_compact_field;
use crate::type_map::map_to_pod_type;
use crate::type_map::validate_dynamic_prefix_args;

enum VariantPayload {
	Unit,
	String {
		max: Expr,
		pfx: usize,
	},
	Vec {
		elem: Box<Type>,
		max: Expr,
		pfx: usize,
	},
	Fixed {
		ty: Type,
	},
}

struct CompactVariant<'a> {
	name: &'a syn::Ident,
	disc: TokenStream,
	payload: VariantPayload,
}

/// Generate the compact-layout tag, payload views, patch type, and trait
/// impls for one `#[repr(int)]` enum schema.
pub fn generate(input: &DeriveInput) -> TokenStream {
	let enum_name = &input.ident;
	let vis = &input.vis;
	let module_name = format_ident!("__pinapod_compact_{}", enum_name);
	let ref_name = format_ident!("{}Ref", enum_name);
	let patch_name = format_ident!("{}Patch", enum_name);
	let header_name = format_ident!("{}Header", enum_name);

	let repr = match parse_enum_repr(input) {
		Some(r) => r,
		None => {
			return quote! {
				compile_error!("compact PinaPod enums require #[repr(u8)], #[repr(u16)], #[repr(u32)], or #[repr(u64)]");
			};
		}
	};

	if !input.generics.params.is_empty() {
		return syn::Error::new_spanned(
			&input.generics,
			"compact PinaPod enums do not support generic parameters",
		)
		.to_compile_error();
	}

	let variants = match &input.data {
		Data::Enum(data) => &data.variants,
		_ => unreachable!("compact enum generation called on non-enum"),
	};

	if variants.is_empty() {
		return syn::Error::new_spanned(
			enum_name,
			"compact PinaPod enums require at least one variant: an empty enum has no tag value \
			 and leaves `MIN_SIZE` above `MAX_SIZE`",
		)
		.to_compile_error();
	}

	let is_fieldless = variants
		.iter()
		.all(|variant| matches!(variant.fields, Fields::Unit));

	let (native_ty, tag_size): (TokenStream, usize) = match repr.as_str() {
		"u8" => (quote! { u8 }, 1),
		"u16" => (quote! { u16 }, 2),
		"u32" => (quote! { u32 }, 4),
		"u64" => (quote! { u64 }, 8),
		_ => unreachable!(),
	};

	let mut parsed = Vec::new();

	for variant in variants {
		let disc = match &variant.discriminant {
			Some(_) if is_fieldless => {
				let name = &variant.ident;
				quote! { (#enum_name::#name as #native_ty) }
			}

			Some((
				_,
				Expr::Lit(syn::ExprLit {
					lit: syn::Lit::Int(value),
					..
				}),
			)) => {
				match value.base10_parse::<u64>() {
					Ok(parsed) => {
						let value = syn::LitInt::new(&parsed.to_string(), value.span());
						quote! { #value }
					}
					Err(error) => return error.to_compile_error(),
				}
			}
			Some((_, expression)) => {
				return syn::Error::new_spanned(
					expression,
					"data-carrying compact PinaPod enum discriminants must be unsigned integer \
					 literals; fieldless enums may use any compiler-checked discriminant \
					 expression",
				)
				.to_compile_error();
			}
			None => {
				let msg = format!(
					"compact PinaPod enum variant `{}` must have an explicit discriminant",
					variant.ident
				);
				return quote! { compile_error!(#msg); };
			}
		};

		let payload = match parse_payload(variant) {
			Ok(payload) => payload,
			Err(tokens) => return tokens,
		};

		parsed.push(CompactVariant {
			name: &variant.ident,
			disc,
			payload,
		});
	}

	let tag_name = format_ident!("__{}Tag", enum_name);
	let tag_variants = parsed.iter().map(|variant| {
		let name = variant.name;
		let disc = &variant.disc;
		quote! { #name = #disc }
	});

	let mut ref_variants: Vec<_> = parsed
		.iter()
		.map(|variant| {
			let name = variant.name;
			match &variant.payload {
				VariantPayload::Unit => quote! { #name },
				VariantPayload::String { .. } => quote! { #name(&'a str) },
				VariantPayload::Vec { elem, .. } => {
					let mapped_elem = map_to_pod_type(elem);
					quote! { #name(&'a [#mapped_elem]) }
				}
				VariantPayload::Fixed { ty } => {
					quote! { #name(&'a <#ty as pinapod::PinaPodFixed>::Zc) }
				}
			}
		})
		.collect();

	if is_fieldless {
		ref_variants.push(quote! {
			#[doc(hidden)]
			__Lifetime(core::marker::PhantomData<&'a ()>)
		});
	}

	let validate_arms: Vec<_> = parsed
		.iter()
		.map(|variant| {
			let name = variant.name;
			let validate = validate_payload_tokens(&variant.payload, tag_size);
			quote! { x if x == (#tag_name::#name as #native_ty) => { #validate } }
		})
		.collect();

	let layout_arms: Vec<_> = parsed
		.iter()
		.map(|variant| {
			let name = variant.name;
			let bounds = payload_bounds_tokens(&variant.payload, tag_size);
			quote! { x if x == (#tag_name::#name as #native_ty) => { #bounds Ok(()) } }
		})
		.collect();

	let ref_arms: Vec<_> = parsed
		.iter()
		.map(|variant| {
			let name = variant.name;
			let construct = validate_and_construct_ref_tokens(&variant.payload, name, tag_size);
			quote! { x if x == (#tag_name::#name as #native_ty) => { #construct } }
		})
		.collect();

	let read_tag = read_tag_expr(tag_size, quote! { data });
	let support = enum_support();
	let min_size = enum_min_size(&parsed, tag_size);
	let max_size = enum_max_size(&parsed, tag_size);
	let patch_impl = generate_patch_impl(
		enum_name,
		&tag_name,
		&patch_name,
		&parsed,
		tag_size,
		&native_ty,
		&ref_name,
	);

	let generated = quote! {
		#support

		#[repr(#native_ty)]
		enum #tag_name {
			#( #tag_variants ),*
		}

		/// The fixed tag header every variant of this compact enum begins with.
		#[repr(C)]
		#[derive(Clone, Copy)]
		pub struct #header_name {
			__tag: [u8; #tag_size],
		}

		impl pinapod::ZcValidate for #header_name {
			#[inline(always)]
			fn validate_ref(_value: &Self) -> Result<(), pinapod::PinaPodError> {
				Ok(())
			}
		}

		// SAFETY: the header is `#[repr(C)]` over one byte array.
		unsafe impl pinapod::ZcElem for #header_name {}

		/// A validated read-only view of one encoded variant and its payload.
		pub enum #ref_name<'a> {
			#( #ref_variants ),*
		}

		impl pinapod::PinaPod for #enum_name {}

		unsafe impl pinapod::PinaPodCompact for #enum_name {
			type Header = #header_name;
			const MIN_SIZE: usize = #min_size;
			const MAX_SIZE: usize = #max_size;
			const TAIL_ALIGNMENT: usize = 1;
			const HEADER_SIZE: usize = #tag_size;

			#[inline]
			fn validate(data: &[u8]) -> Result<(), pinapod::PinaPodError> {
				// `MIN_SIZE` is at least `HEADER_SIZE` (`enum_min_size` adds each
				// variant's payload minimum to the tag size), so the storage
				// check already rejects every buffer shorter than the tag.
				Self::validate_storage_len(data.len())?;
				let __tag: #native_ty = #read_tag;

				match __tag {
					#( #validate_arms, )*
					_ => Err(pinapod::PinaPodError::InvalidDiscriminant),
				}
			}

			// Only the preconditions a payload relocation consumes: the
			// allocation, the tag, and the payload bounds. Emitted from the
			// same per-variant fragment as `validate`, so the two walks cannot
			// disagree about a bound.
			#[inline]
			fn validate_layout(data: &[u8]) -> Result<(), pinapod::PinaPodError> {
				// Same storage check as `validate`; see the note there about
				// why no separate tag-size guard is needed.
				Self::validate_storage_len(data.len())?;
				let __tag: #native_ty = #read_tag;

				match __tag {
					#( #layout_arms, )*
					_ => Err(pinapod::PinaPodError::InvalidDiscriminant),
				}
			}
		}

		impl<'a> #ref_name<'a> {
			/// Validate `data` and return the variant view it encodes.
			#[inline]
			pub fn new(data: &'a [u8]) -> Result<Self, pinapod::PinaPodError> {
				<#enum_name as pinapod::PinaPodCompact>::validate_storage_len(data.len())?;
				let __tag: #native_ty = #read_tag;

				match __tag {
					#( #ref_arms, )*
					_ => Err(pinapod::PinaPodError::InvalidDiscriminant),
				}
			}
		}

		#patch_impl
	};

	let allow_large_stack = crate::host_allow_large_stack_frames();

	quote! {
		#[doc(hidden)]
		#[allow(dead_code, non_snake_case, unused_imports)]
		#allow_large_stack
		mod #module_name {
			use super::*;

			// The same prelude bindings the compact struct generator states:
			// a glob import loses to these, so the bare `Result`, `Option`,
			// `Some`, `None`, `Ok`, `Err`, and primitive names the generated
			// body spells cannot resolve to a schema-module item.
			use ::core::option::Option::{self, None, Some};
			use ::core::result::Result::{self, Err, Ok};
			use ::core::primitive::{bool, isize, str, u8, u16, u32, u64, usize};

			#generated
		}

		#[allow(unused_imports)]
		#vis use #module_name::{#header_name, #patch_name, #ref_name};
	}
}

fn enum_min_size(variants: &[CompactVariant<'_>], tag_size: usize) -> TokenStream {
	let candidates = variants.iter().map(|variant| {
		let payload_min = match &variant.payload {
			VariantPayload::Unit => quote! { 0usize },
			VariantPayload::String { pfx, .. } | VariantPayload::Vec { pfx, .. } => {
				quote! { #pfx }
			}
			VariantPayload::Fixed { ty } => {
				quote! { core::mem::size_of::<<#ty as pinapod::PinaPodFixed>::Zc>() }
			}
		};

		quote! {
			{
				let __candidate = match (#tag_size as usize).checked_add(#payload_min) {
					Some(value) => value,
					None => panic!("compact enum minimum size overflows usize"),
				};
				if __candidate < __min {
					__min = __candidate;
				}
			}
		}
	});

	quote! {{
		let mut __min = usize::MAX;
		#( #candidates )*
		__min
	}}
}

fn enum_max_size(variants: &[CompactVariant<'_>], tag_size: usize) -> TokenStream {
	let candidates = variants.iter().map(|variant| {
		let payload_max = match &variant.payload {
			VariantPayload::Unit => quote! { 0usize },
			VariantPayload::String { max, pfx } => {
				quote! {
					match (#max as usize).checked_add(#pfx) {
						Some(value) => value,
						None => panic!("compact enum maximum size overflows usize"),
					}
				}
			}
			VariantPayload::Vec { elem, max, pfx } => {
				let mapped_elem = map_to_pod_type(elem);
				quote! {
					match (match (#max as usize)
						.checked_mul(core::mem::size_of::<#mapped_elem>())
					{
						Some(value) => value,
						None => panic!("compact enum maximum size overflows usize"),
					}).checked_add(#pfx) {
						Some(value) => value,
						None => panic!("compact enum maximum size overflows usize"),
					}
				}
			}
			VariantPayload::Fixed { ty } => {
				quote! { core::mem::size_of::<<#ty as pinapod::PinaPodFixed>::Zc>() }
			}
		};

		quote! {
			{
				let __candidate = match (#tag_size as usize).checked_add(#payload_max) {
					Some(value) => value,
					None => panic!("compact enum maximum size overflows usize"),
				};
				if __candidate > __max {
					__max = __candidate;
				}
			}
		}
	});

	quote! {{
		let mut __max = 0usize;
		#( #candidates )*
		__max
	}}
}

fn enum_support() -> TokenStream {
	// The same helper set `generate_support` emits for compact structs, inline
	// hints included: these are one-line checked wrappers, and on SBF a
	// not-inlined wrapper per prefix decode is measurable compute units.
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
		fn __pinapod_read_prefix(
			data: &[u8],
			offset: usize,
			width: usize,
		) -> Result<usize, pinapod::PinaPodError> {
			let end = __pinapod_checked_add(offset, width)?;
			let bytes = data
				.get(offset..end)
				.ok_or(pinapod::PinaPodError::BufferTooSmall)?;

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
	}
}

fn generate_patch_impl(
	enum_name: &syn::Ident,
	tag_name: &syn::Ident,
	patch_name: &syn::Ident,
	variants: &[CompactVariant<'_>],
	tag_size: usize,
	native_ty: &TokenStream,
	ref_name: &syn::Ident,
) -> TokenStream {
	let borrows_payload = variants
		.iter()
		.any(|variant| !matches!(variant.payload, VariantPayload::Unit));
	let declaration_generics = if borrows_payload {
		quote! { <'a> }
	} else {
		TokenStream::new()
	};
	let patch_ty = if borrows_payload {
		quote! { #patch_name<'_> }
	} else {
		quote! { #patch_name }
	};

	let mut patch_variants = Vec::new();
	let mut length_arms = Vec::new();
	let mut write_arms = Vec::new();
	let mut validate_and_len_arms = Vec::new();

	for variant in variants {
		let name = variant.name;
		let write_tag = quote! {
			let __tag = (#tag_name::#name as #native_ty).to_le_bytes();
			data[..#tag_size].copy_from_slice(&__tag[..#tag_size]);
		};
		let validate_and_len = validate_payload_with_len_tokens(&variant.payload, tag_size);
		validate_and_len_arms.push(quote! {
			x if x == (#tag_name::#name as #native_ty) => { #validate_and_len }
		});

		match &variant.payload {
			VariantPayload::Unit => {
				patch_variants.push(quote! { #name });
				length_arms.push(quote! { Self::#name => Ok(#tag_size) });
				write_arms.push(quote! {
					Self::#name => {
						#write_tag
					}
				});
			}
			VariantPayload::String { max, pfx } => {
				patch_variants.push(quote! { #name(&'a str) });
				length_arms.push(quote! {
					Self::#name(value) => {
						if value.len() > #max {
							return Err(pinapod::PinaPodError::Overflow);
						}

						__pinapod_check_prefix(value.len(), #pfx)?;
						__pinapod_checked_add(
							__pinapod_checked_add(#tag_size, #pfx)?,
							value.len(),
						)
					}
				});
				write_arms.push(quote! {
					Self::#name(value) => {
						#write_tag
						let __prefix = (value.len() as u64).to_le_bytes();
						data[#tag_size..#tag_size + #pfx]
							.copy_from_slice(&__prefix[..#pfx]);
						data[#tag_size + #pfx..#tag_size + #pfx + value.len()]
							.copy_from_slice(value.as_bytes());
					}
				});
			}
			VariantPayload::Vec { elem, max, pfx } => {
				let mapped_elem = map_to_pod_type(elem);
				patch_variants.push(quote! { #name(&'a [#mapped_elem]) });
				length_arms.push(quote! {
					Self::#name(value) => {
						if value.len() > #max {
							return Err(pinapod::PinaPodError::Overflow);
						}

						__pinapod_check_prefix(value.len(), #pfx)?;
						let __elem_size = core::mem::size_of::<#mapped_elem>();

						<#mapped_elem as pinapod::ZcValidate>::validate_slice(value)?;
						let __byte_len = __pinapod_checked_mul(value.len(), __elem_size)?;
						__pinapod_checked_add(
							__pinapod_checked_add(#tag_size, #pfx)?,
							__byte_len,
						)
					}
				});
				write_arms.push(quote! {
					Self::#name(value) => {
						#write_tag
						let __prefix = (value.len() as u64).to_le_bytes();
						data[#tag_size..#tag_size + #pfx]
							.copy_from_slice(&__prefix[..#pfx]);
						let __byte_len = value.len() * core::mem::size_of::<#mapped_elem>();
						if __byte_len > 0 {
							let __source = unsafe {
								core::slice::from_raw_parts(
									value.as_ptr() as *const u8,
									__byte_len,
								)
							};
							data[#tag_size + #pfx..#tag_size + #pfx + __byte_len]
								.copy_from_slice(__source);
						}
					}
				});
			}
			VariantPayload::Fixed { ty } => {
				patch_variants.push(quote! { #name(&'a <#ty as pinapod::PinaPodFixed>::Zc) });
				length_arms.push(quote! {
					Self::#name(value) => {
						let __byte_len =
							core::mem::size_of::<<#ty as pinapod::PinaPodFixed>::Zc>();
						let __bytes = unsafe {
							core::slice::from_raw_parts(
								(*value as *const <#ty as pinapod::PinaPodFixed>::Zc) as *const u8,
								__byte_len,
							)
						};
						<#ty as pinapod::PinaPodFixed>::validate_prefix(__bytes)?;
						__pinapod_checked_add(#tag_size, __byte_len)
					}
				});
				write_arms.push(quote! {
					Self::#name(value) => {
						#write_tag
						let __byte_len =
							core::mem::size_of::<<#ty as pinapod::PinaPodFixed>::Zc>();
						if __byte_len > 0 {
							let __source = unsafe {
								core::slice::from_raw_parts(
									(*value as *const <#ty as pinapod::PinaPodFixed>::Zc)
										as *const u8,
									__byte_len,
								)
							};
							data[#tag_size..#tag_size + __byte_len]
								.copy_from_slice(__source);
						}
					}
				});
			}
		}
	}

	let read_tag = read_tag_expr(tag_size, quote! { data });

	quote! {
		/// One atomic, preflighted variant write for this compact enum.
		///
		/// The patch borrows the new variant's payload; applying it writes the
		/// tag and payload wholesale, so no partially committed variant state
		/// is ever observable.
		pub enum #patch_name #declaration_generics {
			#( #patch_variants ),*
		}

		impl #declaration_generics #patch_name #declaration_generics {
			#[inline]
			fn encoded_len(&self) -> Result<usize, pinapod::PinaPodError> {
				match self {
					#( #length_arms, )*
				}
			}

			#[inline]
			fn validate_and_len(data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				<#enum_name as pinapod::PinaPodCompact>::validate_storage_len(data.len())?;
				let __tag: #native_ty = #read_tag;

				match __tag {
					#( #validate_and_len_arms, )*
					_ => Err(pinapod::PinaPodError::InvalidDiscriminant),
				}
			}

			#[inline]
			fn write(&self, data: &mut [u8]) {
				match self {
					#( #write_arms, )*
				}
			}

			/// The allocation size applying this patch would produce, without
			/// changing `data`.
			#[inline]
			pub fn updated_len(&self, data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				<#enum_name as pinapod::PinaPodCompact>::validate(data)?;
				self.encoded_len()
			}

			/// Apply the patch in place when `data` is large enough, or return
			/// `Ok(Err(required_len))` without mutating `data` when `data` must
			/// grow first.
			#[inline]
			pub fn try_update_or_len(
				&self,
				data: &mut [u8],
			) -> Result<Result<usize, usize>, pinapod::PinaPodError> {
				let old_encoded_len = Self::validate_and_len(data)?;
				let encoded_len = self.encoded_len()?;

				if encoded_len > data.len() {
					return Ok(Err(encoded_len));
				}

				self.write(data);

				if encoded_len < old_encoded_len {
					data[encoded_len..old_encoded_len].fill(0);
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
				<#enum_name as pinapod::PinaPodCompact>::validate_storage_len(data.len())?;
				let encoded_len = self.encoded_len()?;

				if encoded_len > data.len() {
					return Err(pinapod::PinaPodError::BufferTooSmall);
				}

				self.write(data);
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

		impl #declaration_generics pinapod::PinaPodPatch<#enum_name>
			for #patch_name #declaration_generics
		{
			#[inline]
			fn updated_len(&self, data: &[u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #declaration_generics>::updated_len(self, data)
			}

			#[inline]
			fn update(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #declaration_generics>::update(self, data)
			}

			#[inline]
			fn initialize(&self, data: &mut [u8]) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #declaration_generics>::initialize(self, data)
			}

			#[inline]
			fn try_update_or_len(
				&self,
				data: &mut [u8],
			) -> Result<Result<usize, usize>, pinapod::PinaPodError> {
				<#patch_name #declaration_generics>::try_update_or_len(self, data)
			}

			#[inline]
			fn initialize_zeroed(
				&self,
				data: &mut [u8],
			) -> Result<usize, pinapod::PinaPodError> {
				<#patch_name #declaration_generics>::initialize_zeroed(self, data)
			}
		}

		impl #enum_name {
			/// The tag header's byte size; payloads begin at this offset.
			pub const HEADER_SIZE: usize = <Self as pinapod::PinaPodCompact>::HEADER_SIZE;
			/// The smallest valid allocation across all variants.
			pub const MIN_SIZE: usize = <Self as pinapod::PinaPodCompact>::MIN_SIZE;
			/// The largest valid allocation across all variants.
			pub const MAX_SIZE: usize = <Self as pinapod::PinaPodCompact>::MAX_SIZE;
			/// The byte granularity allocation growth must follow.
			pub const TAIL_ALIGNMENT: usize =
				<Self as pinapod::PinaPodCompact>::TAIL_ALIGNMENT;

			/// Validate `data` and return the variant view it encodes.
			#[inline]
			pub fn read_prefix(data: &[u8]) -> Result<#ref_name<'_>, pinapod::PinaPodError> {
				#ref_name::new(data)
			}

			/// The allocation size applying `patch` would produce, without
			/// changing `data`.
			#[inline]
			pub fn updated_len(
				data: &[u8],
				patch: &#patch_ty,
			) -> Result<usize, pinapod::PinaPodError> {
				patch.updated_len(data)
			}

			/// Apply `patch` in place and return the new encoded length.
			#[inline]
			pub fn update(
				data: &mut [u8],
				patch: &#patch_ty,
			) -> Result<usize, pinapod::PinaPodError> {
				patch.update(data)
			}

			/// Write `patch` into a fresh or zeroed allocation and return the
			/// encoded length.
			#[inline]
			pub fn initialize(
				data: &mut [u8],
				patch: &#patch_ty,
			) -> Result<usize, pinapod::PinaPodError> {
				patch.initialize(data)
			}
		}
	}
}

fn parse_payload(variant: &Variant) -> Result<VariantPayload, TokenStream> {
	match &variant.fields {
		Fields::Unit => Ok(VariantPayload::Unit),

		Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
			let ty = fields.unnamed[0].ty.clone();
			validate_dynamic_prefix_args(&ty)?;
			if has_compact_attr(&variant.attrs) {
				return Err(syn::Error::new_spanned(
					&variant.fields,
					"nested compact schemas are not supported in compact enum payloads; supported \
					 compact forms are: `String<N>`, `Vec<T, N>` for fixed `T`, `Option<T>` for \
					 fixed `T`, `Option<String<N>>`, `Option<Vec<T, N>>` for fixed `T`, and \
					 `Vec<String<M>, N>`",
				)
				.to_compile_error());
			}

			match classify_compact_field(&ty)? {
				FieldKind::Tail(TailField::Segment {
					presence: TailPresence::Always,
					payload: TailPayload::String { max, pfx },
				}) => Ok(VariantPayload::String { max, pfx }),
				FieldKind::Tail(TailField::Segment {
					presence: TailPresence::Always,
					payload: TailPayload::Vec { elem, max, pfx },
				}) => Ok(VariantPayload::Vec { elem, max, pfx }),
				FieldKind::Tail(TailField::Segment {
					presence: TailPresence::OptionTag,
					..
				}) => {
					Err(syn::Error::new_spanned(
						&ty,
						"compact PinaPod enum payloads do not support dynamic `Option`; wrap the \
						 payload in a compact struct",
					)
					.to_compile_error())
				}
				_ => Ok(VariantPayload::Fixed { ty }),
			}
		}

		_ => {
			let msg = format!(
				"compact PinaPod enum variant `{}` must be unit-like or contain exactly one \
				 unnamed payload field",
				variant.ident
			);
			Err(quote! { compile_error!(#msg); })
		}
	}
}

/// Compile-time schema assertions for one variant payload.
///
/// These are not runtime checks: they reject a schema whose payload can never
/// be represented, so they belong to the impl rather than to either walk.
/// Emitting them once (from `validate`) keeps a broken schema from reporting
/// the same assertion twice.
fn payload_schema_proofs(payload: &VariantPayload) -> TokenStream {
	match payload {
		VariantPayload::String { max, pfx } => {
			quote! {
				let _ = pinapod::pod::PodString::<#max, #pfx>::VALID;
			}
		}
		VariantPayload::Vec { elem, max, pfx } => {
			let mapped_elem = map_to_pod_type(elem);
			quote! {
				let _ = pinapod::pod::PodVec::<u8, #max, #pfx>::VALID;
				let _ = const {
					assert!(
						core::mem::size_of::<#mapped_elem>() != 0,
						"compact vector elements must not be zero-sized",
					);
				};
			}
		}
		VariantPayload::Unit | VariantPayload::Fixed { .. } => quote! {},
	}
}

/// The bounds half of a payload's validity: the prefix decode, the capacity
/// check, and the payload range.
///
/// This is exactly the precondition a tail relocation consumes, so
/// `validate_layout` runs it alone. `validate_payload_tokens` appends the
/// semantic checks (UTF-8, element values) that only a value-exposing boundary
/// needs. Both depths are built here so a bound cannot be tightened for one
/// walk and left stale in the other.
fn payload_bounds_tokens(payload: &VariantPayload, tag_size: usize) -> TokenStream {
	match payload {
		VariantPayload::Unit => quote! {},
		VariantPayload::String { max, pfx } => {
			quote! {
				let __byte_len = __pinapod_read_prefix(data, #tag_size, #pfx)?;

				if __byte_len > #max {
					return Err(pinapod::PinaPodError::InvalidLength);
				}

				let __payload_offset = __pinapod_checked_add(#tag_size, #pfx)?;
				let __payload_end = __pinapod_checked_add(__payload_offset, __byte_len)?;
				let __payload = data
					.get(__payload_offset..__payload_end)
					.ok_or(pinapod::PinaPodError::BufferTooSmall)?;
			}
		}
		VariantPayload::Vec { elem, max, pfx } => {
			let mapped_elem = map_to_pod_type(elem);
			quote! {
				let __count = __pinapod_read_prefix(data, #tag_size, #pfx)?;

				if __count > #max {
					return Err(pinapod::PinaPodError::InvalidLength);
				}

				let __payload_offset = __pinapod_checked_add(#tag_size, #pfx)?;
				let __elem_size = core::mem::size_of::<#mapped_elem>();
				let __byte_len = __pinapod_checked_mul(__count, __elem_size)?;
				let __payload_end = __pinapod_checked_add(__payload_offset, __byte_len)?;
				let __payload = data
					.get(__payload_offset..__payload_end)
					.ok_or(pinapod::PinaPodError::BufferTooSmall)?;
			}
		}
		// A fixed payload occupies a compile-time-sized region after the tag,
		// so its bounds half is a pure range check: the region must lie inside
		// the allocation. The payload's own semantic validation is appended by
		// `validate_payload_tokens` for the full walk only, exactly as the
		// string and vector arms split theirs.
		VariantPayload::Fixed { ty } => {
			quote! {
				let __payload_end = __pinapod_checked_add(
					#tag_size,
					core::mem::size_of::<<#ty as pinapod::PinaPodFixed>::Zc>(),
				)?;
				let __payload = data
					.get(#tag_size..__payload_end)
					.ok_or(pinapod::PinaPodError::BufferTooSmall)?;
			}
		}
	}
}

fn validate_payload_tokens(payload: &VariantPayload, tag_size: usize) -> TokenStream {
	let bounds = payload_bounds_tokens(payload, tag_size);
	let proofs = payload_schema_proofs(payload);

	match payload {
		VariantPayload::Unit => {
			quote! {
				#proofs
				#bounds
				Ok(())
			}
		}
		// The bounds fragment proved the payload region lies inside the
		// allocation; the full walk additionally interprets it, because every
		// boundary that exposes or persists the value must reject a
		// semantically invalid representation.
		VariantPayload::Fixed { ty } => {
			quote! {
				#proofs
				#bounds
				<#ty as pinapod::PinaPodFixed>::validate_prefix(__payload)?;
				Ok(())
			}
		}
		VariantPayload::String { max, .. } => {
			quote! {
				#proofs
				#bounds

				pinapod::traits::validate_from_utf8_max::<#max>(__payload)?;

				Ok(())
			}
		}
		VariantPayload::Vec { elem, .. } => {
			let mapped_elem = map_to_pod_type(elem);
			quote! {
				#proofs
				#bounds
				// SAFETY: `__byte_len` is bounds-proven against `__payload`
				// above, so all `__count` elements lie inside the slice, and
				// `ZcElem` guarantees alignment one.
				let __elems = unsafe {
					core::slice::from_raw_parts(
						__payload.as_ptr() as *const #mapped_elem,
						__count,
					)
				};
				<#mapped_elem as pinapod::ZcValidate>::validate_slice(__elems)?;
				Ok(())
			}
		}
	}
}

fn validate_payload_with_len_tokens(payload: &VariantPayload, tag_size: usize) -> TokenStream {
	let bounds = payload_bounds_tokens(payload, tag_size);
	let proofs = payload_schema_proofs(payload);

	match payload {
		VariantPayload::Unit => {
			quote! {
				#proofs
				#bounds
				Ok(#tag_size)
			}
		}
		VariantPayload::Fixed { ty } => {
			quote! {
				#proofs
				#bounds
				<#ty as pinapod::PinaPodFixed>::validate_prefix(__payload)?;
				Ok(__payload_end)
			}
		}
		VariantPayload::String { max, .. } => {
			quote! {
				#proofs
				#bounds

				pinapod::traits::validate_from_utf8_max::<#max>(__payload)?;

				Ok(__payload_end)
			}
		}
		VariantPayload::Vec { elem, .. } => {
			let mapped_elem = map_to_pod_type(elem);
			quote! {
				#proofs
				#bounds
				let __elems = unsafe {
					core::slice::from_raw_parts(
						__payload.as_ptr() as *const #mapped_elem,
						__count,
					)
				};
				<#mapped_elem as pinapod::ZcValidate>::validate_slice(__elems)?;
				Ok(__payload_end)
			}
		}
	}
}

fn validate_and_construct_ref_tokens(
	payload: &VariantPayload,
	name: &syn::Ident,
	tag_size: usize,
) -> TokenStream {
	let bounds = payload_bounds_tokens(payload, tag_size);
	let proofs = payload_schema_proofs(payload);

	match payload {
		VariantPayload::Unit => {
			quote! {
				#proofs
				#bounds
				Ok(Self::#name)
			}
		}
		VariantPayload::String { max, .. } => {
			quote! {
				#proofs
				#bounds
				let __value = pinapod::traits::str_from_utf8_max::<#max>(__payload)?;
				Ok(Self::#name(__value))
			}
		}
		VariantPayload::Vec { elem, .. } => {
			let mapped_elem = map_to_pod_type(elem);
			quote! {
				#proofs
				#bounds
				let __elems = unsafe {
					core::slice::from_raw_parts(
						__payload.as_ptr() as *const #mapped_elem,
						__count,
					)
				};
				<#mapped_elem as pinapod::ZcValidate>::validate_slice(__elems)?;
				Ok(Self::#name(__elems))
			}
		}
		VariantPayload::Fixed { ty } => {
			quote! {
				#proofs
				#bounds
				Ok(Self::#name(<#ty as pinapod::PinaPodFixed>::read_prefix(__payload)?))
			}
		}
	}
}

fn read_tag_expr(tag_size: usize, data: TokenStream) -> TokenStream {
	match tag_size {
		1 => quote! { #data[0] },
		2 => quote! { u16::from_le_bytes([#data[0], #data[1]]) },
		4 => quote! { u32::from_le_bytes([#data[0], #data[1], #data[2], #data[3]]) },
		8 => {
			quote! {
				u64::from_le_bytes([
					#data[0], #data[1], #data[2], #data[3],
					#data[4], #data[5], #data[6], #data[7],
				])
			}
		}
		_ => unreachable!("invalid repr size"),
	}
}

fn has_compact_attr(attrs: &[syn::Attribute]) -> bool {
	attrs.iter().any(|attr| {
		if !attr.path().is_ident("pinapod") {
			return false;
		}

		let mut found = false;
		let _ = attr.parse_nested_meta(|meta| {
			if meta.path.is_ident("compact") {
				found = true;
			}

			Ok(())
		});
		found
	})
}

fn parse_enum_repr(input: &DeriveInput) -> Option<String> {
	for attr in &input.attrs {
		if attr.path().is_ident("repr") {
			let mut repr_name = None;
			let _ = attr.parse_nested_meta(|meta| {
				if meta.path.is_ident("u8") {
					repr_name = Some("u8".to_string());
				} else if meta.path.is_ident("u16") {
					repr_name = Some("u16".to_string());
				} else if meta.path.is_ident("u32") {
					repr_name = Some("u32".to_string());
				} else if meta.path.is_ident("u64") {
					repr_name = Some("u64".to_string());
				}

				Ok(())
			});

			if repr_name.is_some() {
				return repr_name;
			}
		}
	}

	None
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn generic_compact_enums_receive_a_focused_diagnostic() {
		let input: DeriveInput = syn::parse_quote! {
			#[repr(u8)]
			enum GenericEvent<T> {
				Value(T) = 0,
			}
		};

		let output = generate(&input).to_string();

		assert!(output.contains("compact PinaPod enums do not support generic parameters"));
	}

	#[test]
	fn scalar_compact_enums_omit_prefix_writes() {
		let input: DeriveInput = syn::parse_quote! {
			#[repr(u8)]
			enum ScalarEvent {
				Empty = 0,
				Value(ScalarPayload) = 1,
			}
		};

		let output = generate(&input).to_string();

		assert!(!output.contains("__pinapod_check_prefix (value . len () , 1usize) ?"));
	}

	#[test]
	fn dynamic_compact_enums_use_checked_prefix_writes() {
		let input: DeriveInput = syn::parse_quote! {
			#[repr(u8)]
			enum DynamicEvent {
				Empty = 0,
				Label(pinapod::String<8>) = 1,
			}
		};

		let output = generate(&input).to_string();

		assert!(output.contains("__pinapod_check_prefix (value . len () , 1usize) ?"));
	}

	#[test]
	fn compact_enum_prefixes_receive_a_focused_diagnostic() {
		let input: DeriveInput = syn::parse_quote! {
			#[repr(u8)]
			enum InvalidPrefixEvent {
				Label(pinapod::PodString<8, 3>) = 0,
			}
		};

		let output = generate(&input).to_string();

		assert!(output.contains("PodString length prefix must be"));
	}

	#[test]
	fn fixed_payload_layout_walk_keeps_only_the_range_bound() {
		// `validate_layout` is the commit-entry check, so a fixed payload's
		// bounds half must be the pure range check: the region after the tag
		// must lie inside the allocation, and nothing more. The payload's own
		// semantic validation belongs to the boundaries that expose or persist
		// the value. The risk this test exists for is drift: semantic work
		// leaking into the layout walk restores element-proportional commit
		// cost, while a missing range bound would let relocation compute an
		// offset the buffer does not support.
		let input: DeriveInput = syn::parse_quote! {
			#[repr(u8)]
			enum MixedEvent {
				Empty = 0,
				Label(pinapod::String<8>) = 1,
				Point(FixedPayload) = 2,
			}
		};

		let output = generate(&input).to_string();

		let layout_start = output
			.find("fn validate_layout")
			.expect("the derive must emit a layout walk");
		let layout_end = output[layout_start..]
			.find("impl < 'a >")
			.map_or(output.len(), |offset| layout_start + offset);
		let layout = &output[layout_start..layout_end];

		assert!(
			layout.contains("BufferTooSmall"),
			"the layout walk must keep the fixed payload's range bound"
		);
		assert!(
			!layout.contains("validate_prefix"),
			"the layout walk must not interpret a fixed payload semantically"
		);
		assert!(
			!layout.contains("from_utf8"),
			"the layout walk must not run the string payload's semantic check"
		);

		// The full walk keeps both halves for every payload kind.
		assert!(output.contains("validate_prefix"));
		assert!(output.contains("from_utf8"));
	}

	#[test]
	fn vec_compact_enum_uses_checked_prefix_writes() {
		let input: DeriveInput = syn::parse_quote! {
			#[repr(u8)]
			enum VecEvent {
				Empty = 0,
				Items(pinapod::Vec<u32, 8>) = 1,
			}
		};

		let output = generate(&input).to_string();

		assert!(output.contains("validate_slice"));
		assert!(output.contains("try_update_or_len"));
	}

	#[test]
	fn generated_compact_enum_module_allows_host_large_stack_frames() {
		let input: DeriveInput = syn::parse_quote! {
			#[repr(u8)]
			enum CompactEvent {
				Empty = 0,
				Note(pinapod::String<32>) = 1,
			}
		};
		let output = generate(&input).to_string();

		assert!(
			output.contains(
				r#"cfg_attr (not (target_arch = "bpf") , allow (clippy :: large_stack_frames))"#
			),
			"expected host-only large_stack_frames allow on compact enum module: {output}"
		);
		assert!(
			!output.contains("solana"),
			"generated cfg_attr must not reference custom target_os values: {output}"
		);
	}
}
