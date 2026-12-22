//! The representation contracts that a `PinaPod` schema implements.
//!
//! [`PinaPod`] marks a generated schema. [`PinaPodFixed`] and [`PinaPodCompact`] add the
//! read, validation, and update operations for the two layouts, and [`PinaPodPatch`]
//! carries one preflighted compact update.
//!
//! The remaining traits describe storage: [`ZcValidate`] checks that initialized bytes
//! hold a semantic value, [`ZcElem`] states the unsafe representation contract for a
//! stored type, and [`ZcField`] maps a native schema field to its stored pod.
//!
//! Implementing [`PinaPodFixed`], [`PinaPodCompact`], [`ZcElem`], or [`ZcField`] by hand
//! is unsafe, because each carries a contract that safe readers rely on. Prefer
//! `#[derive(PinaPod)]`.

use crate::error::PinaPodError;
use crate::pod::*;

/// Validation trait for stored (pod) types.
/// Each pod type knows how to validate itself.
pub trait ZcValidate: Copy {
	/// Whether every initialized bit pattern of `Self` is semantically valid.
	///
	/// Defaults to `false` (fail-closed) so manual and restricted-domain
	/// implementations never skip validation by accident. Only types whose
	/// [`validate_ref`](Self::validate_ref) unconditionally returns `Ok(())`
	/// for every initialized bit pattern may set this to `true`.
	const TRIVIALLY_VALID: bool = false;

	/// Validate that this value's bytes represent a valid state.
	fn validate_ref(value: &Self) -> Result<(), PinaPodError>;

	/// Validate every element of a stored array of this type.
	///
	/// An array's stored validity is exactly its elements' validity, so this
	/// defaults to walking the array and calling
	/// [`validate_ref`](Self::validate_ref) on each item. That walk is
	/// load-bearing for any element with a restricted domain: it is what
	/// rejects a non-canonical `PodBool` byte, an out-of-range container prefix,
	/// or non-UTF-8 string bytes. When [`Self::TRIVIALLY_VALID`] is `true`,
	/// the compile-time constant guard returns `Ok(())` immediately without
	/// emitting a loop, keeping all-POD structs and byte arrays on the same
	/// zero-cost path even under SBF `-C opt-level=3`.
	#[inline(always)]
	fn validate_array<const N: usize>(value: &[Self; N]) -> Result<(), PinaPodError> {
		if Self::TRIVIALLY_VALID {
			return Ok(());
		}

		for item in value {
			Self::validate_ref(item)?;
		}

		Ok(())
	}

	/// Validate every element of a slice of this type.
	///
	/// A slice's stored validity is exactly its elements' validity, so this
	/// defaults to walking the slice and calling
	/// [`validate_ref`](Self::validate_ref) on each item. When
	/// [`Self::TRIVIALLY_VALID`] is `true`, the compile-time constant guard
	/// removes the loop outright before SBF codegen.
	///
	/// Generated code walks a stored tail through this method rather than
	/// spelling the loop at every emission site.
	#[inline(always)]
	fn validate_slice(value: &[Self]) -> Result<(), PinaPodError> {
		if Self::TRIVIALLY_VALID {
			return Ok(());
		}

		for item in value {
			Self::validate_ref(item)?;
		}

		Ok(())
	}
}

// --- ZcValidate: trivially valid types (all bit patterns valid) ---
impl ZcValidate for u8 {
	const TRIVIALLY_VALID: bool = true;

	#[inline(always)]
	fn validate_ref(_: &Self) -> Result<(), PinaPodError> {
		Ok(())
	}

	#[inline(always)]
	fn validate_array<const N: usize>(_: &[Self; N]) -> Result<(), PinaPodError> {
		Ok(())
	}

	#[inline(always)]
	fn validate_slice(_: &[Self]) -> Result<(), PinaPodError> {
		Ok(())
	}
}

impl ZcValidate for i8 {
	const TRIVIALLY_VALID: bool = true;

	#[inline(always)]
	fn validate_ref(_: &Self) -> Result<(), PinaPodError> {
		Ok(())
	}

	#[inline(always)]
	fn validate_array<const N: usize>(_: &[Self; N]) -> Result<(), PinaPodError> {
		Ok(())
	}

	#[inline(always)]
	fn validate_slice(_: &[Self]) -> Result<(), PinaPodError> {
		Ok(())
	}
}

macro_rules! impl_zc_validate_trivial {
    ($($ty:ty),*) => {
        $(
            impl ZcValidate for $ty {
                const TRIVIALLY_VALID: bool = true;

                #[inline(always)]
                fn validate_ref(_: &Self) -> Result<(), PinaPodError> { Ok(()) }

                #[inline(always)]
                fn validate_array<const N: usize>(_: &[Self; N]) -> Result<(), PinaPodError> {
                    Ok(())
                }

                #[inline(always)]
                fn validate_slice(_: &[Self]) -> Result<(), PinaPodError> { Ok(()) }
            }
        )*
    };
}

impl_zc_validate_trivial!(
	PodU16, PodU32, PodU64, PodU128, PodI16, PodI32, PodI64, PodI128
);

// Arrays validate per element. The element type decides how: a trivially valid
// element answers with a no-op that contains no loop, while a restricted-domain
// element walks every item. See `ZcValidate::validate_array`.
impl<T: ZcValidate, const N: usize> ZcValidate for [T; N] {
	const TRIVIALLY_VALID: bool = T::TRIVIALLY_VALID;

	#[inline(always)]
	fn validate_ref(value: &Self) -> Result<(), PinaPodError> {
		<T as ZcValidate>::validate_array(value)
	}
}

// --- ZcValidate: PodBool (byte must be 0 or 1) ---
impl ZcValidate for PodBool {
	#[inline(always)]
	fn validate_ref(value: &Self) -> Result<(), PinaPodError> {
		// SAFETY: PodBool is #[repr(transparent)] over [u8; 1], alignment 1.
		// Dereferencing as *const u8 reads the single stored byte.
		let byte = unsafe { *(value as *const PodBool as *const u8) };

		if byte > 1 {
			Err(PinaPodError::InvalidBool)
		} else {
			Ok(())
		}
	}
}

const HIGH_BITS_64: u64 = 0x8080_8080_8080_8080;
#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
const HIGH_BITS_32: u32 = 0x8080_8080;

/// Fast branch-minimal SWAR ASCII check for slices shorter than 8 bytes.
#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
#[inline(always)]
fn is_ascii_fast_lt_8(bytes: &[u8]) -> bool {
	if let (Some(first), Some(last)) = (bytes.first_chunk::<4>(), bytes.last_chunk::<4>()) {
		let acc = u32::from_ne_bytes(*first) | u32::from_ne_bytes(*last);
		return (acc & HIGH_BITS_32) == 0;
	}

	let len = bytes.len();
	if len == 0 {
		return true;
	}

	let acc = bytes[0] | bytes[len - 1] | bytes[len >> 1];
	(acc & 0x80) == 0
}

#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
#[inline(always)]
fn chunk16_or(chunk: &[u8; 16]) -> u64 {
	let (chunks, _) = chunk.as_chunks::<8>();
	u64::from_ne_bytes(chunks[0]) | u64::from_ne_bytes(chunks[1])
}

#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
#[inline(always)]
fn chunk32_or(chunk: &[u8; 32]) -> u64 {
	let (chunks, _) = chunk.as_chunks::<8>();
	u64::from_ne_bytes(chunks[0])
		| u64::from_ne_bytes(chunks[1])
		| u64::from_ne_bytes(chunks[2])
		| u64::from_ne_bytes(chunks[3])
}

#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
#[inline(never)]
fn is_ascii_fast_long(bytes: &[u8]) -> bool {
	let mut acc = 0u64;
	let mut rest = bytes;

	while let Some((chunk, tail)) = rest.split_first_chunk::<16>() {
		acc |= chunk16_or(chunk);
		rest = tail;
	}

	if let Some((first, last)) = rest.first_chunk::<8>().zip(rest.last_chunk::<8>()) {
		acc |= u64::from_ne_bytes(*first) | u64::from_ne_bytes(*last);
		return (acc & HIGH_BITS_64) == 0;
	}

	(acc & HIGH_BITS_64) == 0 && is_ascii_fast_lt_8(rest)
}

