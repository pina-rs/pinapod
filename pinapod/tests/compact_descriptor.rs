//! Parity, generic, escape-hatch, and direct engine tests for the
//! descriptor-driven compact codec (`pinapod::descriptor`) and
//! `#[pinapod(compact, codec = "inline" | "table")]`.

#![allow(
	dead_code,
	missing_docs,
	reason = "test schemas and fixtures exist to verify the codec engines, not as public API"
)]

use core::hash::Hash;
use core::hash::Hasher;
use core::marker::PhantomData;

use pinapod::Diagnostic;
use pinapod::PinaPod;
use pinapod::PinaPodCompact;
use pinapod::PinaPodError;
use pinapod::PinaPodPatch;
use pinapod::ZcElem;
use pinapod::ZcField;
use pinapod::ZcValidate;
use pinapod::descriptor;
use pinapod::descriptor::CompactSchemaDesc;
use pinapod::descriptor::CompactTailDesc;
use pinapod::descriptor::TailEdit;
use pinapod::descriptor::TailKind;
use pinapod::descriptor::TailPlan;
use pinapod::pod::PodBool;
use pinapod::pod::PodU16;
use pinapod::pod::PodU32;
use pinapod::pod::PodU64;

#[derive(PinaPod, Debug, PartialEq, Eq)]
#[repr(u8)]
enum AccountState {
	Active = 1,
	Frozen = 2,
}

#[derive(PinaPod, Debug, PartialEq, Eq)]
#[pinapod(compact, codec = "inline")]
struct ParityInline {
	#[pinapod(skip_patch)]
	pub discriminator: [u8; 4],
	pub state: AccountState,
	pub active: bool,
	pub maybe_score: Option<u32>,
	pub fixed_words: [u16; 2],
	pub title: pinapod::String<32>,
	pub items: pinapod::Vec<PodBool, 8>,
	pub note: Option<pinapod::String<32>>,
	pub tags: Option<pinapod::Vec<u32, 8>>,
	#[pinapod(skip_patch)]
	pub sealed: pinapod::String<8>,
}

#[derive(PinaPod, Debug, PartialEq, Eq)]
#[pinapod(compact, codec = "table")]
struct ParityTable {
	#[pinapod(skip_patch)]
	pub discriminator: [u8; 4],
	pub state: AccountState,
	pub active: bool,
	pub maybe_score: Option<u32>,
	pub fixed_words: [u16; 2],
	pub title: pinapod::String<32>,
	pub items: pinapod::Vec<PodBool, 8>,
	pub note: Option<pinapod::String<32>>,
	pub tags: Option<pinapod::Vec<u32, 8>>,
	#[pinapod(skip_patch)]
	pub sealed: pinapod::String<8>,
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "table")]
struct ManyTailsTable {
	pub id: u64,
	pub t0: pinapod::String<16>,
	pub t1: pinapod::Vec<u16, 8>,
	pub t2: Option<pinapod::String<16>>,
	pub t3: Option<pinapod::Vec<u32, 8>>,
	pub t4: pinapod::String<16>,
	pub t5: pinapod::Vec<u8, 16>,
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "inline")]
struct ManyTailsInline {
	pub id: u64,
	pub t0: pinapod::String<16>,
	pub t1: pinapod::Vec<u16, 8>,
	pub t2: Option<pinapod::String<16>>,
	pub t3: Option<pinapod::Vec<u32, 8>>,
	pub t4: pinapod::String<16>,
	pub t5: pinapod::Vec<u8, 16>,
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "table")]
struct HeaderOnlyTable {
	pub rev: u64,
	pub ok: bool,
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "table")]
struct TailsOnlyTable {
	pub label: pinapod::String<16>,
	pub opt_vals: Option<pinapod::Vec<PodBool, 4>>,
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "table")]
struct GenericTable<T, const CAP: usize>
where
	T: ZcField,
{
	pub tag: u8,
	pub payload: pinapod::Vec<T, CAP>,
	pub note: Option<pinapod::String<CAP>>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LifetimeTag<'a> {
	byte: u8,
	marker: PhantomData<&'a ()>,
}

impl ZcValidate for LifetimeTag<'_> {
	const TRIVIALLY_VALID: bool = true;

	fn validate_ref(_: &Self) -> Result<(), PinaPodError> {
		Ok(())
	}
}

// SAFETY: `LifetimeTag` is alignment 1, no padding, all bit patterns valid.
#[allow(unsafe_code)]
unsafe impl ZcElem for LifetimeTag<'_> {}

// SAFETY: `LifetimeTag` is its own alignment-1 pod.
#[allow(unsafe_code)]
unsafe impl ZcField for LifetimeTag<'_> {
	type Pod = Self;
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "table")]
struct LifetimeTable<'a> {
	pub marker: LifetimeTag<'a>,
	pub label: pinapod::String<16>,
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "table")]
struct WidePrefixTable {
	pub s1: pinapod::PodString<16, 1>,
	pub s2: pinapod::PodString<300, 2>,
	pub s4: pinapod::PodString<70_000, 4>,
	pub s8: Option<pinapod::PodString<16, 8>>,
	pub v8: Option<pinapod::PodVec<u64, 4, 8>>,
}

