//! Derive macros for `pinapod`.
//!
//! <!-- {=pinapodDeriveIntro|trim|linePrefix:"//! ":true} -->
//! `pinapod-derive` implements `#[derive(PinaPod)]`, generating alignment-one zero-copy representations, validated readers, field-attributed diagnostics, value traits (`PartialEq`, `Eq`, `Hash`, `Debug`), `to_native()` materialization, and atomic compact patches for Rust structs and enums.
//!
//! Depend on [`pinapod`](https://crates.io/crates/pinapod), which re-exports the derive macro alongside its runtime traits and keeps both crates locked to the exact same version.<!-- {/pinapodDeriveIntro} -->
//!
//! # Layouts
//!
//! A derive without arguments generates a fixed schema whose size is known at compile
//! time. `#[pinapod(compact)]` generates a compact schema instead: fixed fields stay in a
//! header while string and vector payloads move to dynamic tails, so the allocation
//! tracks active data. Compact enums (`#[pinapod(compact)] #[repr(u8..=u64)]`) pack
//! variant payloads directly after the discriminant tag.
//!
//! ```ignore
//! use pinapod::PinaPod;
//!
//! #[derive(PinaPod)]
//! struct Fixed {
//!     authority: [u8; 32],
//!     amount: u64,
//! }
//!
//! #[derive(PinaPod)]
//! #[pinapod(compact)]
//! struct Compact {
//!     authority: [u8; 32],
//!     note: pinapod::String<128>,
//! }
//! ```
//!
//! # Container fields
//!
//! <!-- {=podContainerRecognitionRule|trim|linePrefix:"//! ":true} -->
//! The derive classifies a field as a dynamic container when it is spelled as an unqualified `String`, `PodString`, `Vec`, `PodVec`, or `Option`, a literal `pinapod::`, `pinapod::pod::`, or `pina::` path, or `core::option::Option` / `std::option::Option`. Every other path — including a renamed dependency alias such as `wire::String<8>` — is treated as fixed inline storage and must implement `ZcField` (import `use wire::String;` and write `String<8>` to select a dynamic tail).
//!
//! Because recognition matches literal path segments, avoid naming a local module `pinapod` or `pina` with custom `String`/`PodString`/`Vec`/`PodVec`/`Option` types, or reference them via an unambiguous path. A type name alone never grants a built-in mapping: a caller-local `struct i8(bool)` still fails to compile as a schema field.<!-- {/podContainerRecognitionRule} -->
//!
//! <!-- {=podPrefixAttributeRejection|trim|linePrefix:"//! ":true} -->
//! The derive rejects `#[pinapod(prefix = u16)]`. Prefix width belongs in the field type, so the declaration shows the exact wire representation and preserves the width through nested fields.<!-- {/podPrefixAttributeRejection} -->
//!
//! ```ignore
//! use pinapod::PinaPod;
//!
//! #[derive(PinaPod)]
//! struct Archive {
//!     label: pinapod::PodString<300, 2>,
//!     values: pinapod::PodVec<u64, 1024, 2>,
//! }
//! ```
//!
//! # Errors
//!
//! Every unsupported declaration is a compile error rather than a silent fallback. The
//! derive rejects a wrong layout for a type, a capacity that cannot fit its prefix, an
//! unsupported nesting inside a compact tail, and a caller-local type that shadows a
//! primitive's name.

#![allow(
	clippy::match_wildcard_for_single_variants,
	reason = "the wildcard preserves a concise fallback for future syn data variants"
)]

use proc_macro::TokenStream;
use proc_macro_crate::FoundCrate;
use proc_macro_crate::crate_name;
use proc_macro2::Group;
use proc_macro2::TokenStream as TokenStream2;
use proc_macro2::TokenTree;
use quote::format_ident;
use quote::quote;
use syn::DeriveInput;
use syn::parse_macro_input;

mod compact;
mod compact_enum;
mod fixed;
mod schema;
mod type_map;

/// Suppress `clippy::large_stack_frames` on derive-generated items during host
/// builds without affecting BPF targets or caller-written functions.
///
/// Using only the built-in `target_arch = "bpf"` predicate avoids triggering
/// `unexpected_cfgs` in downstream crates that do not register custom `cfg`
/// values.
pub(crate) fn host_allow_large_stack_frames() -> TokenStream2 {
	quote! {
		#[cfg_attr(not(target_arch = "bpf"), allow(clippy::large_stack_frames))]
	}
}