/// Fast alignment-free SWAR ASCII check specialized for a known upper bound `MAX`.
///
/// Pure ASCII (`byte < 0x80`) is a strict subset of valid UTF-8. Using fixed-width
/// overlapping `u64` chunks for `len <= 64` and gating wider tiers on `MAX` prevents
/// LLVM from emitting loop/vectorization prologues for small bounded strings while
/// remaining exact even if a caller passes a slice longer than `MAX`.
#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
#[inline(always)]
fn is_ascii_fast_max<const MAX: usize>(bytes: &[u8]) -> bool {
	let (Some(first8), Some(last8)) = (bytes.first_chunk::<8>(), bytes.last_chunk::<8>()) else {
		return is_ascii_fast_lt_8(bytes);
	};

	if bytes.len() <= 16 {
		let acc = u64::from_ne_bytes(*first8) | u64::from_ne_bytes(*last8);
		return (acc & HIGH_BITS_64) == 0;
	}

	if MAX > 16 && bytes.len() <= 32 {
		// SAFETY: `16 < bytes.len() <= 32`, and `[u8; 16]` has alignment 1, so
		// `[0..16]` and `[len-16..len]` are in bounds and cover `[0..len]`.
		let (first, last) = unsafe {
			let ptr = bytes.as_ptr();
			(
				&*(ptr as *const [u8; 16]),
				&*(ptr.add(bytes.len() - 16) as *const [u8; 16]),
			)
		};
		let acc = chunk16_or(first) | chunk16_or(last);
		return (acc & HIGH_BITS_64) == 0;
	}

	if MAX > 32 && bytes.len() <= 64 {
		// SAFETY: `MAX > 32` implies `MAX > 16`, so the branch above already
		// handled `bytes.len() <= 32`. Thus `32 < bytes.len() <= 64`, and
		// `[0..32]` and `[len-32..len]` are in bounds and cover `[0..len]`.
		let (first, last) = unsafe {
			let ptr = bytes.as_ptr();
			(
				&*(ptr as *const [u8; 32]),
				&*(ptr.add(bytes.len() - 32) as *const [u8; 32]),
			)
		};
		let acc = chunk32_or(first) | chunk32_or(last);
		return (acc & HIGH_BITS_64) == 0;
	}

	is_ascii_fast_long(bytes)
}

/// Exact, allocation-free, zero-`unsafe` RFC 3629 UTF-8 validator.
///
/// Uses an 8-byte SWAR ASCII fast loop followed by a zero-`.rodata` 12-bit
/// nibble-mask state machine so SBF/BPF builds stay compact while matching
/// [`core::str::from_utf8`] on every byte sequence:
/// - `0x00..=0x7F`: 1-byte ASCII
/// - `0xC2..=0xDF`, `0x80..=0xBF`: 2-byte (`U+0080..=U+07FF`, rejects overlong `0xC0..=0xC1`)
/// - `0xE0`, `0xA0..=0xBF`, `0x80..=0xBF`: 3-byte (`U+0800..=U+0FFF`, rejects overlong)
/// - `0xE1..=0xEC | 0xEE..=0xEF`, `0x80..=0xBF`, `0x80..=0xBF`: 3-byte
/// - `0xED`, `0x80..=0x9F`, `0x80..=0xBF`: 3-byte (rejects UTF-16 surrogates `U+D800..=U+DFFF`)
/// - `0xF0`, `0x90..=0xBF`, `0x80..=0xBF`, `0x80..=0xBF`: 4-byte (`U+10000..=U+3FFFF`, rejects overlong)
/// - `0xF1..=0xF3`, `0x80..=0xBF`, `0x80..=0xBF`, `0x80..=0xBF`: 4-byte
/// - `0xF4`, `0x80..=0x8F`, `0x80..=0xBF`, `0x80..=0xBF`: 4-byte (rejects `> U+10FFFF`)
#[inline(never)]
pub(crate) fn validate_utf8_rfc3629(mut rest: &[u8]) -> Result<(), PinaPodError> {
	// 4-bit allowed-continuation-nibble masks (bits 0..=3 correspond to
	// high nibbles `0x8..=0xB`, i.e. `0x80..=0xBF`), packed LSB-first:
	//   `0xE0..=0xEF`: E0 => 0xC (`A0..BF`), ED => 0x3 (`80..9F`), others => 0xF (`80..BF`).
	//   `0xF0..=0xF4`: F0 => 0xE (`90..BF`), F4 => 0x1 (`80..8F`), F1..F3 => 0xF (`80..BF`).
	const LEAD_E: u64 = 0xFF3F_FFFF_FFFF_FFFC;
	const LEAD_F: u64 = 0x0001_FFFE;

	while let Some(chunk) = rest.first_chunk::<8>() {
		if (u64::from_ne_bytes(*chunk) & HIGH_BITS_64) != 0 {
			break;
		}

		rest = &rest[8..];
	}

	// Each pending continuation byte occupies 4 bits in `state` (at most 3
	// bytes = 12 bits). The low 4 bits hold the valid `0x8..=0xB` nibble mask
	// for the next byte; `state >>= 4` advances to the following continuation.
	let mut state: usize = 0;
	for &byte in rest {
		let b = usize::from(byte);
		if state != 0 {
			let nibble = (b >> 4).wrapping_sub(8);
			if nibble >= 4 || ((state >> nibble) & 1) == 0 {
				break;
			}
			state >>= 4;
		} else if b >= 0x80 {
			if b.wrapping_sub(0xC2) > 0x32 {
				state = 1;
				break;
			}
			state = if b < 0xE0 {
				0x00F
			} else {
				let table = if b < 0xF0 { LEAD_E } else { LEAD_F };
				let hi = 0x0F0 | ((b & 0x10) * 0xF0);
				hi | (((table >> ((b & 0xF) << 2)) as usize) & 0xF)
			};
		}
	}

	if state != 0 {
		return Err(PinaPodError::InvalidUtf8);
	}

	Ok(())
}

#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
#[cold]
#[inline(never)]
fn validate_from_utf8_slow(bytes: &[u8]) -> Result<(), PinaPodError> {
	#[cfg(feature = "compact-descriptor")]
	{
		validate_utf8_rfc3629(bytes)
	}

	#[cfg(not(feature = "compact-descriptor"))]
	{
		if core::str::from_utf8(bytes).is_err() {
			return Err(PinaPodError::InvalidUtf8);
		}

		Ok(())
	}
}

/// Validate that `bytes` is valid UTF-8, taking an inline ASCII fast path
/// specialized for a declared maximum byte length `MAX` on host targets and
/// calling the shared compact RFC 3629 validator (with an 8-byte SWAR ASCII
/// fast loop) on Solana SBF/BPF targets to keep program `.text` small.
#[doc(hidden)]
#[inline(always)]
pub fn validate_from_utf8_max<const MAX: usize>(bytes: &[u8]) -> Result<(), PinaPodError> {
	#[cfg(any(target_os = "solana", target_arch = "bpf"))]
	{
		validate_utf8_rfc3629(bytes)
	}

	#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
	{
		if is_ascii_fast_max::<MAX>(bytes) {
			return Ok(());
		}

		validate_from_utf8_slow(bytes)
	}
}

/// Validate that `bytes` is valid UTF-8, taking an inline ASCII fast path and
/// falling back to full UTF-8 validation for multi-byte sequences.
#[doc(hidden)]
#[inline(always)]
pub fn validate_from_utf8(bytes: &[u8]) -> Result<(), PinaPodError> {
	validate_from_utf8_max::<{ usize::MAX }>(bytes)
}

/// Validate that `bytes` is valid UTF-8 and return it as `&str`, using an inline
/// ASCII fast path specialized for `MAX` before falling back to full UTF-8 validation.
#[doc(hidden)]
#[inline(always)]
pub fn str_from_utf8_max<const MAX: usize>(bytes: &[u8]) -> Result<&str, PinaPodError> {
	validate_from_utf8_max::<MAX>(bytes)?;

	// SAFETY: `validate_from_utf8_max` proved `bytes` is either pure ASCII (valid
	// UTF-8) or accepted by `core::str::from_utf8` / RFC 3629 validation.
	Ok(unsafe { core::str::from_utf8_unchecked(bytes) })
}

/// Validate that `bytes` is valid UTF-8 and return it as `&str`, using the
/// inline ASCII fast path before falling back to full UTF-8 validation.
#[doc(hidden)]
#[inline(always)]
pub fn str_from_utf8(bytes: &[u8]) -> Result<&str, PinaPodError> {
	str_from_utf8_max::<{ usize::MAX }>(bytes)
}