fn hash_of<T: Hash>(value: &T) -> u64 {
	let mut hasher = std::collections::hash_map::DefaultHasher::new();
	value.hash(&mut hasher);
	hasher.finish()
}

#[test]
fn inline_and_table_codecs_produce_identical_wire_bytes_views_and_diagnostics() {
	assert_eq!(ParityInline::HEADER_SIZE, ParityTable::HEADER_SIZE);
	assert_eq!(ParityInline::MIN_SIZE, ParityTable::MIN_SIZE);
	assert_eq!(ParityInline::MAX_SIZE, ParityTable::MAX_SIZE);
	assert_eq!(ParityInline::TAIL_ALIGNMENT, ParityTable::TAIL_ALIGNMENT);

	let bools = [PodBool::from(true), PodBool::from(false)];
	let tags = [PodU32::from(10), PodU32::from(20), PodU32::from(30)];

	let mut buf_inline = vec![0u8; ParityInline::MAX_SIZE];
	let mut buf_table = vec![0u8; ParityTable::MAX_SIZE];

	let init_inline = ParityInlinePatch::new()
		.state(AccountState::Active)
		.active(true)
		.maybe_score(Some(99u32))
		.fixed_words([1u16, 2u16])
		.title("café-🦀")
		.replace_items(&bools)
		.note(Some("hello"))
		.replace_tags(Some(&tags));
	let init_table = ParityTablePatch::new()
		.state(AccountState::Active)
		.active(true)
		.maybe_score(Some(99u32))
		.fixed_words([1u16, 2u16])
		.title("café-🦀")
		.replace_items(&bools)
		.note(Some("hello"))
		.replace_tags(Some(&tags));

	let len_i = ParityInline::initialize(&mut buf_inline, &init_inline).unwrap();
	let len_t = ParityTable::initialize(&mut buf_table, &init_table).unwrap();
	assert_eq!(len_i, len_t);
	assert_eq!(buf_inline, buf_table);

	// Check view surface, companions, and to_native on table codec.
	let view_t = ParityTable::read_prefix(&buf_table).unwrap();
	assert_eq!(view_t.encoded_len(), len_t);
	assert_eq!(view_t.storage_len(), ParityTable::MAX_SIZE);
	assert_eq!(view_t.spare_capacity(), ParityTable::MAX_SIZE - len_t);
	assert_eq!(view_t.title(), "café-🦀");
	assert_eq!(view_t.items(), &bools);
	assert_eq!(view_t.note(), Some("hello"));
	assert_eq!(view_t.tags(), Some(&tags[..]));
	assert_eq!(view_t.sealed(), "");

	let mut trimmed = buf_table[..len_t].to_vec();
	let view_trimmed = ParityTable::read_prefix(&trimmed).unwrap();
	assert_eq!(view_t, view_trimmed);
	assert_eq!(hash_of(&view_t), hash_of(&view_trimmed));
	assert!(format!("{view_t:?}").contains("ParityTable"));

	let native = view_t.to_native().unwrap();
	assert_eq!(native.state, AccountState::Active);
	assert!(native.active);
	assert_eq!(native.maybe_score, Some(99));
	assert_eq!(native.fixed_words, [1, 2]);
	assert_eq!(native.title.as_str(), "café-🦀");
	assert_eq!(native.items.as_slice(), &bools);
	assert_eq!(
		native.note.as_ref().map(pinapod::PodString::as_str),
		Some("hello")
	);
	assert_eq!(
		native.tags.as_ref().map(pinapod::pod::PodVecRepr::as_slice),
		Some(&tags[..])
	);

	// Growing patch on trimmed buffer returns identical Ok(Err(required_len)) without mutation.
	let grow_inline = ParityInlinePatch::new()
		.title("a much longer replacement title")
		.note(None)
		.replace_tags(Some(&tags));
	let grow_table = ParityTablePatch::new()
		.title("a much longer replacement title")
		.note(None)
		.replace_tags(Some(&tags));

	let mut trimmed_i = buf_inline[..len_i].to_vec();
	let snap = trimmed.clone();
	let req_i = grow_inline.try_update_or_len(&mut trimmed_i).unwrap();
	let req_t = grow_table.try_update_or_len(&mut trimmed).unwrap();
	assert_eq!(req_i, req_t);
	assert!(req_t.is_err());
	assert_eq!(trimmed, snap);
	assert_eq!(
		ParityTable::updated_len(&trimmed, &grow_table).unwrap(),
		req_t.unwrap_err()
	);
	assert_eq!(
		ParityTable::update(&mut trimmed, &grow_table),
		Err(PinaPodError::BufferTooSmall)
	);

	// Apply patch on full buffer and compare bytes.
	let new_i = ParityInline::update(&mut buf_inline, &grow_inline).unwrap();
	let new_t = ParityTable::update(&mut buf_table, &grow_table).unwrap();
	assert_eq!(new_i, new_t);
	assert_eq!(buf_inline, buf_table);

	// Clearing optional tags and shrinking clears vacated bytes identically.
	let shrink_inline = ParityInlinePatch::new()
		.state(AccountState::Frozen)
		.title("ok")
		.replace_items(&[])
		.replace_tags(None);
	let shrink_table = ParityTablePatch::new()
		.state(AccountState::Frozen)
		.title("ok")
		.replace_items(&[])
		.replace_tags(None);

	let s_i = shrink_inline.update(&mut buf_inline).unwrap();
	let s_t = shrink_table.update(&mut buf_table).unwrap();
	assert_eq!(s_i, s_t);
	assert_eq!(buf_inline, buf_table);
	assert!(buf_table[s_t..].iter().all(|&b| b == 0));

	let view_after = ParityTable::read_prefix(&buf_table).unwrap();
	assert_eq!(view_after.note(), None);
	assert_eq!(view_after.tags(), None);
	let native_after = view_after.to_native().unwrap();
	assert_eq!(native_after.note, None);
	assert_eq!(native_after.tags, None);

	// Fuzz 2,000 pseudo-random byte corruptions: inline validate, table validate,
	// and table diagnose must agree on every single input!
	let seed = buf_table[..s_t].to_vec();
	let mut rng = 0x9E37_79B9_7F4A_7C15_u64;
	let mut next = || {
		rng ^= rng << 13;
		rng ^= rng >> 7;
		rng ^= rng << 17;
		rng
	};

	for _ in 0..2_000 {
		let mut corrupted = seed.clone();

		for _ in 0..=(next() % 3) {
			let idx = (next() as usize) % corrupted.len();
			corrupted[idx] = (next() % 256) as u8;
		}

		let v_inline = <ParityInline as PinaPodCompact>::validate(&corrupted);
		let v_table = <ParityTable as PinaPodCompact>::validate(&corrupted);
		let d_table = ParityTable::diagnose(&corrupted);
		let l_inline = <ParityInline as PinaPodCompact>::validate_layout(&corrupted);
		let l_table = <ParityTable as PinaPodCompact>::validate_layout(&corrupted);

		assert_eq!(v_inline, v_table, "validate mismatch on {corrupted:?}");
		assert_eq!(
			l_inline, l_table,
			"validate_layout mismatch on {corrupted:?}"
		);
		assert_eq!(
			v_table,
			d_table.map_err(|d| d.error),
			"diagnose mismatch on {corrupted:?}"
		);
	}
}

