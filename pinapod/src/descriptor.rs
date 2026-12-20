//! Descriptor-driven compact codec engine.
//!
//! Compact schemas compiled with the `compact-descriptor` feature (or annotated
//! with `#[pinapod(compact, codec = "table")]`) emit a compact metadata table
//! ([`CompactSchemaDesc`]) and delegate validation, preflight, atomic patching,
//! initialization, tail lookup, and diagnostics to the shared `#[inline(never)]`
//! functions in this module. Because one shared engine serves every compact
//! schema in a program, binary size scales with small `.rodata` tables instead
//! of per-schema unrolled control flow.
//!
//! This module is `#![no_std]`, allocation-free, and contains zero `unsafe`
//! code. Callers pass per-tail relocation workspace on their own stack via
//! `&mut [TailPlan]`, imposing no arbitrary upper bound on tail counts.

use crate::error::Diagnostic;
use crate::error::PinaPodError;
use crate::traits::validate_utf8_rfc3629;

/// Wire encoding kind of one compact tail field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailKind {
	/// Always-present UTF-8 string whose byte length prefix lives in the header.
	String,
	/// Always-present fixed-stride vector whose element count prefix lives in the header.
	Vec,
	/// Optional UTF-8 string whose 1-byte presence tag lives in the header and
	/// whose length prefix immediately precedes the payload when present.
	OptionString,
	/// Optional fixed-stride vector whose 1-byte presence tag lives in the header
	/// and whose element count prefix immediately precedes the payload when present.
	OptionVec,
}

impl TailKind {
	#[inline]
	const fn is_optional(self) -> bool {
		matches!(self, Self::OptionString | Self::OptionVec)
	}

	#[inline]
	const fn is_string(self) -> bool {
		matches!(self, Self::String | Self::OptionString)
	}
}

/// Monomorphic header validator function pointer stored in [`CompactSchemaDesc`].
pub type ValidateHeaderFn = fn(&[u8]) -> Result<(), PinaPodError>;

/// Monomorphic vector element slice validator function pointer stored in [`CompactTailDesc`].
pub type ValidateElemsFn = fn(&[u8], usize) -> Result<(), PinaPodError>;

/// Optional callback that validates staged inline patch inputs.
pub type ValidateInlineFn<'a> = &'a dyn Fn() -> Result<(), PinaPodError>;

/// Optional callback that writes staged inline patch fields into header bytes.
pub type WriteInlineFn<'a> = &'a mut dyn FnMut(&mut [u8]);

/// Optional callback that validates header bytes with per-field diagnostic attribution.
pub type DiagnoseHeaderFn<'a> = &'a dyn Fn(&[u8]) -> Result<(), Diagnostic>;

/// Static or stack-built metadata describing one compact tail field.
#[derive(Clone, Copy)]
pub struct CompactTailDesc {
	/// Wire encoding kind of this tail.
	pub kind: TailKind,
	/// Byte offset in the header of this tail's length prefix or 1-byte option tag.
	pub hdr_offset: usize,
	/// Byte width of the length prefix (`1`, `2`, `4`, or `8`).
	pub pfx: u8,
	/// Maximum active length (bytes for strings, element count for vectors).
	pub max: usize,
	/// Byte size of one element (`1` for strings, `size_of::<PodElem>()` for vectors).
	pub elem_size: usize,
	/// Optional semantic element validator for non-trivially-valid vector elements.
	///
	/// `None` for strings (validated as UTF-8 directly) and for vectors whose
	/// element type has `ZcValidate::TRIVIALLY_VALID == true`.
	pub validate_elems: Option<ValidateElemsFn>,
}

/// Static or stack-built metadata describing one compact struct schema.
#[derive(Clone, Copy)]
pub struct CompactSchemaDesc<'a> {
	/// Byte size of the fixed header (`HEADER_SIZE`).
	pub header_size: usize,
	/// Smallest valid allocation size (`MIN_SIZE`).
	pub min_size: usize,
	/// Largest valid allocation size (`MAX_SIZE`).
	pub max_size: usize,
	/// Byte granularity of valid allocation growth beyond [`Self::min_size`].
	pub tail_alignment: usize,
	/// Optional semantic header validator for non-trivially-valid inline fields.
	///
	/// `None` when `Header::TRIVIALLY_VALID` is `true`.
	pub validate_header: Option<ValidateHeaderFn>,
	/// Ordered descriptors for every compact tail field.
	pub tails: &'a [CompactTailDesc],
}