/// Copy `len` non-overlapping bytes from `src` to `dst`, handling copies up to
/// 16 bytes inline with unaligned fixed-width loads and stores on host CPUs to
/// avoid `memcpy` call overhead while delegating directly to
/// [`core::ptr::copy_nonoverlapping`] (`sol_memcpy_`) on Solana SBF/BPF targets
/// to avoid per-call-site branch expansion in program `.text`.
///
/// # Safety
///
/// Identical to [`core::ptr::copy_nonoverlapping`]: `src` must be valid for
/// reads of `len` bytes, `dst` must be valid for writes of `len` bytes, and the
/// two regions must not overlap.
#[doc(hidden)]
#[inline(always)]
pub unsafe fn copy_nonoverlapping_fast(src: *const u8, dst: *mut u8, len: usize) {
	#[cfg(any(target_os = "solana", target_arch = "bpf"))]
	{
		// SAFETY: Caller upholds `core::ptr::copy_nonoverlapping` preconditions.
		unsafe {
			core::ptr::copy_nonoverlapping(src, dst, len);
		}
	}

	#[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
	{
		if len == 0 {
			return;
		}

		if len <= 16 {
			if len >= 8 {
				// SAFETY: `8 <= len <= 16`, so `[0..8]` and `[len-8..len]` cover
				// `[0..len]` strictly within both buffers, and `src`/`dst` do not overlap.
				// `[MaybeUninit<u8>; 8]` has alignment 1 and preserves uninitialized bytes.
				unsafe {
					let first = src.cast::<[core::mem::MaybeUninit<u8>; 8]>().read();
					let last = src
						.add(len - 8)
						.cast::<[core::mem::MaybeUninit<u8>; 8]>()
						.read();
					dst.cast::<[core::mem::MaybeUninit<u8>; 8]>().write(first);
					dst.add(len - 8)
						.cast::<[core::mem::MaybeUninit<u8>; 8]>()
						.write(last);
				}
				return;
			}

			if len >= 4 {
				// SAFETY: `4 <= len < 8`, so `[0..4]` and `[len-4..len]` cover `[0..len]`.
				// `[MaybeUninit<u8>; 4]` has alignment 1 and preserves uninitialized bytes.
				unsafe {
					let first = src.cast::<[core::mem::MaybeUninit<u8>; 4]>().read();
					let last = src
						.add(len - 4)
						.cast::<[core::mem::MaybeUninit<u8>; 4]>()
						.read();
					dst.cast::<[core::mem::MaybeUninit<u8>; 4]>().write(first);
					dst.add(len - 4)
						.cast::<[core::mem::MaybeUninit<u8>; 4]>()
						.write(last);
				}
				return;
			}

			// SAFETY: `1 <= len <= 3`, so offsets `0`, `len >> 1`, and `len - 1`
			// are all `< len` and cover every byte in `[0..len]`.
			// `MaybeUninit<u8>` preserves uninitialized bytes.
			unsafe {
				let first = src.cast::<core::mem::MaybeUninit<u8>>().read();
				let mid = src
					.add(len >> 1)
					.cast::<core::mem::MaybeUninit<u8>>()
					.read();
				let last = src.add(len - 1).cast::<core::mem::MaybeUninit<u8>>().read();
				dst.cast::<core::mem::MaybeUninit<u8>>().write(first);
				dst.add(len >> 1)
					.cast::<core::mem::MaybeUninit<u8>>()
					.write(mid);
				dst.add(len - 1)
					.cast::<core::mem::MaybeUninit<u8>>()
					.write(last);
			}
			return;
		}

		// SAFETY: Caller upholds `core::ptr::copy_nonoverlapping` preconditions.
		unsafe {
			core::ptr::copy_nonoverlapping(src, dst, len);
		}
	}
}

// --- ZcValidate: PodString (len <= N, active bytes valid UTF-8) ---
impl<const N: usize, const PFX: usize> ZcValidate for PodString<N, PFX> {
	#[inline(always)]
	fn validate_ref(value: &Self) -> Result<(), PinaPodError> {
		let raw_len = value.try_decode_len()?;

		if raw_len > N {
			return Err(PinaPodError::InvalidLength);
		}

		// SAFETY: raw_len <= N, and data is a [MaybeUninit<u8>; N] array.
		// The bytes come from account data (initialized memory), not
		// MaybeUninit::uninit().
		let bytes =
			unsafe { core::slice::from_raw_parts(value.data.as_ptr() as *const u8, raw_len) };

		validate_from_utf8_max::<N>(bytes)
	}
}

// --- ZcValidate: PodVec (len <= N) ---
impl<T: ZcElem, const N: usize, const PFX: usize> ZcValidate for PodVecRepr<T, N, PFX> {
	#[inline(always)]
	fn validate_ref(value: &Self) -> Result<(), PinaPodError> {
		if value.try_decode_len()? > N {
			return Err(PinaPodError::InvalidLength);
		}

		// Through `validate_slice` rather than a local loop, so a trivially
		// valid element removes the loop here too.
		T::validate_slice(value.as_slice())
	}
}

// --- ZcValidate: PodOption (tag 0 or 1, inner valid if Some) ---
impl<T: ZcElem, const PFX: usize> ZcValidate for PodOption<T, PFX> {
	#[inline(always)]
	fn validate_ref(value: &Self) -> Result<(), PinaPodError> {
		match value.raw_tag() {
			0 => Ok(()),
			1 => {
				// SAFETY: Tag validated as == 1 above, so the MaybeUninit value was
				// initialized by PodOption::some() or deserialization.
				let inner = unsafe { value.assume_init_ref() };
				T::validate_ref(inner)
			}
			_ => Err(PinaPodError::InvalidTag),
		}
	}
}

/// # Safety
///
/// Implementors MUST guarantee all five of the following. Any violation
/// makes the zero-copy pointer cast `&*(ptr as *const Self)` performed by
/// the deserialization path undefined behavior.
///
/// 1. **Alignment == 1.** `core::mem::align_of::<Self>() == 1`, so casts
///    from `*const u8` are well-defined at any byte offset.
///
/// 2. **No padding or uninitialized bytes.** `Self` contains no padding bytes
///    and no uninitialized interior storage (such as `MaybeUninit` fields);
///    every byte of every valid `Self` value is initialized. Use
///    `#[repr(transparent)]` over a single initialized `ZcElem` type, or
///    `#[repr(C)]` / `#[repr(packed)]` composed only of `ZcElem` fields.
///
/// 3. **Validity invariant holds for every bit pattern.** It must be sound
///    to form `&Self` from any `size_of::<Self>()` bytes of *initialized*
///    memory, *before* `validate_ref` has been consulted. Forming an
///    invalid reference is UB under Rust's aliasing rules regardless of
///    whether the bytes are ever read. This rules out types whose validity
///    is bit-pattern-restricted at the Rust type level — e.g., bare `bool`,
///    `char`, `NonZero*`, or enums with fewer than `2^N` discriminants.
///    Wrappers that store `u8` / `[u8; N]` and only *interpret* bytes at
///    access time (like `PodBool`) are fine; a field of type `bool` is not.
///
/// 4. **`ZcValidate::validate_ref` is load-bearing.** It must reject every
///    bit pattern whose reading through a safe accessor could cause UB or
///    violate the type's documented invariants. For types where every
///    initialized bit pattern is a semantically valid value (Pod integers,
///    `[u8; N]`), `validate_ref` may trivially return `Ok(())`. For types
///    with a restricted domain (`PodBool`, enums with fewer than `2^N`
///    discriminants, length-prefix-bearing containers), `validate_ref` is
///    the sole gate and MUST NOT short-circuit.
///
///    A type that overrides [`ZcValidate::validate_array`] or sets
///    [`ZcValidate::TRIVIALLY_VALID`] to `true` takes on the same obligation:
///    it asserts that the element's whole domain is valid and `validate_ref`
///    unconditionally returns `Ok(())`. Any restricted-domain type MUST leave
///    `TRIVIALLY_VALID = false` and keep the default per-element walk.
///
/// 5. **The all-zero representation is safe to inspect while initializing.**
///    It does not need to be semantically valid, but safe accessors called on
///    it must not cause undefined behavior. [`PinaPodFixed::initialize`] uses
///    this state so callers can set enum fields whose valid discriminants do
///    not include zero before the completed value is validated.
pub unsafe trait ZcElem: Copy + ZcValidate {}

// SAFETY: u8 and i8 are single bytes, trivially align 1, all bit patterns
// valid.
unsafe impl ZcElem for u8 {}
unsafe impl ZcElem for i8 {}

// SAFETY: All Pod integer types are #[repr(transparent)] over [u8; N], align 1.
unsafe impl ZcElem for PodU16 {}
unsafe impl ZcElem for PodU32 {}
unsafe impl ZcElem for PodU64 {}
unsafe impl ZcElem for PodU128 {}
unsafe impl ZcElem for PodI16 {}
unsafe impl ZcElem for PodI32 {}
unsafe impl ZcElem for PodI64 {}
unsafe impl ZcElem for PodI128 {}