/// Generates the `PinaPod` storage, reader, and writer for a struct or enum.
///
/// # Struct options
///
/// Options are passed as arguments to `#[pinapod(...)]`:
///
/// <!-- {=podDeriveStructOptions|trim|linePrefix:"/// ":true} -->
/// - `compact` — generate a compact layout with a fixed header and packed dynamic tails. Without it, the schema uses a fixed layout of `Type::SIZE` bytes.
/// - `no_inherent` — suppress inherent schema helper methods so an enclosing framework can expose account-aware methods with the same names while keeping all `PinaPodFixed` / `PinaPodCompact` trait implementations. Structs only.
/// - `crate = path::to::pinapod` — override the resolved `pinapod` crate path when re-exporting `PinaPod` through another crate.<!-- {/podDeriveStructOptions} -->
///
/// # Field options
///
/// <!-- {=podDeriveFieldOptions|trim|linePrefix:"/// ":true} -->
/// - `skip_accessor` — keep the field in storage and validation, but generate no convenience accessor method.
/// - `skip_patch` — keep the field in compact storage and validation, but omit it from the generated patch builder. Frameworks use this for metadata such as account discriminators that application code must not overwrite.<!-- {/podDeriveFieldOptions} -->
///
/// <!-- {=podPrefixAttributeRejection|trim|linePrefix:"/// ":true} -->
/// The derive rejects `#[pinapod(prefix = u16)]`. Prefix width belongs in the field type, so the declaration shows the exact wire representation and preserves the width through nested fields.<!-- {/podPrefixAttributeRejection} -->
///
/// # Generated surface
///
/// The derive generates an inherent `impl` with schema helpers, plus the `pinapod` trait
/// implementations for the chosen layout. A fixed schema gets inherent `SIZE`,
/// `read_exact`, `read_exact_mut`, `read_prefix`, `read_prefix_mut`, `validate_exact`,
/// `validate_prefix`, `initialize`, and `diagnose` methods (with `initialize_zeroed`
/// available through the `PinaPodFixed` trait). A compact schema gets its size
/// constants, `read_prefix`, and atomic `*Patch` methods (`updated_len`,
/// `try_update_or_len`, `update`, `initialize`, `initialize_zeroed`); compact structs
/// also expose `diagnose`.
///
/// Fixed companions and compact struct `*Ref` views conditionally implement `PartialEq`,
/// `Eq`, `Hash`, and `Debug` over active content plus `to_native()` via `FromZc`.
/// Compact enum `*Ref` views expose their validated variants directly and do not
/// generate `diagnose`, `PartialEq`, `Eq`, `Hash`, `Debug`, or `to_native()`.
#[proc_macro_derive(PinaPod, attributes(pinapod))]
pub fn derive_pina_pod(input: TokenStream) -> TokenStream {
	derive(input)
}