/// One staged tail edit passed by a compact patch to the descriptor engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailEdit<'a> {
	/// Leave this tail unchanged on update, or empty/absent on initialization.
	Keep,
	/// Explicitly clear an optional tail (`OptionString` or `OptionVec`) to `None`.
	Clear,
	/// Replace this tail with new active bytes and element/byte count.
	///
	/// For string tails, `bytes` must be valid UTF-8 and `bytes.len() == count`.
	/// For vector tails, `bytes.len() == count * elem_size`.
	Replace {
		/// Raw encoded payload bytes (without any length prefix).
		bytes: &'a [u8],
		/// Active length (byte count for strings, element count for vectors).
		count: usize,
	},
}

/// Per-tail relocation plan entry allocated on the caller's stack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TailPlan {
	/// Byte offset of this tail before an update.
	pub old_off: usize,
	/// Encoded byte length of this tail before an update (including inline
	/// prefix bytes for present optional tails).
	pub old_len: usize,
	/// Byte offset of this tail after an update.
	pub new_off: usize,
	/// Encoded byte length of this tail after an update (including inline
	/// prefix bytes for present optional tails).
	pub new_len: usize,
}

#[inline]
fn checked_add(left: usize, right: usize) -> Result<usize, PinaPodError> {
	left.checked_add(right).ok_or(PinaPodError::Overflow)
}

/// Overflow-checked multiplication that avoids 128-bit `__multi3` helpers on
/// 64-bit targets without native widening multiply (such as Solana SBF).
#[inline(never)]
fn checked_mul(left: usize, right: usize) -> Result<usize, PinaPodError> {
	if right == 0 {
		return Ok(0);
	}

	if left > usize::MAX / right {
		return Err(PinaPodError::Overflow);
	}

	Ok(left * right)
}

#[inline]
fn check_prefix(value: usize, width: u8) -> Result<(), PinaPodError> {
	if !matches!(width, 1 | 2 | 4 | 8) || (value as u64) > (u64::MAX >> (64 - u32::from(width) * 8))
	{
		return Err(PinaPodError::Overflow);
	}

	Ok(())
}

#[inline(never)]
fn copy_within_outlined(data: &mut [u8], src: usize, len: usize, dst: usize) {
	data.copy_within(src..src + len, dst);
}

#[inline(never)]
fn zero_slice(data: &mut [u8]) {
	data.fill(0);
}

#[inline(never)]
fn read_prefix(data: &[u8], offset: usize, width: u8) -> Result<usize, PinaPodError> {
	let end = checked_add(offset, usize::from(width))?;
	let bytes = data.get(offset..end).ok_or(PinaPodError::BufferTooSmall)?;

	if !matches!(width, 1 | 2 | 4 | 8) {
		return Err(PinaPodError::InvalidLength);
	}

	let mut value = 0u64;

	for &byte in bytes.iter().rev() {
		value = (value << 8) | u64::from(byte);
	}

	usize::try_from(value).map_err(|_| PinaPodError::InvalidLength)
}

#[inline(never)]
fn write_prefix(
	data: &mut [u8],
	offset: usize,
	width: u8,
	value: usize,
) -> Result<(), PinaPodError> {
	check_prefix(value, width)?;
	let end = checked_add(offset, usize::from(width))?;
	let dst = data
		.get_mut(offset..end)
		.ok_or(PinaPodError::BufferTooSmall)?;
	let mut remaining = value as u64;

	for slot in dst {
		*slot = remaining as u8;
		remaining >>= 8;
	}

	Ok(())
}