// SAFETY: PodBool is #[repr(transparent)] over [u8; 1], align 1.
unsafe impl ZcElem for PodBool {}

// SAFETY: `[T; N]` inherits alignment 1 from `T: ZcElem` —
// `align_of::<[T; N]>() == align_of::<T>() == 1` — and its size is exactly
// `N * size_of::<T>()`, so no padding bytes can exist between elements and
// every element boundary falls on a valid byte offset. Element bit validity
// composes: forming `&[T; N]` from any `N * size_of::<T>()` initialized bytes
// is sound before `validate_ref` runs, and validation recurses per element.
unsafe impl<T: ZcElem, const N: usize> ZcElem for [T; N] {}

// SAFETY: PodOption<T: ZcElem, PFX> is #[repr(C)] with tag: [u8; PFX] + MaybeUninit<T>.
// T: ZcElem guarantees T is align 1, so PodOption<T, PFX> is also align 1.
unsafe impl<T: ZcElem, const PFX: usize> ZcElem for PodOption<T, PFX> {}

// SAFETY: PodString<N, PFX> is #[repr(C)] over [u8; PFX] + [MaybeUninit<u8>; N],
// both align 1 with no padding. Every initialized bit pattern is a valid
// reference (raw bytes, no restricted-domain fields); validate_ref gates
// len <= N and UTF-8 of the active bytes.
unsafe impl<const N: usize, const PFX: usize> ZcElem for PodString<N, PFX> {}

// SAFETY: PodVecRepr<T: ZcElem, N, PFX> is #[repr(C)] over [u8; PFX] +
// [MaybeUninit<T>; N]. T: ZcElem guarantees T is align 1, so the struct is
// align 1 with no padding. Every initialized bit pattern is a valid reference
// (T's own validity holds for any bit pattern); validate_ref gates len <= N
// and recurses into each element.
unsafe impl<T: ZcElem, const N: usize, const PFX: usize> ZcElem for PodVecRepr<T, N, PFX> {}

// --- Feature-gated impls for external types ---
#[cfg(feature = "solana-address")]
mod solana_address_impls {
	use super::*;

	const _: () = assert!(core::mem::align_of::<solana_address::Address>() == 1);

	// SAFETY: solana_address::Address is #[repr(transparent)] over [u8; 32],
	// align 1, all bit patterns valid.
	impl ZcValidate for solana_address::Address {
		const TRIVIALLY_VALID: bool = true;

		#[inline(always)]
		fn validate_ref(_: &Self) -> Result<(), PinaPodError> {
			Ok(())
		}

		#[inline(always)]
		fn validate_array<const N: usize>(_: &[Self; N]) -> Result<(), PinaPodError> {
			Ok(())
		}

		#[inline(always)]
		fn validate_slice(_: &[Self]) -> Result<(), PinaPodError> {
			Ok(())
		}
	}

	// SAFETY: Address is Copy, align 1, all bit patterns valid.
	unsafe impl ZcElem for solana_address::Address {}

	unsafe impl ZcField for solana_address::Address {
		type Pod = solana_address::Address;
	}

	impl FromZc for solana_address::Address {
		#[inline(always)]
		fn from_zc(pod: &Self) -> Result<Self, PinaPodError> {
			Ok(*pod)
		}
	}
}

/// Describes the byte layout generated for a schema type.
///
/// `PinaPod` is the common public contract implemented by the derive. Fixed
/// and compact layouts provide their specialized operations through
/// [`PinaPodFixed`] and [`PinaPodCompact`].
///
/// Type names alone never grant a built-in representation. A caller-local
/// lookalike must provide the unsafe representation contract explicitly:
///
/// ```compile_fail
/// use pinapod::PinaPod;
///
/// #[allow(non_camel_case_types)]
/// struct i8(bool);
///
/// #[derive(PinaPod)]
/// struct Invalid {
///     value: i8,
/// }
/// ```
pub trait PinaPod: Sized {}

/// Zero-copy access for a schema whose complete representation has one size.
///
/// # Safety
///
/// Implementors must ensure `Zc` is the complete fixed representation of
/// `Self`. Its byte size and validation rules must not depend on runtime state.
/// Prefer `#[derive(PinaPod)]`; manual implementations are an advanced raw API.
pub unsafe trait PinaPodFixed: PinaPod {
	/// The complete fixed representation of this schema.
	///
	/// `size_of::<Zc>()` is the schema's size, so the size must not depend on runtime
	/// state. A derive generates a companion struct whose fields are the mapped pods in
	/// declaration order.
	type Zc: ZcElem;

	/// Read one fixed value and reject both truncated and trailing bytes.
	#[inline(always)]
	fn read_exact(data: &[u8]) -> Result<&Self::Zc, PinaPodError> {
		Self::validate_exact(data)?;

		// SAFETY: validate_exact proves the slice has exactly one complete
		// representation and ZcElem guarantees alignment one and bit validity.
		Ok(unsafe { &*data.as_ptr().cast::<Self::Zc>() })
	}

	/// Mutably read one fixed value and reject truncated and trailing bytes.
	#[inline(always)]
	fn read_exact_mut(data: &mut [u8]) -> Result<&mut Self::Zc, PinaPodError> {
		Self::validate_exact(data)?;

		// SAFETY: validate_exact proves the slice has exactly one complete
		// representation and ZcElem guarantees alignment one and bit validity.
		Ok(unsafe { &mut *data.as_mut_ptr().cast::<Self::Zc>() })
	}

	/// Read the first fixed value from a larger containing byte sequence.
	#[inline(always)]
	fn read_prefix(data: &[u8]) -> Result<&Self::Zc, PinaPodError> {
		Self::validate_prefix(data)?;

		// SAFETY: validate_prefix proves that the first representation-sized
		// prefix is valid. ZcElem guarantees alignment one.
		Ok(unsafe { &*data.as_ptr().cast::<Self::Zc>() })
	}

	/// Mutably read the first fixed value from a larger containing sequence.
	#[inline(always)]
	fn read_prefix_mut(data: &mut [u8]) -> Result<&mut Self::Zc, PinaPodError> {
		Self::validate_prefix(data)?;

		// SAFETY: validate_prefix proves that the first SIZE bytes contain a
		// valid representation. ZcElem guarantees alignment one.
		Ok(unsafe { &mut *data.as_mut_ptr().cast::<Self::Zc>() })
	}

	/// Validate one complete fixed value with no trailing bytes.
	#[inline(always)]
	fn validate_exact(data: &[u8]) -> Result<(), PinaPodError> {
		let size = core::mem::size_of::<Self::Zc>();

		if data.len() != size {
			if data.len() < size {
				return Err(PinaPodError::BufferTooSmall);
			}

			return Err(PinaPodError::InvalidLength);
		}

		// SAFETY: the length check proves a complete representation is present
		// and ZcElem permits forming a reference from initialized bytes before
		// semantic validation.
		let value = unsafe { &*data.as_ptr().cast::<Self::Zc>() };
		<Self::Zc as ZcValidate>::validate_ref(value)
	}

	/// Validate the first fixed value in a larger containing byte sequence.
	#[inline(always)]
	fn validate_prefix(data: &[u8]) -> Result<(), PinaPodError> {
		let size = core::mem::size_of::<Self::Zc>();

		if data.len() < size {
			return Err(PinaPodError::BufferTooSmall);
		}

		// SAFETY: the length check proves a complete representation is present
		// and ZcElem permits forming a reference from initialized bytes before
		// semantic validation.
		let value = unsafe { &*data.as_ptr().cast::<Self::Zc>() };
		<Self::Zc as ZcValidate>::validate_ref(value)
	}

	/// Initialize exactly one fixed value and validate it after configuration.
	///
	/// The destination is zeroed before `initialize` is called, so the closure
	/// can set fields such as enums whose valid discriminants exclude zero.
	/// Validation runs once, after the closure returns successfully.
	///
	/// If the closure or validation returns an error, the complete destination
	/// is zeroed again. This deterministic failure state is fully initialized,
	/// but it is not necessarily a semantically valid value for the schema.
	#[inline]
	fn initialize(
		data: &mut [u8],
		initialize: impl FnOnce(&mut Self::Zc) -> Result<(), PinaPodError>,
	) -> Result<&mut Self::Zc, PinaPodError> {
		let size = core::mem::size_of::<Self::Zc>();

		if data.len() != size {
			if data.len() < size {
				return Err(PinaPodError::BufferTooSmall);
			}

			return Err(PinaPodError::InvalidLength);
		}

		data.fill(0);

		Self::initialize_zeroed(data, initialize)
	}