#[test]
fn many_tails_simultaneous_forward_and_backward_shifts_match_inline() {
	let mut buf_t = vec![0u8; ManyTailsTable::MAX_SIZE];
	let mut buf_i = vec![0u8; ManyTailsInline::MAX_SIZE];

	let v1 = [PodU16::from(1), PodU16::from(2), PodU16::from(3)];
	let v3 = [PodU32::from(100), PodU32::from(200)];
	let v5 = [9u8, 8, 7, 6, 5];

	let p_t = ManyTailsTablePatch::new()
		.id(7)
		.t0("alpha")
		.replace_t1(&v1)
		.t2(Some("middle"))
		.replace_t3(Some(&v3))
		.t4("gamma")
		.replace_t5(&v5);
	let p_i = ManyTailsInlinePatch::new()
		.id(7)
		.t0("alpha")
		.replace_t1(&v1)
		.t2(Some("middle"))
		.replace_t3(Some(&v3))
		.t4("gamma")
		.replace_t5(&v5);

	assert_eq!(
		ManyTailsTable::initialize(&mut buf_t, &p_t).unwrap(),
		ManyTailsInline::initialize(&mut buf_i, &p_i).unwrap()
	);
	assert_eq!(buf_t, buf_i);

	// Simultaneous shift: grow t0 (pushes t1 forward), clear t2 (pulls t3/t4/t5 backward)!
	let u_t = ManyTailsTablePatch::new().t0("alpha-extended!!").t2(None);
	let u_i = ManyTailsInlinePatch::new().t0("alpha-extended!!").t2(None);
	assert_eq!(
		ManyTailsTable::update(&mut buf_t, &u_t).unwrap(),
		ManyTailsInline::update(&mut buf_i, &u_i).unwrap()
	);
	assert_eq!(buf_t, buf_i);

	let view = ManyTailsTable::read_prefix(&buf_t).unwrap();
	assert_eq!(view.t0(), "alpha-extended!!");
	assert_eq!(view.t1(), &v1);
	assert_eq!(view.t2(), None);
	assert_eq!(view.t3(), Some(&v3[..]));
	assert_eq!(view.t4(), "gamma");
	assert_eq!(view.t5(), &v5);

	// Reverse direction: shrink t0 (pulls t1 backward), restore long t2 (pushes t3/t4/t5 forward)!
	let reverse_table = ManyTailsTablePatch::new()
		.t0("a")
		.t2(Some("0123456789abcdef"));
	let reverse_inline = ManyTailsInlinePatch::new()
		.t0("a")
		.t2(Some("0123456789abcdef"));
	assert_eq!(
		ManyTailsTable::update(&mut buf_t, &reverse_table).unwrap(),
		ManyTailsInline::update(&mut buf_i, &reverse_inline).unwrap()
	);
	assert_eq!(buf_t, buf_i);

	let view2 = ManyTailsTable::read_prefix(&buf_t).unwrap();
	assert_eq!(view2.t0(), "a");
	assert_eq!(view2.t1(), &v1);
	assert_eq!(view2.t2(), Some("0123456789abcdef"));
	assert_eq!(view2.t3(), Some(&v3[..]));
	assert_eq!(view2.t4(), "gamma");
	assert_eq!(view2.t5(), &v5);
}