/// Parse one tail segment starting at `offset`, returning
/// `(encoded_len, payload_off, count, present)`.
///
/// When `strict` is `true`, validates `count <= tail.max` and optional tag
/// canonicality (`0 | 1`). When `semantic` is also `true`, runs UTF-8 or
/// element validation on the payload slice.
#[inline(never)]
fn inspect_tail(
	tail: &CompactTailDesc,
	hdr: &[u8],
	data: &[u8],
	offset: usize,
	strict: bool,
	semantic: bool,
) -> Result<(usize, usize, usize, bool), PinaPodError> {
	let (count, pfx_inline) = if tail.kind.is_optional() {
		let tag = *hdr
			.get(tail.hdr_offset)
			.ok_or(PinaPodError::BufferTooSmall)?;

		if tag == 0 {
			return Ok((0, offset, 0, false));
		}

		if strict && tag != 1 {
			return Err(PinaPodError::InvalidTag);
		}

		(read_prefix(data, offset, tail.pfx)?, usize::from(tail.pfx))
	} else {
		(read_prefix(hdr, tail.hdr_offset, tail.pfx)?, 0)
	};

	if strict && count > tail.max {
		return Err(PinaPodError::InvalidLength);
	}

	let payload_off = checked_add(offset, pfx_inline)?;
	let byte_len = if tail.kind.is_string() {
		count
	} else {
		checked_mul(count, tail.elem_size)?
	};
	let end = checked_add(payload_off, byte_len)?;
	let payload = data
		.get(payload_off..end)
		.ok_or(PinaPodError::BufferTooSmall)?;

	if semantic {
		if tail.kind.is_string() {
			validate_utf8_rfc3629(payload)?;
		} else if let Some(validate_elems) = tail.validate_elems {
			validate_elems(payload, count)?;
		}
	}

	Ok((end - offset, payload_off, count, true))
}

#[inline(never)]
fn edit_encoded_len(
	tail: &CompactTailDesc,
	edit: &TailEdit<'_>,
	old_len: usize,
) -> Result<usize, PinaPodError> {
	match edit {
		TailEdit::Keep => Ok(old_len),
		TailEdit::Clear => Ok(0),
		TailEdit::Replace { bytes, .. } => {
			if tail.kind.is_optional() {
				checked_add(usize::from(tail.pfx), bytes.len())
			} else {
				Ok(bytes.len())
			}
		}
	}
}