	/// Initialize one fixed value into storage the caller has already zeroed,
	/// and validate it after configuration.
	///
	/// Unlike [`initialize`](Self::initialize), this skips the upfront
	/// `data.fill(0)` pass. Any field that `initialize` does not write retains
	/// whatever bytes were already in `data`, so callers should use this only
	/// on freshly zeroed buffers (such as a zero-initialized stack array or a
	/// freshly allocated account).
	///
	/// Semantic validation still runs once after `initialize` returns `Ok(())`,
	/// and if either the closure or validation returns an error, the complete
	/// destination is zeroed before returning that error.
	#[inline]
	fn initialize_zeroed(
		data: &mut [u8],
		initialize: impl FnOnce(&mut Self::Zc) -> Result<(), PinaPodError>,
	) -> Result<&mut Self::Zc, PinaPodError> {
		let size = core::mem::size_of::<Self::Zc>();

		if data.len() != size {
			if data.len() < size {
				return Err(PinaPodError::BufferTooSmall);
			}

			return Err(PinaPodError::InvalidLength);
		}

		let pointer = data.as_mut_ptr().cast::<Self::Zc>();
		let result = {
			// SAFETY: the exact length is checked above, `data` is initialized
			// memory, `ZcElem` guarantees alignment one, and forming `&mut Zc`
			// from any initialized bytes is sound before semantic validation.
			let value = unsafe { &mut *pointer };

			initialize(value).and_then(|()| <Self::Zc as ZcValidate>::validate_ref(value))
		};

		if let Err(error) = result {
			data.fill(0);

			return Err(error);
		}

		// SAFETY: the closure completed and validate_ref accepted the same
		// representation. The mutable borrow of `data` remains exclusive.
		Ok(unsafe { &mut *pointer })
	}
}

/// Zero-copy access for compact schemas with a fixed header and dynamic tails.
///
/// # Safety
///
/// Implementors must ensure `Header`, `HEADER_SIZE`, and `validate` describe
/// the same representation. Dynamic length metadata must not be exposed for
/// direct mutable access.
pub unsafe trait PinaPodCompact: PinaPod {
	/// The fixed header that precedes the dynamic tails.
	///
	/// Its size must equal [`HEADER_SIZE`](Self::HEADER_SIZE).
	type Header: ZcElem;

	/// Smallest valid allocation for this compact schema.
	const MIN_SIZE: usize;

	/// Largest valid allocation for this compact schema.
	const MAX_SIZE: usize;

	/// Byte granularity of valid allocation growth beyond [`Self::MIN_SIZE`].
	const TAIL_ALIGNMENT: usize;

	/// Byte size of [`Header`](Self::Header).
	///
	/// Implementations must keep this equal to `size_of::<Self::Header>()`;
	/// [`validate`](Self::validate) relies on it to locate the first tail.
	const HEADER_SIZE: usize;

	/// Validate the physical allocation independently of its active contents.
	#[inline(always)]
	fn validate_storage_len(size: usize) -> Result<(), PinaPodError> {
		let tail = size.wrapping_sub(Self::MIN_SIZE);

		if Self::TAIL_ALIGNMENT == 0
			|| Self::MAX_SIZE < Self::MIN_SIZE
			|| tail > Self::MAX_SIZE - Self::MIN_SIZE
			|| !tail.is_multiple_of(Self::TAIL_ALIGNMENT)
		{
			return Err(PinaPodError::InvalidLength);
		}

		Ok(())
	}

	/// Validate one complete compact representation.
	///
	/// Implementations must check the allocation through
	/// [`validate_storage_len`](Self::validate_storage_len) first, then walk the header
	/// and every tail: option tags, length prefixes, field capacities, offsets, and
	/// UTF-8. A caller may form references only after this returns `Ok`.
	///
	/// # Errors
	///
	/// Returns [`PinaPodError::InvalidLength`] for an allocation outside the schema's
	/// size bounds or tail granularity, and another [`PinaPodError`] variant when a
	/// stored value is not a valid representation.
	fn validate(data: &[u8]) -> Result<(), PinaPodError>;

	/// Validate only what a tail relocation needs: the allocation, the header's
	/// length prefixes and tags, and the chained tail bounds.
	///
	/// Relocating a tail reads exactly three things from the buffer —
	/// `data.len()`, the header size, and the stored length prefixes — then
	/// performs checked adds and moves bytes between the offsets they imply.
	/// Copying arbitrary bytes is safe, so the only hazard is an offset or end
	/// computed past the buffer. This method proves that hazard absent without
	/// the per-element semantic walk [`validate`](Self::validate) also performs:
	/// no element iteration, no UTF-8 check, and no header field validation
	/// beyond what the bounds require.
	///
	/// Use this where the bytes are about to be relocated but not interpreted.
	/// Every boundary that exposes or persists a *value* — a reader's
	/// constructor, an update's preflight, and initialization's post-commit
	/// check — must keep calling [`validate`](Self::validate).
	///
	/// The default falls back to [`validate`](Self::validate), so a hand-written
	/// implementation keeps the full check and cannot weaken itself by
	/// accident. Returns the same error variants as
	/// [`validate`](Self::validate) for the conditions it checks.
	///
	/// # Errors
	///
	/// Returns [`PinaPodError::InvalidLength`] for an allocation outside the
	/// schema's size bounds or tail granularity, a prefix above its field
	/// capacity, or an unreadable prefix width; [`PinaPodError::BufferTooSmall`]
	/// when a chained tail bound leaves the buffer; and
	/// [`PinaPodError::Overflow`] when an offset sum overflows.
	#[inline]
	fn validate_layout(data: &[u8]) -> Result<(), PinaPodError> {
		Self::validate(data)
	}
}

/// Run the commit-entry check at the depth the current build selects.
///
/// Generated `commit` bodies call this rather than naming a depth directly,
/// because of how cargo features resolve. A `#[cfg(feature = "...")]` is
/// evaluated in the crate being compiled — the *consumer* of this crate — so a
/// cfg written into generated code would test the downstream crate's feature
/// namespace instead of this one. Where the name is undefined, the generated
/// code would silently take the disabled branch and the feature would mean
/// nothing. Keeping the dispatch here makes the feature mean what it says.
///
/// The default is [`PinaPodCompact::validate_layout`]. Relocation consumes
/// only the buffer length, the header size, and the stored prefixes, so layout
/// is the complete precondition for it, and this fails closed on a corrupt
/// prefix or a short buffer exactly as a full walk would. Enabling
/// `compact-commit-full-validation` widens the check to
/// [`PinaPodCompact::validate`]: one full semantic walk per commit. That is a
/// strictly stronger commit, not a weaker one, so the feature can only add
/// coverage.
///
/// # Errors
///
/// Returns whatever the selected depth returns; both reject a corrupt prefix,
/// an allocation outside the schema's bounds, and a tail bound that leaves the
/// buffer.
#[doc(hidden)]
#[inline(always)]
pub fn commit_entry_validate<T: PinaPodCompact>(data: &[u8]) -> Result<(), PinaPodError> {
	#[cfg(feature = "compact-commit-full-validation")]
	{
		T::validate(data)
	}

	#[cfg(not(feature = "compact-commit-full-validation"))]
	{
		T::validate_layout(data)
	}
}