fn derive(input: TokenStream) -> TokenStream {
	let input = parse_macro_input!(input as DeriveInput);

	let options = match schema::parse_layout(&input.attrs) {
		Ok(options) => options,
		Err(error) => return error.to_compile_error().into(),
	};

	let is_compact = options.is_compact;

	let crate_path = match resolve_pinapod_path(options.crate_path.as_ref()) {
		Ok(path) => path,
		Err(error) => return error.to_compile_error().into(),
	};

	let output = match &input.data {
		syn::Data::Enum(_) => {
			if options.no_inherent {
				return syn::Error::new_spanned(
					&input.ident,
					"`no_inherent` is only supported on PinaPod structs",
				)
				.to_compile_error()
				.into();
			}

			if let Err(error) = validate_enum_attributes(&input, &options) {
				return error.to_compile_error().into();
			}

			if is_compact {
				compact_enum::generate(&input)
			} else {
				fixed::generate_enum(&input)
			}
		}
		syn::Data::Struct(_) => {
			let schema = match schema::Schema::parse_with_options(&input, &options) {
				Ok(s) => s,
				Err(e) => return e.into(),
			};
			if schema.is_compact {
				compact::generate(&schema)
			} else {
				fixed::generate(&schema)
			}
		}
		_ => {
			let msg = "PinaPod only supports structs and enums";
			return quote::quote! { compile_error!(#msg); }.into();
		}
	};

	replace_pinapod_paths(output, &crate_path).into()
}

fn resolve_pinapod_path(explicit: Option<&syn::Path>) -> syn::Result<TokenStream2> {
	if let Some(path) = explicit {
		return Ok(quote! { #path });
	}

	match crate_name("pinapod") {
		Ok(FoundCrate::Itself) => Ok(quote! { crate }),
		Ok(FoundCrate::Name(name)) => {
			let ident = format_ident!("{}", name.replace('-', "_"));
			Ok(quote! { ::#ident })
		}
		Err(error) => {
			Err(syn::Error::new(
				proc_macro2::Span::call_site(),
				format!(
					"could not resolve the `pinapod` crate: {error}; reexports must set \
					 `#[pinapod(crate = path::to::pinapod)]`"
				),
			))
		}
	}
}

/// Replace leading generated `pinapod::` paths after generation.
///
/// User-written nested paths such as `pina::pinapod::String` remain intact;
/// only an identifier that begins a path is replaced. Keeping this as a final
/// token pass lets the fixed and compact generators share one resolution rule.
fn replace_pinapod_paths(input: TokenStream2, replacement: &TokenStream2) -> TokenStream2 {
	let mut output = TokenStream2::new();
	let mut preceding_colons = 0_u8;

	for token in input {
		match token {
			TokenTree::Ident(ident) if ident == "pinapod" && preceding_colons < 2 => {
				output.extend(replacement.clone());
				preceding_colons = 0;
			}

			TokenTree::Group(group) => {
				let mut replaced = Group::new(
					group.delimiter(),
					replace_pinapod_paths(group.stream(), replacement),
				);
				replaced.set_span(group.span());
				output.extend([TokenTree::Group(replaced)]);
				preceding_colons = 0;
			}
			token => {
				preceding_colons = match &token {
					TokenTree::Punct(punct) if punct.as_char() == ':' => {
						preceding_colons.saturating_add(1)
					}

					_ => 0,
				};

				output.extend([token]);
			}
		}
	}

	output
}

fn validate_enum_attributes(
	input: &DeriveInput,
	options: &schema::LayoutOptions,
) -> syn::Result<()> {
	if options.codec.is_some() {
		return Err(syn::Error::new_spanned(
			&input.ident,
			"`codec` is only supported on compact PinaPod structs",
		));
	}

	let is_compact = options.is_compact;
	let syn::Data::Enum(data) = &input.data else {
		return Ok(());
	};

	for variant in &data.variants {
		let mut seen_compact = false;

		for attr in &variant.attrs {
			if !attr.path().is_ident("pinapod") {
				continue;
			}

			attr.parse_nested_meta(|meta| {
				if !meta.path.is_ident("compact") {
					return Err(meta.error(
						"unsupported PinaPod enum-variant option; only `compact` is supported",
					));
				}

				if !is_compact {
					return Err(meta.error(
						"`compact` payloads are only supported on variants of a compact PinaPod \
						 enum",
					));
				}

				if seen_compact {
					return Err(meta.error("duplicate `compact` option"));
				}

				if meta.input.peek(syn::Token![=]) || meta.input.peek(syn::token::Paren) {
					return Err(meta.error("`compact` does not accept a value"));
				}

				seen_compact = true;
				Ok(())
			})?;
		}

		for field in &variant.fields {
			if let Some(attr) = field
				.attrs
				.iter()
				.find(|attr| attr.path().is_ident("pinapod"))
			{
				return Err(syn::Error::new_spanned(
					attr,
					"PinaPod attributes are not supported on enum payload fields",
				));
			}
		}
	}

	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn layout_parser_rejects_unknown_and_duplicate_options() {
		let unknown: DeriveInput = syn::parse_quote! {
			#[pinapod(prefix = u16)]
			struct Invalid { value: u8 }
		};
		let duplicate: DeriveInput = syn::parse_quote! {
			#[pinapod(compact, compact)]
			struct Invalid { value: u8 }
		};

		let unknown_error = schema::parse_layout(&unknown.attrs)
			.unwrap_err()
			.to_string();
		let duplicate_error = schema::parse_layout(&duplicate.attrs)
			.unwrap_err()
			.to_string();

		assert!(unknown_error.contains(
			"expected `compact`, `no_inherent`, `codec = \"inline\" | \"table\"`, or `crate = \
			 path`"
		));
		assert!(duplicate_error.contains("duplicate `compact` option"));
	}

	#[test]
	fn enum_attributes_reject_codec_option() {
		let input: DeriveInput = syn::parse_quote! {
			#[pinapod(compact, codec = "table")]
			#[repr(u8)]
			enum InvalidEnum {
				A = 0,
			}
		};
		let options = schema::parse_layout(&input.attrs).unwrap();
		let error = validate_enum_attributes(&input, &options)
			.unwrap_err()
			.to_string();
		assert!(error.contains("`codec` is only supported on compact PinaPod structs"));
	}

	#[test]
	fn generated_crate_paths_are_replaced_without_touching_nested_reexports() {
		let input = quote! {
			pinapod::PinaPod;
			<pinapod::String<8> as pinapod::ZcField>::Pod;
			pina::pinapod::String<8>;
		};
		let replacement = quote! { ::renamed_pinapod };
		let output = replace_pinapod_paths(input, &replacement).to_string();

		assert!(output.contains(":: renamed_pinapod :: PinaPod"));
		assert!(output.contains("as :: renamed_pinapod :: ZcField"));
		assert!(output.contains("pina :: pinapod :: String"));
	}
}