/// Validate staged tail edits against descriptor capacities, prefix widths,
/// element sizes, and element semantic validators.
#[inline(never)]
fn validate_tail_edits(
	desc: &CompactSchemaDesc<'_>,
	edits: &[TailEdit<'_>],
) -> Result<(), PinaPodError> {
	let n = desc.tails.len();

	if edits.len() != n {
		return Err(PinaPodError::InvalidLength);
	}

	let mut i = 0;

	while i < n {
		let tail = &desc.tails[i];

		match &edits[i] {
			TailEdit::Keep => {}
			TailEdit::Clear => {
				if !tail.kind.is_optional() {
					return Err(PinaPodError::InvalidLength);
				}
			}
			TailEdit::Replace { bytes, count } => {
				let count = *count;

				if count > tail.max {
					return Err(PinaPodError::Overflow);
				}

				check_prefix(count, tail.pfx)?;

				if tail.kind.is_string() {
					if bytes.len() != count {
						return Err(PinaPodError::InvalidLength);
					}
				} else {
					if tail.elem_size == 0 || bytes.len() != checked_mul(count, tail.elem_size)? {
						return Err(PinaPodError::InvalidLength);
					}

					if let Some(validate_elems) = tail.validate_elems {
						validate_elems(bytes, count)?;
					}
				}
			}
		}

		i += 1;
	}

	Ok(())
}

#[inline(never)]
fn write_tail_replace(
	tail: &CompactTailDesc,
	data: &mut [u8],
	offset: usize,
	bytes: &[u8],
	count: usize,
) -> Result<usize, PinaPodError> {
	let pfx = if tail.kind.is_optional() {
		write_prefix(data, offset, tail.pfx, count)?;
		usize::from(tail.pfx)
	} else {
		0
	};

	let payload_off = offset + pfx;

	if !bytes.is_empty() {
		let dst = data
			.get_mut(payload_off..payload_off + bytes.len())
			.ok_or(PinaPodError::BufferTooSmall)?;
		dst.copy_from_slice(bytes);
	}

	Ok(pfx + bytes.len())
}

#[inline(never)]
fn write_header_tails(
	desc: &CompactSchemaDesc<'_>,
	hdr: &mut [u8],
	edits: &[TailEdit<'_>],
	is_init: bool,
) -> Result<(), PinaPodError> {
	let n = desc.tails.len().min(edits.len());
	let mut i = 0;

	while i < n {
		let tail = &desc.tails[i];
		let edit = &edits[i];

		if tail.kind.is_optional() {
			let tag = match edit {
				TailEdit::Replace { .. } => Some(1u8),
				TailEdit::Clear => Some(0u8),
				TailEdit::Keep if is_init => Some(0u8),
				TailEdit::Keep => None,
			};

			if let Some(tag) = tag {
				*hdr.get_mut(tail.hdr_offset)
					.ok_or(PinaPodError::BufferTooSmall)? = tag;
			}
		} else {
			let count = match edit {
				TailEdit::Replace { count, .. } => Some(*count),
				TailEdit::Keep | TailEdit::Clear if is_init => Some(0),
				TailEdit::Keep | TailEdit::Clear => None,
			};

			if let Some(count) = count {
				write_prefix(hdr, tail.hdr_offset, tail.pfx, count)?;
			}
		}

		i += 1;
	}

	Ok(())
}

/// Validate the physical allocation length independently of active contents.
#[inline(never)]
pub fn validate_storage_len(desc: &CompactSchemaDesc<'_>, size: usize) -> Result<(), PinaPodError> {
	let tail = size.wrapping_sub(desc.min_size);

	if desc.tail_alignment == 0
		|| desc.min_size < desc.header_size
		|| desc.max_size < desc.min_size
		|| tail > desc.max_size - desc.min_size
		|| !tail.is_multiple_of(desc.tail_alignment)
	{
		return Err(PinaPodError::InvalidLength);
	}

	Ok(())
}

#[inline(never)]
fn validate_impl(
	desc: &CompactSchemaDesc<'_>,
	data: &[u8],
	semantic: bool,
) -> Result<usize, PinaPodError> {
	validate_storage_len(desc, data.len())?;
	let hdr = data.get(..desc.header_size).unwrap_or(data);

	if semantic {
		if let Some(validate_header) = desc.validate_header {
			validate_header(hdr)?;
		}
	}

	let mut tail_offset = desc.header_size;
	let mut i = 0;

	while i < desc.tails.len() {
		let (encoded_len, ..) =
			inspect_tail(&desc.tails[i], hdr, data, tail_offset, true, semantic)?;
		tail_offset = checked_add(tail_offset, encoded_len)?;
		i += 1;
	}

	Ok(tail_offset)
}

/// Validate only layout preconditions (allocation bounds, prefixes/tags, and
/// chained tail bounds) without running semantic header, UTF-8, or element checks.
#[inline(never)]
pub fn validate_layout(desc: &CompactSchemaDesc<'_>, data: &[u8]) -> Result<(), PinaPodError> {
	validate_impl(desc, data, false).map(|_| ())
}

/// Fully validate `data` (storage length, header, and every tail) and return
/// the active encoded byte length.
#[inline(never)]
pub fn validate_with_len(desc: &CompactSchemaDesc<'_>, data: &[u8]) -> Result<usize, PinaPodError> {
	validate_impl(desc, data, true)
}

#[inline(never)]
fn preflight_and_plan(
	desc: &CompactSchemaDesc<'_>,
	data: &[u8],
	edits: &[TailEdit<'_>],
	mut plans: Option<&mut [TailPlan]>,
	validate_inline_inputs: Option<ValidateInlineFn<'_>>,
) -> Result<(usize, usize), PinaPodError> {
	if let Some(validate_inline) = validate_inline_inputs {
		validate_inline()?;
	}

	validate_tail_edits(desc, edits)?;

	let n = desc.tails.len();

	if let Some(p) = plans.as_deref() {
		if p.len() != n {
			return Err(PinaPodError::InvalidLength);
		}
	}

	validate_storage_len(desc, data.len())?;
	let hdr = data.get(..desc.header_size).unwrap_or(data);

	if let Some(validate_header) = desc.validate_header {
		validate_header(hdr)?;
	}

	let mut old_off = desc.header_size;
	let mut new_off = desc.header_size;
	let mut i = 0;

	while i < n {
		let tail = &desc.tails[i];
		let (old_len, ..) = inspect_tail(tail, hdr, data, old_off, true, true)?;
		let new_len = edit_encoded_len(tail, &edits[i], old_len)?;

		if let Some(p) = plans.as_deref_mut() {
			p[i] = TailPlan {
				old_off,
				old_len,
				new_off,
				new_len,
			};
		}

		old_off = checked_add(old_off, old_len)?;
		new_off = checked_add(new_off, new_len)?;
		i += 1;
	}

	Ok((old_off, new_off))
}

/// Validate patch inputs and existing bytes in a single pass, returning
/// `(old_encoded_len, updated_len)`.
#[inline(never)]
pub fn preflight_lens(
	desc: &CompactSchemaDesc<'_>,
	data: &[u8],
	edits: &[TailEdit<'_>],
	validate_inline_inputs: Option<ValidateInlineFn<'_>>,
) -> Result<(usize, usize), PinaPodError> {
	preflight_and_plan(desc, data, edits, None, validate_inline_inputs)
}

/// Atomically apply a compact patch in place if `data` is large enough, or
/// return `Ok(Err(required_len))` without modifying `data` when growth is needed.
///
/// The caller supplies `plans` on its own stack with `plans.len() == desc.tails.len()`.
#[inline(never)]
pub fn try_update_or_len(
	desc: &CompactSchemaDesc<'_>,
	data: &mut [u8],
	edits: &[TailEdit<'_>],
	plans: &mut [TailPlan],
	validate_inline_inputs: Option<ValidateInlineFn<'_>>,
	write_inline: Option<WriteInlineFn<'_>>,
) -> Result<Result<usize, usize>, PinaPodError> {
	let (old_total, expected_len) =
		preflight_and_plan(desc, data, edits, Some(plans), validate_inline_inputs)?;

	if expected_len > data.len() {
		return Ok(Err(expected_len));
	}

	let n = desc.tails.len().min(edits.len()).min(plans.len());

	// Phase 1a: relocate unedited tails shifting backward (forward iteration).
	// Tail 0 starts at `header_size` in both layouts and can never shift.
	let mut i = 1;
	while i < n {
		let plan = plans[i];

		if matches!(edits[i], TailEdit::Keep) && plan.new_off < plan.old_off && plan.old_len > 0 {
			copy_within_outlined(data, plan.old_off, plan.old_len, plan.new_off);
		}

		i += 1;
	}

	// Phase 1b: relocate unedited tails shifting forward (reverse iteration).
	let mut i = n;
	while i > 1 {
		i -= 1;
		let plan = plans[i];

		if matches!(edits[i], TailEdit::Keep) && plan.new_off > plan.old_off && plan.old_len > 0 {
			copy_within_outlined(data, plan.old_off, plan.old_len, plan.new_off);
		}
	}

	// Phase 2: write edited tails into their final slots.
	let mut i = 0;
	while i < n {
		if let TailEdit::Replace { bytes, count } = edits[i] {
			write_tail_replace(&desc.tails[i], data, plans[i].new_off, bytes, count)?;
		}

		i += 1;
	}

	if expected_len < old_total {
		zero_slice(data.get_mut(expected_len..old_total).unwrap_or(&mut []));
	}

	let hdr = data.get_mut(..desc.header_size).unwrap_or(&mut []);
	write_header_tails(desc, hdr, edits, false)?;

	if let Some(write_inline) = write_inline {
		write_inline(hdr);
	}

	Ok(Ok(expected_len))
}

fn try_initialize(
	desc: &CompactSchemaDesc<'_>,
	data: &mut [u8],
	edits: &[TailEdit<'_>],
	validate_inline_inputs: Option<ValidateInlineFn<'_>>,
	write_inline: Option<WriteInlineFn<'_>>,
) -> Result<usize, PinaPodError> {
	validate_storage_len(desc, data.len())?;

	if let Some(validate_inline) = validate_inline_inputs {
		validate_inline()?;
	}

	validate_tail_edits(desc, edits)?;

	let n = desc.tails.len().min(edits.len());
	let mut expected_len = desc.header_size;
	let mut i = 0;

	while i < n {
		let new_len = edit_encoded_len(&desc.tails[i], &edits[i], 0)?;
		expected_len = checked_add(expected_len, new_len)?;
		i += 1;
	}

	if expected_len > data.len() {
		return Err(PinaPodError::BufferTooSmall);
	}

	validate_storage_len(desc, expected_len)?;

	{
		let hdr = data.get_mut(..desc.header_size).unwrap_or(&mut []);

		if let Some(write_inline) = write_inline {
			write_inline(hdr);
		}

		if let Some(validate_header) = desc.validate_header {
			validate_header(hdr)?;
		}

		write_header_tails(desc, hdr, edits, true)?;
	}

	let mut write_offset = desc.header_size;
	let mut i = 0;

	while i < n {
		if let TailEdit::Replace { bytes, count } = edits[i] {
			write_offset += write_tail_replace(&desc.tails[i], data, write_offset, bytes, count)?;
		}

		i += 1;
	}

	Ok(write_offset)
}

/// Write a compact patch into already-zeroed storage, validating the resulting
/// header and zeroing the entire destination if any step fails.
#[inline(never)]
pub fn initialize_zeroed(
	desc: &CompactSchemaDesc<'_>,
	data: &mut [u8],
	edits: &[TailEdit<'_>],
	validate_inline_inputs: Option<ValidateInlineFn<'_>>,
	write_inline: Option<WriteInlineFn<'_>>,
) -> Result<usize, PinaPodError> {
	let result = try_initialize(desc, data, edits, validate_inline_inputs, write_inline);

	if result.is_err() {
		zero_slice(data);
	}

	result
}

/// Locate tail `index` in a validated compact buffer, returning
/// `Some((payload_offset, count))` or `None` when an optional tail is absent
/// (or when `index` / bounds are invalid).
///
/// For string tails, `count` is the active byte length. For vector tails,
/// `count` is the active element count. For optional tails, `payload_offset`
/// points past the inline length prefix directly to the payload bytes.
#[inline(never)]
pub fn tail_range(
	desc: &CompactSchemaDesc<'_>,
	data: &[u8],
	index: usize,
) -> Option<(usize, usize)> {
	let target = desc.tails.get(index)?;
	let hdr = data.get(..desc.header_size)?;
	let mut offset = desc.header_size;

	for tail in desc.tails.get(..index)? {
		let (encoded_len, ..) = inspect_tail(tail, hdr, data, offset, false, false).ok()?;
		offset = offset.checked_add(encoded_len)?;
	}

	let (_, payload_off, count, present) =
		inspect_tail(target, hdr, data, offset, false, false).ok()?;

	present.then_some((payload_off, count))
}

/// Field-attributing counterpart of [`validate_with_len`].
///
/// Allocation errors are attributed to `schema_name`, inline header errors are
/// attributed by `diagnose_header`, and tail errors are attributed to the
/// corresponding entry in `tail_names`.
#[inline(never)]
pub fn diagnose(
	desc: &CompactSchemaDesc<'_>,
	schema_name: &'static str,
	tail_names: &[&'static str],
	diagnose_header: Option<DiagnoseHeaderFn<'_>>,
	data: &[u8],
) -> Result<(), Diagnostic> {
	if let Err(error) = validate_storage_len(desc, data.len()) {
		return Err(Diagnostic::new(schema_name, error));
	}

	let hdr = data.get(..desc.header_size).unwrap_or(data);

	if let Some(diagnose_header) = diagnose_header {
		diagnose_header(hdr)?;
	}

	let mut tail_offset = desc.header_size;
	let mut i = 0;

	while i < desc.tails.len() {
		let field_name = tail_names.get(i).copied().unwrap_or(schema_name);
		let (encoded_len, ..) = inspect_tail(&desc.tails[i], hdr, data, tail_offset, true, true)
			.map_err(|error| Diagnostic::new(field_name, error))?;
		tail_offset += encoded_len;
		i += 1;
	}

	Ok(())
}