/// An atomic, preflighted update for one compact schema.
///
/// Patches borrow semantic input values but never expose raw offsets, length
/// prefixes, or partially committed mutation state. Frameworks can use this
/// trait to plan a resize, release the old borrow, and apply the same patch to
/// the resized allocation.
pub trait PinaPodPatch<T: PinaPodCompact> {
	/// The allocation size [`update`](Self::update) would produce, without changing `data`.
	///
	/// Frameworks call this to plan a resize, release the old borrow, and then apply the
	/// same patch to the resized allocation.
	///
	/// # Errors
	///
	/// Returns [`PinaPodError`] when the supplied values cannot be encoded or `data` is
	/// not a valid existing representation.
	fn updated_len(&self, data: &[u8]) -> Result<usize, PinaPodError>;
	/// Applies the patch to an existing representation and returns the new length.
	///
	/// Capacity, arithmetic, and supplied-value checks all run before the first byte
	/// changes, so a rejected patch leaves `data` untouched.
	///
	/// # Errors
	///
	/// Returns [`PinaPodError::BufferTooSmall`] when the resized value does not fit
	/// `data`, and another [`PinaPodError`] variant when `data` is not a valid existing
	/// representation or a supplied value cannot be encoded. A derived patch also
	/// returns [`PinaPodError::InvalidLength`] if its preflighted length and its
	/// committed length ever disagree, which can only indicate a defect in the
	/// generated code rather than an input condition.
	fn update(&self, data: &mut [u8]) -> Result<usize, PinaPodError>;
	/// Writes the patch into a destination without reading a previous representation.
	///
	/// Use this for a fresh allocation or for a destination left zeroed by a failed
	/// update. The destination is zeroed before configuration and validated after it.
	///
	/// # Errors
	///
	/// Returns [`PinaPodError`] when the allocation size is invalid, the encoded value
	/// does not fit `data`, or a supplied value cannot be encoded. A failure leaves the
	/// destination zeroed rather than partially patched.
	fn initialize(&self, data: &mut [u8]) -> Result<usize, PinaPodError>;
	/// Applies the patch in place when `data` is large enough, or returns
	/// `Ok(Err(required_len))` without mutating `data` when `data` must grow first.
	///
	/// Derived patches validate inputs, existing bytes, and tail layout in a single
	/// pass so shrink and same-size updates avoid running [`updated_len`](Self::updated_len)
	/// twice.
	///
	/// # Errors
	///
	/// Returns [`PinaPodError`] when `data` is not a valid existing representation
	/// or a supplied value cannot be encoded.
	#[inline]
	fn try_update_or_len(&self, data: &mut [u8]) -> Result<Result<usize, usize>, PinaPodError> {
		let required_len = self.updated_len(data)?;

		if required_len > data.len() {
			return Ok(Err(required_len));
		}

		self.update(data).map(Ok)
	}
	/// Writes the patch into storage the caller has already zeroed, skipping the
	/// upfront `data.fill(0)` pass while preserving failure zeroing and validation.
	///
	/// # Errors
	///
	/// Returns [`PinaPodError`] under the same conditions as [`initialize`](Self::initialize).
	/// On error, the complete destination is zeroed before returning.
	#[inline]
	fn initialize_zeroed(&self, data: &mut [u8]) -> Result<usize, PinaPodError> {
		self.initialize(data)
	}
}

impl<T, P> PinaPodPatch<T> for &P
where
	T: PinaPodCompact,
	P: PinaPodPatch<T> + ?Sized,
{
	#[inline]
	fn updated_len(&self, data: &[u8]) -> Result<usize, PinaPodError> {
		<P as PinaPodPatch<T>>::updated_len(*self, data)
	}

	#[inline]
	fn update(&self, data: &mut [u8]) -> Result<usize, PinaPodError> {
		<P as PinaPodPatch<T>>::update(*self, data)
	}

	#[inline]
	fn initialize(&self, data: &mut [u8]) -> Result<usize, PinaPodError> {
		<P as PinaPodPatch<T>>::initialize(*self, data)
	}

	#[inline]
	fn try_update_or_len(&self, data: &mut [u8]) -> Result<Result<usize, usize>, PinaPodError> {
		<P as PinaPodPatch<T>>::try_update_or_len(*self, data)
	}

	#[inline]
	fn initialize_zeroed(&self, data: &mut [u8]) -> Result<usize, PinaPodError> {
		<P as PinaPodPatch<T>>::initialize_zeroed(*self, data)
	}
}

/// Maps a native Rust type to its pod (zero-copy) companion.
///
/// # Safety
///
/// The associated pod type carries the alignment, padding, bit-validity, and
/// validation requirements through [`ZcElem`]. Its size is always derived with
/// `size_of::<Self::Pod>()`; implementors cannot provide conflicting metadata.
pub unsafe trait ZcField: Sized {
	/// The alignment-one pod that stores this type in a schema.
	///
	/// A field declared as `Self` is stored as `Pod`. The mapping must not depend on
	/// runtime state, because a representation's layout is fixed at compile time and its
	/// size is always derived from `size_of::<Self::Pod>()`.
	type Pod: ZcElem;
}

/// Materializes the native schema type back out of its stored pod.
///
/// [`ZcField`] is the outbound mapping a writer uses; this trait is the return
/// path. A derived schema exposes it as `to_native`, which builds a fully
/// owned, self-contained value — the shape snapshots, logging, tests, and
/// off-chain decoding want, none of which a borrowed view can serve.
///
/// The conversion is fallible because a native type can carry a smaller domain
/// than its pod: a stored enum discriminant can name no declared variant. For
/// every other mapping the result is always `Ok`; only enum-bearing fields can
/// produce `Err`, and a value that reached the caller through a validating
/// reader materializes without error.
pub trait FromZc: ZcField + Sized {
	/// Builds the native value from its stored pod.
	///
	/// # Errors
	///
	/// Returns [`PinaPodError::InvalidDiscriminant`] when an enum field's stored
	/// discriminant names no declared variant, which for a validating reader is
	/// unreachable.
	fn from_zc(pod: &Self::Pod) -> Result<Self, PinaPodError>;
}

macro_rules! impl_from_zc_identity {
	($($native:ty),*) => {
		$(
			impl FromZc for $native {
				#[inline(always)]
				fn from_zc(pod: &Self) -> Result<Self, PinaPodError> {
					Ok(*pod)
				}
			}
		)*
	};
}

impl_from_zc_identity!(
	u8, i8, PodU16, PodU32, PodU64, PodU128, PodI16, PodI32, PodI64, PodI128, PodBool
);

macro_rules! impl_from_zc_decode {
	($($native:ty),*) => {
		$(
			impl FromZc for $native {
				#[inline(always)]
				fn from_zc(pod: &Self::Pod) -> Result<Self, PinaPodError> {
					Ok(pod.get())
				}
			}
		)*
	};
}

impl_from_zc_decode!(u16, u32, u64, u128, i16, i32, i64, i128, bool);

impl<const N: usize, const PFX: usize> FromZc for PodString<N, PFX> {
	#[inline(always)]
	fn from_zc(pod: &Self) -> Result<Self, PinaPodError> {
		Ok(*pod)
	}
}

impl<T: ZcElem, const N: usize, const PFX: usize> FromZc for PodVecRepr<T, N, PFX> {
	#[inline(always)]
	fn from_zc(pod: &Self) -> Result<Self, PinaPodError> {
		Ok(*pod)
	}
}

impl<T: ZcElem, const PFX: usize> FromZc for PodOption<T, PFX> {
	#[inline(always)]
	fn from_zc(pod: &Self) -> Result<Self, PinaPodError> {
		Ok(*pod)
	}
}

impl<T> FromZc for Option<T>
where
	T: FromZc,
{
	#[inline(always)]
	fn from_zc(pod: &Self::Pod) -> Result<Self, PinaPodError> {
		// A validated option holds either a canonical absent tag or a present
		// payload; `get_ref` returns `None` for every other tag, which cannot
		// occur for a value a reader accepted.
		match pod.get_ref() {
			Some(inner) => Ok(Some(<T as FromZc>::from_zc(inner)?)),
			None => Ok(None),
		}
	}
}

impl<T: FromZc, const N: usize> FromZc for [T; N] {
	#[inline(always)]
	fn from_zc(pod: &Self::Pod) -> Result<Self, PinaPodError> {
		from_zc_array::<T, N>(pod)
	}
}

/// Element-wise materialization of a stored array.
///
/// The elements are written into an uninitialized array and dropped again when
/// a later element fails, so a rejected conversion leaks nothing even for a
/// native element type with a `Drop` implementation.
fn from_zc_array<T: FromZc, const N: usize>(
	pod: &[<T as ZcField>::Pod; N],
) -> Result<[T; N], PinaPodError> {
	// SAFETY: `[MaybeUninit<T>; N]` has no validity requirement, so an
	// uninitialized one is a fully valid value to hold and mutate.
	let mut native: [core::mem::MaybeUninit<T>; N] =
		unsafe { core::mem::MaybeUninit::uninit().assume_init() };

	for (index, slot) in native.iter_mut().enumerate() {
		match <T as FromZc>::from_zc(&pod[index]) {
			Ok(value) => {
				slot.write(value);
			}
			Err(error) => {
				// SAFETY: only the slots below `index` were written, and each
				// exactly once, so dropping them touches no uninitialized memory.
				for written in &mut native[..index] {
					unsafe { written.assume_init_drop() };
				}

				return Err(error);
			}
		}
	}

	// SAFETY: every slot was written exactly once above, so the array holds
	// initialized `T` values; reading it by value moves them out.
	Ok(unsafe { (&raw const native as *const [T; N]).read() })
}

/// Converts a compact patch argument for a native [`Option<T>`] field into
/// its stored representation.
///
/// <!-- {=podDeriveSupportTraitContract|trim|linePrefix:"/// ":true} -->
/// This trait is public only because generated code expands in downstream crates.
///
/// It is not part of the hand-written PinaPod API. Its shape follows the generated output and changes only in breaking releases, in lockstep with the derive.<!-- {/podDeriveSupportTraitContract} -->
#[doc(hidden)]
pub trait IntoPodOption<T: ZcField> {
	/// Converts `Option<T>` or an already-stored [`PodOption`] into the stored form.
	fn into_pod_option(self) -> PodOption<T::Pod>;
}