#[test]
fn generic_lifetime_header_only_tails_only_and_wide_prefix_table_schemas_work() {
	// Header-only table schema
	let mut hdr_buf = vec![0u8; HeaderOnlyTable::MAX_SIZE];
	let hdr_patch = HeaderOnlyTablePatch::new().rev(42).ok(true);
	assert_eq!(
		HeaderOnlyTable::initialize(&mut hdr_buf, &hdr_patch).unwrap(),
		HeaderOnlyTable::HEADER_SIZE
	);
	let hdr_view = HeaderOnlyTable::read_prefix(&hdr_buf).unwrap();
	assert_eq!(hdr_view.rev.get(), 42);
	assert!(hdr_view.ok.get());
	assert_eq!(HeaderOnlyTable::diagnose(&hdr_buf), Ok(()));
	hdr_buf[8] = 3;
	assert_eq!(
		HeaderOnlyTable::diagnose(&hdr_buf),
		Err(Diagnostic::new("ok", PinaPodError::InvalidBool))
	);

	// Tails-only table schema (no inline fields)
	let mut tails_buf = vec![0u8; TailsOnlyTable::MAX_SIZE];
	let flags = [PodBool::from(true), PodBool::from(false)];
	let tails_patch = TailsOnlyTablePatch::new()
		.label("tail")
		.replace_opt_vals(Some(&flags));
	let len =
		PinaPodPatch::<TailsOnlyTable>::initialize_zeroed(&tails_patch, &mut tails_buf).unwrap();
	let tails_view = TailsOnlyTable::read_prefix(&tails_buf[..len]).unwrap();
	assert_eq!(tails_view.label(), "tail");
	assert_eq!(tails_view.opt_vals(), Some(&flags[..]));
	assert_eq!(TailsOnlyTable::diagnose(&tails_buf[..len]), Ok(()));

	// Generic type + const param table schema
	let mut gen_buf = vec![0u8; GenericTable::<u32, 8>::MAX_SIZE];
	let vals = [PodU32::from(11), PodU32::from(22)];
	let gen_patch = GenericTablePatch::<u32, 8>::new()
		.tag(3)
		.replace_payload(&vals)
		.note(Some("hi"));
	let gen_len = GenericTable::<u32, 8>::initialize(&mut gen_buf, &gen_patch).unwrap();
	let gen_view = GenericTable::<u32, 8>::read_prefix(&gen_buf[..gen_len]).unwrap();
	assert_eq!(gen_view.tag, 3);
	assert_eq!(gen_view.payload(), &vals);
	assert_eq!(gen_view.note(), Some("hi"));
	assert_eq!(
		GenericTable::<u32, 8>::diagnose(&gen_buf[..gen_len]),
		Ok(())
	);

	// Lifetime-parameterized table schema
	let mut lt_buf = vec![0u8; LifetimeTable::<'static>::MAX_SIZE];
	let lt_patch = LifetimeTablePatch::<'_, 'static>::new()
		.marker(LifetimeTag {
			byte: 5,
			marker: PhantomData,
		})
		.label("borrowed");
	let lt_len = LifetimeTable::<'static>::initialize(&mut lt_buf, &lt_patch).unwrap();
	let lt_view = LifetimeTable::<'static>::read_prefix(&lt_buf[..lt_len]).unwrap();
	assert_eq!(lt_view.marker.byte, 5);
	assert_eq!(lt_view.label(), "borrowed");
	assert_eq!(
		LifetimeTable::<'static>::diagnose(&lt_buf[..lt_len]),
		Ok(())
	);

	// Wide prefix (1, 2, 4, 8 bytes) table schema
	let mut wide_buf = vec![0u8; WidePrefixTable::HEADER_SIZE + 64];
	let wide_vals = [PodU64::from(100), PodU64::from(200)];
	let wide_patch = WidePrefixTablePatch::new()
		.s1("a")
		.s2("bb")
		.s4("ccc")
		.s8(Some("dddd"))
		.replace_v8(Some(&wide_vals));
	let wide_len = WidePrefixTable::initialize(&mut wide_buf, &wide_patch).unwrap();
	let wide_view = WidePrefixTable::read_prefix(&wide_buf[..wide_len]).unwrap();
	assert_eq!(wide_view.s1(), "a");
	assert_eq!(wide_view.s2(), "bb");
	assert_eq!(wide_view.s4(), "ccc");
	assert_eq!(wide_view.s8(), Some("dddd"));
	assert_eq!(wide_view.v8(), Some(&wide_vals[..]));
	assert_eq!(WidePrefixTable::diagnose(&wide_buf[..wide_len]), Ok(()));

	// Also exercise PinaPodPatch trait methods directly on table codec
	assert_eq!(
		PinaPodPatch::<WidePrefixTable>::updated_len(&wide_patch, &wide_buf[..wide_len]).unwrap(),
		wide_len
	);
	assert_eq!(
		PinaPodPatch::<WidePrefixTable>::update(&wide_patch, &mut wide_buf[..wide_len]).unwrap(),
		wide_len
	);
	assert_eq!(
		PinaPodPatch::<WidePrefixTable>::try_update_or_len(&wide_patch, &mut wide_buf[..wide_len])
			.unwrap(),
		Ok(wide_len)
	);
}

#[test]
fn direct_descriptor_engine_covers_all_error_and_edge_paths() {
	fn validate_bool_hdr(hdr: &[u8]) -> Result<(), PinaPodError> {
		if hdr[0] > 1 {
			Err(PinaPodError::InvalidBool)
		} else {
			Ok(())
		}
	}

	fn validate_bool_elems(bytes: &[u8], count: usize) -> Result<(), PinaPodError> {
		pinapod::traits::validate_elem_slice_bytes::<PodBool>(bytes, count)
	}

	// 1. Storage len edge cases: alignment 0, min < header, max < min, misaligned, out of range.
	let bad_align = CompactSchemaDesc {
		header_size: 4,
		min_size: 4,
		max_size: 8,
		tail_alignment: 0,
		validate_header: None,
		tails: &[],
	};
	assert_eq!(
		descriptor::validate_storage_len(&bad_align, 4),
		Err(PinaPodError::InvalidLength)
	);

	let min_lt_hdr = CompactSchemaDesc {
		header_size: 8,
		min_size: 4,
		max_size: 16,
		tail_alignment: 1,
		validate_header: None,
		tails: &[],
	};
	assert_eq!(
		descriptor::validate_storage_len(&min_lt_hdr, 4),
		Err(PinaPodError::InvalidLength)
	);

	let max_lt_min = CompactSchemaDesc {
		header_size: 4,
		min_size: 8,
		max_size: 4,
		tail_alignment: 1,
		validate_header: None,
		tails: &[],
	};
	assert_eq!(
		descriptor::validate_storage_len(&max_lt_min, 8),
		Err(PinaPodError::InvalidLength)
	);

	let aligned = CompactSchemaDesc {
		header_size: 4,
		min_size: 4,
		max_size: 12,
		tail_alignment: 4,
		validate_header: None,
		tails: &[],
	};
	assert_eq!(descriptor::validate_storage_len(&aligned, 8), Ok(()));
	assert_eq!(
		descriptor::validate_storage_len(&aligned, 6),
		Err(PinaPodError::InvalidLength)
	);
	assert_eq!(
		descriptor::validate_storage_len(&aligned, 2),
		Err(PinaPodError::InvalidLength)
	);

	// 2. Full descriptor with all 4 tail kinds + header validator + elem validator.
	// Header layout: [bool(1), s_len(1), v_len(2), os_tag(1), ov_tag(1)] = 6 bytes.
	let tails = [
		CompactTailDesc {
			kind: TailKind::String,
			hdr_offset: 1,
			pfx: 1,
			max: 4,
			elem_size: 1,
			validate_elems: None,
		},
		CompactTailDesc {
			kind: TailKind::Vec,
			hdr_offset: 2,
			pfx: 2,
			max: 4,
			elem_size: 1,
			validate_elems: Some(validate_bool_elems),
		},
		CompactTailDesc {
			kind: TailKind::OptionString,
			hdr_offset: 4,
			pfx: 1,
			max: 4,
			elem_size: 1,
			validate_elems: None,
		},
		CompactTailDesc {
			kind: TailKind::OptionVec,
			hdr_offset: 5,
			pfx: 2,
			max: 4,
			elem_size: 1,
			validate_elems: Some(validate_bool_elems),
		},
	];
	let desc = CompactSchemaDesc {
		header_size: 6,
		min_size: 6,
		max_size: 64,
		tail_alignment: 1,
		validate_header: Some(validate_bool_hdr),
		tails: &tails,
	};

	// Invalid edit count, Clear on non-option, count > max, bad prefix width,
	// string bytes.len() != count, vec bytes.len() != count*elem_size, elem_size == 0,
	// bad element value, inline input validation error, mismatched plans len.
	let mut buf = [0u8; 32];
	assert_eq!(
		descriptor::preflight_lens(&desc, &buf, &[], None),
		Err(PinaPodError::InvalidLength)
	);
	assert_eq!(
		descriptor::preflight_lens(
			&desc,
			&buf,
			&[
				TailEdit::Clear,
				TailEdit::Keep,
				TailEdit::Keep,
				TailEdit::Keep
			],
			None,
		),
		Err(PinaPodError::InvalidLength)
	);
	assert_eq!(
		descriptor::preflight_lens(
			&desc,
			&buf,
			&[
				TailEdit::Replace {
					bytes: b"12345",
					count: 5
				},
				TailEdit::Keep,
				TailEdit::Keep,
				TailEdit::Keep,
			],
			None,
		),
		Err(PinaPodError::Overflow)
	);
	assert_eq!(
		descriptor::preflight_lens(
			&desc,
			&buf,
			&[
				TailEdit::Replace {
					bytes: b"ab",
					count: 3
				},
				TailEdit::Keep,
				TailEdit::Keep,
				TailEdit::Keep,
			],
			None,
		),
		Err(PinaPodError::InvalidLength)
	);
	assert_eq!(
		descriptor::preflight_lens(
			&desc,
			&buf,
			&[
				TailEdit::Keep,
				TailEdit::Replace {
					bytes: &[0, 1],
					count: 3
				},
				TailEdit::Keep,
				TailEdit::Keep,
			],
			None,
		),
		Err(PinaPodError::InvalidLength)
	);
	assert_eq!(
		descriptor::preflight_lens(
			&desc,
			&buf,
			&[
				TailEdit::Keep,
				TailEdit::Replace {
					bytes: &[0, 2],
					count: 2
				},
				TailEdit::Keep,
				TailEdit::Keep,
			],
			None,
		),
		Err(PinaPodError::InvalidBool)
	);
	let inline_err = || Err(PinaPodError::InvalidDiscriminant);
	assert_eq!(
		descriptor::preflight_lens(&desc, &buf, &[TailEdit::Keep; 4], Some(&inline_err)),
		Err(PinaPodError::InvalidDiscriminant)
	);

	// plans.len() != desc.tails.len()
	let mut short_plans = [TailPlan::default(); 2];
	assert_eq!(
		descriptor::try_update_or_len(
			&desc,
			&mut buf,
			&[TailEdit::Keep; 4],
			&mut short_plans,
			None,
			None,
		),
		Err(PinaPodError::InvalidLength)
	);

	// Invalid prefix width (e.g. 3) and zero elem_size in manual descriptors.
	let bad_pfx_tail = [CompactTailDesc {
		kind: TailKind::String,
		hdr_offset: 0,
		pfx: 3,
		max: 4,
		elem_size: 1,
		validate_elems: None,
	}];
	let bad_pfx_desc = CompactSchemaDesc {
		header_size: 4,
		min_size: 4,
		max_size: 16,
		tail_alignment: 1,
		validate_header: None,
		tails: &bad_pfx_tail,
	};
	assert_eq!(
		descriptor::validate_layout(&bad_pfx_desc, &[0; 4]),
		Err(PinaPodError::InvalidLength)
	);
	assert_eq!(
		descriptor::preflight_lens(
			&bad_pfx_desc,
			&[0; 4],
			&[TailEdit::Replace {
				bytes: b"a",
				count: 1
			}],
			None,
		),
		Err(PinaPodError::Overflow)
	);

	let zst_tail = [CompactTailDesc {
		kind: TailKind::Vec,
		hdr_offset: 0,
		pfx: 1,
		max: 4,
		elem_size: 0,
		validate_elems: None,
	}];
	let zst_desc = CompactSchemaDesc {
		header_size: 4,
		min_size: 4,
		max_size: 16,
		tail_alignment: 1,
		validate_header: None,
		tails: &zst_tail,
	};
	assert_eq!(
		descriptor::preflight_lens(
			&zst_desc,
			&[0; 4],
			&[TailEdit::Replace {
				bytes: &[],
				count: 1
			}],
			None,
		),
		Err(PinaPodError::InvalidLength)
	);

	// Initialize valid buffer, then test tail_range bounds & absent options & diagnose fallback name.
	let edits = [
		TailEdit::Replace {
			bytes: b"hi",
			count: 2,
		},
		TailEdit::Replace {
			bytes: &[0, 1],
			count: 2,
		},
		TailEdit::Replace {
			bytes: b"ok",
			count: 2,
		},
		TailEdit::Replace {
			bytes: &[1],
			count: 1,
		},
	];
	let mut write_hdr = |hdr: &mut [u8]| hdr[0] = 1;
	let encoded =
		descriptor::initialize_zeroed(&desc, &mut buf, &edits, None, Some(&mut write_hdr)).unwrap();
	assert_eq!(descriptor::validate_layout(&desc, &buf[..encoded]), Ok(()));
	assert_eq!(
		descriptor::validate_with_len(&desc, &buf[..encoded]),
		Ok(encoded)
	);

	// tail_range for all 4 indices + out-of-range index + truncated buffer.
	assert_eq!(
		descriptor::tail_range(&desc, &buf[..encoded], 0),
		Some((6, 2))
	);
	assert_eq!(
		descriptor::tail_range(&desc, &buf[..encoded], 1),
		Some((8, 2))
	);
	assert_eq!(
		descriptor::tail_range(&desc, &buf[..encoded], 2),
		Some((11, 2))
	);
	assert_eq!(
		descriptor::tail_range(&desc, &buf[..encoded], 3),
		Some((15, 1))
	);
	assert_eq!(descriptor::tail_range(&desc, &buf[..encoded], 4), None);
	assert_eq!(descriptor::tail_range(&desc, &buf[..3], 0), None);
	assert_eq!(descriptor::tail_range(&desc, &buf[..7], 0), None);
	assert_eq!(descriptor::tail_range(&desc, &buf[..9], 1), None);
	assert_eq!(descriptor::tail_range(&desc, &buf[..12], 2), None);
	assert_eq!(descriptor::tail_range(&desc, &buf[..15], 3), None);

	// Corrupt option vec element (index 3) and diagnose with shorter tail_names -> falls back to schema_name.
	let mut corrupt_opt_vec = buf[..encoded].to_vec();
	corrupt_opt_vec[15] = 9;
	assert_eq!(
		descriptor::diagnose(&desc, "Manual", &["s", "v"], None, &corrupt_opt_vec),
		Err(Diagnostic::new("Manual", PinaPodError::InvalidBool))
	);
	assert_eq!(
		descriptor::validate_with_len(&desc, &corrupt_opt_vec),
		Err(PinaPodError::InvalidBool)
	);
	// Corrupt option string UTF-8 and invalid tag on option vec.
	let mut corrupt_utf8 = buf[..encoded].to_vec();
	corrupt_utf8[11] = 0xFF;
	assert_eq!(
		descriptor::validate_with_len(&desc, &corrupt_utf8),
		Err(PinaPodError::InvalidUtf8)
	);
	let mut corrupt_tag = buf[..encoded].to_vec();
	corrupt_tag[5] = 7;
	assert_eq!(
		descriptor::validate_layout(&desc, &corrupt_tag),
		Err(PinaPodError::InvalidTag)
	);

	// Corrupt option vec count > max and option string len > max.
	let mut overlong_opt_vec = buf[..encoded].to_vec();
	overlong_opt_vec[13] = 9;
	assert_eq!(
		descriptor::validate_layout(&desc, &overlong_opt_vec),
		Err(PinaPodError::InvalidLength)
	);
	let mut overlong_opt_str = buf[..encoded].to_vec();
	overlong_opt_str[10] = 9;
	assert_eq!(
		descriptor::validate_layout(&desc, &overlong_opt_str),
		Err(PinaPodError::InvalidLength)
	);

	// Corrupt always-present vec count > max and header bool invalid.
	let mut overlong_vec = buf[..encoded].to_vec();
	overlong_vec[2] = 9;
	assert_eq!(
		descriptor::validate_layout(&desc, &overlong_vec),
		Err(PinaPodError::InvalidLength)
	);
	let mut bad_hdr = buf[..encoded].to_vec();
	bad_hdr[0] = 4;
	assert_eq!(
		descriptor::validate_with_len(&desc, &bad_hdr),
		Err(PinaPodError::InvalidBool)
	);
	assert_eq!(
		descriptor::preflight_lens(&desc, &bad_hdr, &[TailEdit::Keep; 4], None),
		Err(PinaPodError::InvalidBool)
	);

	// initialize_zeroed failure zeroes destination on header validation failure & inline input failure & BufferTooSmall.
	let mut dirty = [0xAAu8; 32];
	let mut write_bad_hdr = |hdr: &mut [u8]| hdr[0] = 9;
	assert_eq!(
		descriptor::initialize_zeroed(&desc, &mut dirty, &edits, None, Some(&mut write_bad_hdr)),
		Err(PinaPodError::InvalidBool)
	);
	assert!(dirty.iter().all(|&b| b == 0));

	let mut dirty2 = [0xBBu8; 32];
	assert_eq!(
		descriptor::initialize_zeroed(&desc, &mut dirty2, &edits, Some(&inline_err), None),
		Err(PinaPodError::InvalidDiscriminant)
	);
	assert!(dirty2.iter().all(|&b| b == 0));

	let mut tiny = [0xCCu8; 6];
	assert_eq!(
		descriptor::initialize_zeroed(&desc, &mut tiny, &edits, None, None),
		Err(PinaPodError::BufferTooSmall)
	);
	assert!(tiny.iter().all(|&b| b == 0));

	// Initialize with empty optional/always tails & Clear edit.
	let mut empty_buf = [0u8; 32];
	let clear_edits = [
		TailEdit::Keep,
		TailEdit::Keep,
		TailEdit::Clear,
		TailEdit::Clear,
	];
	let empty_len =
		descriptor::initialize_zeroed(&desc, &mut empty_buf, &clear_edits, None, None).unwrap();
	assert_eq!(empty_len, 6);
	assert_eq!(
		descriptor::tail_range(&desc, &empty_buf[..empty_len], 2),
		None
	);
	assert_eq!(
		descriptor::tail_range(&desc, &empty_buf[..empty_len], 3),
		None
	);

	// Direct checked_mul zero-stride and overflow paths plus check_prefix overflow path.
	assert_eq!(descriptor::validate_layout(&zst_desc, &[0; 4]), Ok(()));

	let huge_mul_tail = [CompactTailDesc {
		kind: TailKind::Vec,
		hdr_offset: 0,
		pfx: 8,
		max: usize::MAX,
		elem_size: 4,
		validate_elems: None,
	}];
	let huge_mul_desc = CompactSchemaDesc {
		header_size: 8,
		min_size: 8,
		max_size: 16,
		tail_alignment: 1,
		validate_header: None,
		tails: &huge_mul_tail,
	};
	assert_eq!(
		descriptor::validate_layout(&huge_mul_desc, &(usize::MAX as u64).to_le_bytes()),
		Err(PinaPodError::Overflow)
	);

	let narrow_pfx_tail = [CompactTailDesc {
		kind: TailKind::String,
		hdr_offset: 0,
		pfx: 1,
		max: 300,
		elem_size: 1,
		validate_elems: None,
	}];
	let narrow_pfx_desc = CompactSchemaDesc {
		header_size: 4,
		min_size: 4,
		max_size: 512,
		tail_alignment: 1,
		validate_header: None,
		tails: &narrow_pfx_tail,
	};
	assert_eq!(
		descriptor::preflight_lens(
			&narrow_pfx_desc,
			&[0; 4],
			&[TailEdit::Replace {
				bytes: &[b'a'; 256],
				count: 256,
			}],
			None,
		),
		Err(PinaPodError::Overflow)
	);

	// Cover direct `write_inline` callback invocation through `try_update_or_len`.
	let mut direct_plans = [TailPlan::default(); 4];
	let mut clear_bool = |hdr: &mut [u8]| hdr[0] = 0;
	let updated = descriptor::try_update_or_len(
		&desc,
		&mut buf,
		&[TailEdit::Keep; 4],
		&mut direct_plans,
		None,
		Some(&mut clear_bool),
	)
	.unwrap();
	assert_eq!(updated, Ok(encoded));
	assert_eq!(buf[0], 0);
}

mod const_size_test {
	#![allow(non_upper_case_globals)]

	use pinapod::PinaPod;

	#[derive(PinaPod)]
	#[pinapod(compact, codec = "table")]
	pub struct ConstSizeNamedTable<const size: usize> {
		pub tag: u8,
		pub label: pinapod::String<size>,
	}
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "table")]
struct CollidingBuilderNamesTable {
	pub __pinapod_tail_edits: u32,
	pub __pinapod_validate_inline: u16,
	pub __pinapod_write_inline: u8,
	pub label: pinapod::String<8>,
}