impl<T> IntoPodOption<T> for Option<T>
where
	T: ZcField,
	T::Pod: From<T>,
{
	#[inline(always)]
	fn into_pod_option(self) -> PodOption<T::Pod> {
		match self {
			Some(value) => PodOption::some(value.into()),
			None => PodOption::none(),
		}
	}
}

impl<T> IntoPodOption<T> for PodOption<T::Pod>
where
	T: ZcField,
{
	#[inline(always)]
	fn into_pod_option(self) -> PodOption<T::Pod> {
		self
	}
}

// Built-in ZcField impls
macro_rules! impl_zc_field {
	($native:ty, $pod:ty) => {
		unsafe impl ZcField for $native {
			type Pod = $pod;
		}
	};
}

impl_zc_field!(u8, u8);
impl_zc_field!(u16, PodU16);
impl_zc_field!(u32, PodU32);
impl_zc_field!(u64, PodU64);
impl_zc_field!(u128, PodU128);
impl_zc_field!(i8, i8);
impl_zc_field!(i16, PodI16);
impl_zc_field!(i32, PodI32);

impl_zc_field!(i64, PodI64);
impl_zc_field!(i128, PodI128);
impl_zc_field!(bool, PodBool);

#[cfg(feature = "fixed")]
mod fixed_impls {
	use super::*;

	macro_rules! impl_fixed_zc_field {
		($fixed:ident, $pod:ty) => {
			// SAFETY: `fixed::$fixed<Frac>` is a schema type whose complete
			// bit pattern is stored in the matching little-endian integer pod.
			// The pod type is an alignment-one `ZcElem`; its size is derived
			// directly wherever it is used.
			unsafe impl<Frac> ZcField for fixed::$fixed<Frac> {
				type Pod = $pod;
			}
		};
	}

	impl_fixed_zc_field!(FixedI8, i8);
	impl_fixed_zc_field!(FixedI16, PodI16);
	impl_fixed_zc_field!(FixedI32, PodI32);
	impl_fixed_zc_field!(FixedI64, PodI64);
	impl_fixed_zc_field!(FixedI128, PodI128);
	impl_fixed_zc_field!(FixedU8, u8);
	impl_fixed_zc_field!(FixedU16, PodU16);
	impl_fixed_zc_field!(FixedU32, PodU32);
	impl_fixed_zc_field!(FixedU64, PodU64);
	impl_fixed_zc_field!(FixedU128, PodU128);

	macro_rules! impl_fixed_from_zc {
		($fixed:ident, $pod:ty) => {
			impl<Frac> FromZc for fixed::$fixed<Frac> {
				#[inline(always)]
				fn from_zc(pod: &Self::Pod) -> Result<Self, PinaPodError> {
					// `into` decodes the pod to its native integer for the
					// `Pod*` spellings and is the reflexive conversion for
					// `u8`/`i8`, whose pod is the native byte itself.
					Ok(Self::from_bits((*pod).into()))
				}
			}
		};
	}

	impl_fixed_from_zc!(FixedI8, i8);
	impl_fixed_from_zc!(FixedI16, PodI16);
	impl_fixed_from_zc!(FixedI32, PodI32);
	impl_fixed_from_zc!(FixedI64, PodI64);
	impl_fixed_from_zc!(FixedI128, PodI128);
	impl_fixed_from_zc!(FixedU8, u8);
	impl_fixed_from_zc!(FixedU16, PodU16);
	impl_fixed_from_zc!(FixedU32, PodU32);
	impl_fixed_from_zc!(FixedU64, PodU64);
	impl_fixed_from_zc!(FixedU128, PodU128);
}

// SAFETY: The pod of an array is the array of its element pods. `[T::Pod; N]`
// is an alignment-one `ZcElem` whose validation recurses into `T`'s, so the
// representation contract carries through unchanged. `[u8; N]` keeps its
// identity mapping via `<u8 as ZcField>::Pod = u8`.
unsafe impl<T: ZcField, const N: usize> ZcField for [T; N] {
	type Pod = [<T as ZcField>::Pod; N];
}

/// Converts a native or pod-spelled array into its stored representation,
/// element-wise.
///
/// <!-- {=podDeriveSupportTraitContract|trim|linePrefix:"/// ":true} -->
/// This trait is public only because generated code expands in downstream crates.
///
/// It is not part of the hand-written PinaPod API. Its shape follows the generated output and changes only in breaking releases, in lockstep with the derive.<!-- {/podDeriveSupportTraitContract} -->
///
/// The blanket impl covers both spellings: `[u64; N]` resolves through
/// `PodU64: From<u64>`, while `[PodU64; N]` resolves through the reflexive
/// `From`.
#[doc(hidden)]
pub trait IntoPodArray<T: ZcField, const N: usize> {
	/// Converts each element through its [`ZcField`] mapping.
	fn into_pod_array(self) -> [<T as ZcField>::Pod; N];
}

impl<T, U, const N: usize> IntoPodArray<T, N> for [U; N]
where
	T: ZcField,
	T::Pod: From<U>,
{
	#[inline(always)]
	fn into_pod_array(self) -> [T::Pod; N] {
		self.map(<T::Pod as From<U>>::from)
	}
}

macro_rules! impl_zc_field_identity {
    ($($ty:ty),*) => {
        $(
            unsafe impl ZcField for $ty {
                type Pod = Self;
            }
        )*
    };
}

impl_zc_field_identity!(
	PodU16, PodU32, PodU64, PodU128, PodI16, PodI32, PodI64, PodI128, PodBool
);

unsafe impl<const N: usize, const PFX: usize> ZcField for PodString<N, PFX> {
	type Pod = Self;
}

unsafe impl<T: ZcElem, const N: usize, const PFX: usize> ZcField for PodVecRepr<T, N, PFX> {
	type Pod = Self;
}

unsafe impl<T: ZcElem, const PFX: usize> ZcField for PodOption<T, PFX> {
	type Pod = Self;
}

// Option<T> maps to PodOption<T::Pod, 1> (PFX=1 only, unchanged).
unsafe impl<T> ZcField for Option<T>
where
	T: ZcField,
{
	type Pod = PodOption<T::Pod, 1>;
}

/// Validate one compact header stored in `bytes`.
///
/// Used as a monomorphic validator pointer inside [`crate::descriptor::CompactSchemaDesc`]
/// so the descriptor engine itself contains zero `unsafe` code.
#[doc(hidden)]
pub fn validate_header_bytes<H: ZcElem>(bytes: &[u8]) -> Result<(), PinaPodError> {
	if bytes.len() < core::mem::size_of::<H>() {
		return Err(PinaPodError::BufferTooSmall);
	}

	// SAFETY: `bytes.len() >= size_of::<H>()`, `bytes` is initialized memory,
	// and `H: ZcElem` guarantees alignment one, no padding, and bit-pattern
	// validity before `validate_ref` runs.
	let header = unsafe { &*(bytes.as_ptr() as *const H) };
	<H as ZcValidate>::validate_ref(header)
}

/// Validate `count` contiguous `T` elements stored in `bytes`.
///
/// Used as a monomorphic validator pointer inside [`crate::descriptor::CompactTailDesc`]
/// so the descriptor engine itself contains zero `unsafe` code.
#[doc(hidden)]
pub fn validate_elem_slice_bytes<T: ZcElem>(
	bytes: &[u8],
	count: usize,
) -> Result<(), PinaPodError> {
	let Some(needed) = count.checked_mul(core::mem::size_of::<T>()) else {
		return Err(PinaPodError::Overflow);
	};

	if bytes.len() < needed {
		return Err(PinaPodError::BufferTooSmall);
	}

	// SAFETY: `bytes.len() >= count * size_of::<T>()`, `bytes` is initialized
	// memory, and `T: ZcElem` guarantees alignment one, no padding, and
	// bit-pattern validity before `validate_slice` runs.
	let elems = unsafe { core::slice::from_raw_parts(bytes.as_ptr() as *const T, count) };
	<T as ZcValidate>::validate_slice(elems)
}

/// Reinterpret a slice of `ZcElem` values as its underlying initialized bytes.
///
/// Used by descriptor-mode compact patches to pass vector payloads into
/// [`crate::descriptor::TailEdit`] without requiring `unsafe` in the engine.
///
/// # Safety
///
/// Every byte of every element in `slice` must be initialized (which holds for
/// all sound [`ZcElem`] implementations under invariant #2: no padding or
/// uninitialized interior bytes).
#[doc(hidden)]
#[inline(always)]
pub unsafe fn elem_slice_as_bytes<T: ZcElem>(slice: &[T]) -> &[u8] {
	let byte_len = core::mem::size_of_val(slice);

	// SAFETY: Caller guarantees every byte of every `T` in `slice` is
	// initialized (`T: ZcElem` guarantees alignment one and no padding or
	// uninitialized interior storage), and `slice` is a valid Rust slice so
	// `byte_len <= isize::MAX`.
	unsafe { core::slice::from_raw_parts(slice.as_ptr() as *const u8, byte_len) }
}

#[cfg(all(kani, feature = "kani"))]
mod utf8_proofs {
	use super::validate_from_utf8;
	use super::validate_utf8_rfc3629;

	/// Every 0..=4 byte sequence is accepted by `validate_utf8_rfc3629` if and
	/// only if `core::str::from_utf8` accepts it.
	#[kani::proof]
	#[kani::unwind(6)]
	fn utf8_rfc3629_matches_core_up_to_4_bytes() {
		let bytes: [u8; 4] = kani::any();
		let len: usize = kani::any();
		kani::assume(len <= 4);

		let slice = &bytes[..len];
		assert_eq!(
			validate_utf8_rfc3629(slice).is_ok(),
			core::str::from_utf8(slice).is_ok()
		);
		assert_eq!(
			validate_from_utf8(slice).is_ok(),
			core::str::from_utf8(slice).is_ok()
		);
	}

	/// Multi-character combinations (e.g. ASCII + 2/3/4-byte + trailing bytes)
	/// match `core::str::from_utf8` identically.
	#[kani::proof]
	#[kani::unwind(8)]
	fn utf8_rfc3629_matches_core_multi_sequence() {
		let bytes: [u8; 6] = kani::any();
		let len: usize = kani::any();
		kani::assume(len <= 6);

		let slice = &bytes[..len];
		assert_eq!(
			validate_utf8_rfc3629(slice).is_ok(),
			core::str::from_utf8(slice).is_ok()
		);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn assert_utf8_matches_core(bytes: &[u8]) {
		let expected = core::str::from_utf8(bytes).is_ok();
		assert_eq!(
			validate_utf8_rfc3629(bytes).is_ok(),
			expected,
			"RFC 3629 validator disagreed with core::str::from_utf8 on {bytes:02X?}"
		);
		assert_eq!(
			validate_from_utf8(bytes).is_ok(),
			expected,
			"validate_from_utf8 disagreed with core::str::from_utf8 on {bytes:02X?}"
		);
		assert_eq!(
			str_from_utf8(bytes).is_ok(),
			expected,
			"str_from_utf8 disagreed with core::str::from_utf8 on {bytes:02X?}"
		);
	}

	#[test]
	fn utf8_rfc3629_matches_core_for_empty_and_all_1_and_2_byte_sequences() {
		assert_utf8_matches_core(&[]);

		for b0 in 0u8..=255 {
			assert_utf8_matches_core(&[b0]);
		}

		for b0 in 0u8..=255 {
			for b1 in 0u8..=255 {
				assert_utf8_matches_core(&[b0, b1]);
			}
		}
	}

	#[test]
	fn utf8_rfc3629_matches_core_for_3_byte_boundaries() {
		let lead_bytes = [
			0xDF, 0xE0, 0xE1, 0xEC, 0xED, 0xEE, 0xEF, 0xF0, 0xF4, 0xF5, 0xFF,
		];
		let b2_samples = [0x00, 0x7F, 0x80, 0x9F, 0xA0, 0xBF, 0xC0, 0xFF];

		for b0 in lead_bytes {
			for b1 in 0u8..=255 {
				for b2 in b2_samples {
					assert_utf8_matches_core(&[b0, b1, b2]);
				}
			}
		}
	}

	#[test]
	fn utf8_rfc3629_matches_core_for_4_byte_boundaries_and_truncations() {
		let lead_bytes = [0xEF, 0xF0, 0xF1, 0xF3, 0xF4, 0xF5, 0xFE, 0xFF];
		let cont_samples = [0x00, 0x7F, 0x80, 0x8F, 0x90, 0xBF, 0xC0, 0xFF];

		for b0 in lead_bytes {
			for b1 in 0u8..=255 {
				for b2 in cont_samples {
					// Truncated 3-byte prefix of a 4-byte lead
					assert_utf8_matches_core(&[b0, b1, b2]);
					for b3 in [0x7F, 0x80, 0xBF, 0xC0] {
						assert_utf8_matches_core(&[b0, b1, b2, b3]);
					}
				}
			}
		}
	}

	#[test]
	fn utf8_rfc3629_matches_core_for_mixed_multibyte_and_ascii_sequences() {
		// Valid mixed ASCII + 2/3/4-byte scalar values at boundary code points
		// and pure-ASCII buffers spanning multiple 8-byte SWAR chunks.
		let valid_cases: &[&str] = &[
			"hello",
			"01234567",
			"0123456789abcdef",
			"0123456789abcdef0123456789",
			"\u{007F}\u{0080}\u{07FF}\u{0800}\u{D7FF}\u{E000}\u{FFFF}\u{10000}\u{10FFFF}",
			"prefix-café-日本語-🦀-suffix-with-long-ascii-tail-0123456789abcdef",
		];

		for case in valid_cases {
			assert_utf8_matches_core(case.as_bytes());
		}

		// Invalid overlong, surrogate, out-of-range, and truncated sequences after ASCII.
		let invalid_cases: &[&[u8]] = &[
			b"abc\xC0\xAFdef",
			b"abc\xC1\xBFdef",
			b"abc\xE0\x9F\x80def",
			b"abc\xED\xA0\x80def",
			b"abc\xED\xBF\xBFdef",
			b"abc\xF0\x8F\x80\x80def",
			b"abc\xF4\x90\x80\x80def",
			b"abc\xF5\x80\x80\x80def",
			b"abc\xC2",
			b"abc\xE2\x82",
			b"abc\xF0\x9F\x98",
		];

		for case in invalid_cases {
			assert_utf8_matches_core(case);
		}

		// Exercise the 8-byte SWAR prefix loop exiting at every chunk alignment
		// offset (0..=15) for valid multi-byte and invalid sequences.
		let valid_suffix = "é日本語🦀tail".as_bytes();
		for prefix_len in 0..=15 {
			let mut buf = [b'a'; 40];
			buf[prefix_len..prefix_len + valid_suffix.len()].copy_from_slice(valid_suffix);
			assert_utf8_matches_core(&buf[..prefix_len + valid_suffix.len()]);

			for bad in [
				&b"\x80"[..],
				&b"\xC0\xAF"[..],
				&b"\xED\xA0\x80"[..],
				&b"\xF4\x90\x80\x80"[..],
			] {
				let mut invalid = [b'a'; 24];
				invalid[prefix_len..prefix_len + bad.len()].copy_from_slice(bad);
				assert_utf8_matches_core(&invalid[..prefix_len + bad.len()]);
			}
		}
	}

	#[test]
	fn descriptor_byte_helpers_validate_bounds_and_semantics() {
		// Header byte validation: valid, invalid bool, and short buffer.
		assert_eq!(validate_header_bytes::<PodBool>(&[0]), Ok(()));
		assert_eq!(validate_header_bytes::<PodBool>(&[1]), Ok(()));
		assert_eq!(
			validate_header_bytes::<PodBool>(&[2]),
			Err(PinaPodError::InvalidBool)
		);
		assert_eq!(
			validate_header_bytes::<PodU16>(&[0]),
			Err(PinaPodError::BufferTooSmall)
		);

		// Element slice byte validation: valid, invalid element, short buffer, overflow.
		assert_eq!(validate_elem_slice_bytes::<PodBool>(&[0, 1], 2), Ok(()));
		assert_eq!(
			validate_elem_slice_bytes::<PodBool>(&[0, 2], 2),
			Err(PinaPodError::InvalidBool)
		);
		assert_eq!(
			validate_elem_slice_bytes::<PodU16>(&[0, 1, 2], 2),
			Err(PinaPodError::BufferTooSmall)
		);
		assert_eq!(
			validate_elem_slice_bytes::<PodU16>(&[], usize::MAX),
			Err(PinaPodError::Overflow)
		);

		// elem_slice_as_bytes round-trip.
		let vals = [PodU16::from(0x0102), PodU16::from(0x0304)];
		assert_eq!(
			// SAFETY: `PodU16` is a `ZcElem` with fully initialized bytes.
			unsafe { elem_slice_as_bytes(&vals) },
			&[0x02, 0x01, 0x04, 0x03]
		);
	}
}