#[test]
fn descriptor_codec_avoids_const_size_and_internal_helper_name_collisions() {
	use const_size_test::ConstSizeNamedTable;
	use const_size_test::ConstSizeNamedTablePatch;

	let mut buf = vec![0u8; ConstSizeNamedTable::<8>::MAX_SIZE];
	let patch = ConstSizeNamedTablePatch::<8>::new().tag(1).label("ok");
	let len = ConstSizeNamedTable::<8>::initialize(&mut buf, &patch).unwrap();
	assert_eq!(
		ConstSizeNamedTable::<8>::read_prefix(&buf[..len])
			.unwrap()
			.label(),
		"ok"
	);

	let mut buf2 = vec![0u8; CollidingBuilderNamesTable::MAX_SIZE];
	let patch2 = CollidingBuilderNamesTablePatch::new()
		.__pinapod_tail_edits(7)
		.__pinapod_validate_inline(9)
		.__pinapod_write_inline(3)
		.label("hi");
	let len2 = CollidingBuilderNamesTable::initialize(&mut buf2, &patch2).unwrap();
	let view2 = CollidingBuilderNamesTable::read_prefix(&buf2[..len2]).unwrap();
	assert_eq!(view2.__pinapod_tail_edits.get(), 7);
	assert_eq!(view2.__pinapod_validate_inline.get(), 9);
	assert_eq!(view2.__pinapod_write_inline, 3);
	assert_eq!(view2.label(), "hi");
}
