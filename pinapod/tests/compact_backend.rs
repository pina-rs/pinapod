#![allow(
	unsafe_code,
	unused_qualifications,
	missing_docs,
	reason = "the invalid-element regression constructs an audited raw PodBool, layout assertions \
	          intentionally spell out trait paths, and these test fixtures are not a published \
	          surface"
)]

use pinapod::PinaPod;
use pinapod::PinaPodCompact;

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct Profile {
	pub authority: [u8; 32],
	pub level: u64,
	pub active: bool,
	pub bio: pinapod::String<64>,
	pub tags: pinapod::Vec<[u8; 32], 20>,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct ConstTailProfile<const BIO_CAP: usize, const TAG_CAP: usize> {
	pub bio: pinapod::String<BIO_CAP>,
	pub tags: pinapod::Vec<[u8; 4], TAG_CAP>,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct OptionalTailProfile {
	pub nickname: Option<pinapod::String<8>>,
	pub tags: Option<pinapod::Vec<[u8; 4], 3>>,
	pub note: pinapod::String<8>,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct StringVectorProfile {
	pub names: pinapod::Vec<pinapod::String<8>, 3>,
	pub note: pinapod::String<8>,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct ValidatedVectorProfile {
	pub flags: pinapod::Vec<pinapod::pod::PodBool, 3>,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct WidePrefixProfile {
	pub values: pinapod::PodVec<u64, 4, 8>,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct WidePrefixOptionalProfile {
	pub note: Option<pinapod::PodString<8, 8>>,
}

#[allow(dead_code)]
#[derive(PinaPod)]
struct FixedEventPayload {
	pub amount: u64,
	pub enabled: bool,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct OptionalInlineProfile {
	pub revision: Option<u64>,
	pub event: Option<FixedEventPayload>,
}

// A fixed enum whose valid discriminants start at one, so the all-zero
// initialization state is deliberately invalid for this field.
#[allow(dead_code)]
#[repr(u8)]
#[derive(PinaPod)]
enum Tier {
	Bronze = 1,
	Silver = 2,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
struct TieredProfile {
	pub tier: Tier,
	label: pinapod::String<4>,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
#[repr(u8)]
enum CompactEvent {
	Empty = 0,
	Label(pinapod::String<8>) = 1,
	Points(pinapod::Vec<u16, 3>) = 2,
	Fixed(FixedEventPayload) = 3,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
#[repr(u16)]
enum WideCompactEvent {
	Empty = 0,
	Label(pinapod::String<8>) = 300,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
#[repr(u8)]
enum ValidatedCompactEvent {
	Empty = 0,
	Flags(pinapod::Vec<pinapod::pod::PodBool, 3>) = 1,
}

#[allow(dead_code)]
#[derive(PinaPod)]
#[pinapod(compact)]
#[repr(u8)]
enum WidePrefixCompactEvent {
	Empty = 0,
	Values(pinapod::PodVec<u64, 4, 8>) = 1,
}

// --- Header tests ---
#[test]
fn compact_header_size() {
	// authority(32) + PodU64(8) + PodBool(1) + bio_len(1, PFX=1) + tags_len(2,
	// PFX=2) = 44
	assert_eq!(<Profile as pinapod::PinaPodCompact>::HEADER_SIZE, 44);
}

#[test]
fn compact_header_alignment() {
	assert_eq!(
		core::mem::align_of::<<Profile as pinapod::PinaPodCompact>::Header>(),
		1
	);
}

#[test]
fn compact_option_patch_accepts_native_options_and_stored_representations() {
	let mut buf = [0_u8; OptionalInlineProfile::MAX_SIZE];
	let event = FixedEventPayloadZc {
		amount: 21_u64.into(),
		enabled: true.into(),
	};
	let patch = OptionalInlineProfilePatch::new()
		.revision(Some(13_u64))
		.event(pinapod::pod::PodOption::some(event));

	let encoded_len = OptionalInlineProfile::initialize(&mut buf, &patch).unwrap();
	let profile = OptionalInlineProfile::read_prefix(&buf[..encoded_len]).unwrap();

	assert_eq!(profile.revision.get().map(|value| value.get()), Some(13));
	assert_eq!(
		profile
			.event
			.get_ref()
			.map(|value| (value.amount.get(), value.enabled.get())),
		Some((21, true)),
	);

	let patch = OptionalInlineProfilePatch::new().revision(None);
	OptionalInlineProfile::update(&mut buf, &patch).unwrap();
	let profile = OptionalInlineProfile::read_prefix(&buf).unwrap();

	assert!(profile.revision.is_none());
	assert!(profile.event.is_some());
}

#[test]
fn compact_const_generic_tail_capacity() {
	assert_eq!(
		<ConstTailProfile<5, 2> as pinapod::PinaPodCompact>::HEADER_SIZE,
		3
	);

	let mut buf = vec![0u8; ConstTailProfile::<5, 2>::MAX_SIZE];
	let tags = [[1; 4], [2; 4]];
	let patch = ConstTailProfilePatch::<5, 2>::new()
		.bio("hello")
		.replace_tags(&tags);
	let new_size = ConstTailProfile::<5, 2>::initialize(&mut buf, &patch).unwrap();
	assert_eq!(new_size, 3 + 5 + 8);

	{
		let profile = ConstTailProfile::<5, 2>::read_prefix(&buf).unwrap();
		assert_eq!(profile.bio(), "hello");
		assert_eq!(profile.tags(), &[[1; 4], [2; 4]]);
	}

	assert!(
		ConstTailProfilePatch::<5, 2>::new()
			.bio("too long")
			.updated_len(&buf)
			.is_err()
	);
	assert!(
		ConstTailProfilePatch::<5, 2>::new()
			.replace_tags(&[[0; 4], [1; 4], [2; 4]])
			.updated_len(&buf)
			.is_err()
	);
}

#[test]
fn compact_optional_dynamic_tails_store_only_active_payloads() {
	assert_eq!(
		<OptionalTailProfile as pinapod::PinaPodCompact>::HEADER_SIZE,
		3
	);

	let mut buf = vec![0u8; OptionalTailProfile::MAX_SIZE];
	{
		let tags = [[1; 4], [2; 4]];
		let patch = OptionalTailProfilePatch::new()
			.nickname(None)
			.replace_tags(Some(&tags))
			.note("ok");
		let new_size = OptionalTailProfile::initialize(&mut buf, &patch).unwrap();

		assert_eq!(new_size, 3 + 2 + 8 + 2);
		assert_eq!(&buf[..3], &[0, 1, 2]);
		assert_eq!(&buf[3..5], &[2, 0]);
		assert_eq!(&buf[5..13], &[1, 1, 1, 1, 2, 2, 2, 2]);
		assert_eq!(&buf[13..15], b"ok");
	}

	let profile = OptionalTailProfile::read_prefix(&buf[..15]).unwrap();
	assert_eq!(profile.nickname(), None);
	assert_eq!(profile.tags(), Some(&[[1; 4], [2; 4]][..]));
	assert_eq!(profile.note(), "ok");

	let mut none_only = vec![0u8; 3];
	{
		let patch = OptionalTailProfilePatch::new()
			.nickname(None)
			.replace_tags(None);
		let new_size = OptionalTailProfile::initialize(&mut none_only, &patch).unwrap();
		assert_eq!(new_size, 3);
		assert_eq!(&none_only, &[0, 0, 0]);
	}
}

#[test]
fn compact_optional_dynamic_tails_validate_tags_and_payloads() {
	let mut bad_tag = vec![0u8; 3];
	bad_tag[0] = 2;
	assert_eq!(
		OptionalTailProfile::validate(&bad_tag),
		Err(pinapod::PinaPodError::InvalidTag)
	);

	let missing_payload_prefix = [1u8, 0, 0];
	assert_eq!(
		OptionalTailProfile::validate(&missing_payload_prefix),
		Err(pinapod::PinaPodError::BufferTooSmall)
	);

	let mut overlong = vec![0u8; 4];
	overlong[0] = 1;
	overlong[3] = 9;
	assert_eq!(
		OptionalTailProfile::validate(&overlong),
		Err(pinapod::PinaPodError::InvalidLength)
	);
}

#[test]
fn compact_string_vectors_are_fixed_stride_and_validate_each_string() {
	let mut ada = pinapod::String::<8>::default();
	ada.try_set("Ada").unwrap();
	let mut grace = pinapod::String::<8>::default();
	grace.try_set("Grace").unwrap();
	let names = [ada, grace];
	let mut buffer = [0u8; StringVectorProfile::MAX_SIZE];

	let patch = StringVectorProfilePatch::new()
		.replace_names(&names)
		.note("ok");
	let encoded_len = StringVectorProfile::initialize(&mut buffer, &patch).unwrap();

	assert_eq!(
		encoded_len,
		3 + 2 * core::mem::size_of::<pinapod::String<8>>() + 2
	);
	let profile = StringVectorProfile::read_prefix(&buffer[..encoded_len]).unwrap();
	assert_eq!(profile.names()[0].as_str(), "Ada");
	assert_eq!(profile.names()[1].as_str(), "Grace");
	assert_eq!(profile.note(), "ok");

	// Header is names count (u16) + note length (u8). The first element
	// begins at byte 3 and retains its own one-byte string length prefix.
	buffer[3] = 9;
	assert_eq!(
		StringVectorProfile::validate(&buffer[..encoded_len]),
		Err(pinapod::PinaPodError::InvalidLength)
	);
}

#[test]
fn compact_patches_validate_elements_before_writing() {
	let invalid_byte = 2u8;
	let invalid = unsafe { &*((&raw const invalid_byte).cast::<pinapod::pod::PodBool>()) };
	let mut buffer = [0u8; ValidatedVectorProfile::MAX_SIZE];

	let patch = ValidatedVectorProfilePatch::new().replace_flags(core::slice::from_ref(invalid));
	assert_eq!(
		ValidatedVectorProfile::update(&mut buffer, &patch),
		Err(pinapod::PinaPodError::InvalidBool)
	);
	assert!(buffer.iter().all(|byte| *byte == 0));

	let mut event_buffer = [0u8; ValidatedCompactEvent::MAX_SIZE];
	let event_snapshot = event_buffer;
	let event_patch = ValidatedCompactEventPatch::Flags(core::slice::from_ref(invalid));

	assert_eq!(
		ValidatedCompactEvent::update(&mut event_buffer, &event_patch),
		Err(pinapod::PinaPodError::InvalidBool)
	);
	assert_eq!(event_buffer, event_snapshot);
}

#[test]
fn compact_tagged_union_stores_only_active_variant_payload() {
	assert_eq!(<CompactEvent as pinapod::PinaPodCompact>::HEADER_SIZE, 1);

	let label = [1u8, 2, b'o', b'k'];

	match CompactEvent::read_prefix(&label).unwrap() {
		CompactEventRef::Label(value) => assert_eq!(value, "ok"),
		_ => panic!("expected label variant"),
	}

	let points = [2u8, 2, 0, 5, 0, 7, 0];

	match CompactEvent::read_prefix(&points).unwrap() {
		CompactEventRef::Points(values) => {
			assert_eq!(values.len(), 2);
			assert_eq!(values[0].get(), 5);
			assert_eq!(values[1].get(), 7);
		}
		_ => panic!("expected points variant"),
	}

	let mut fixed = vec![3u8; 1 + FixedEventPayload::SIZE];
	fixed[1..9].copy_from_slice(&9u64.to_le_bytes());
	fixed[9] = 1;

	match CompactEvent::read_prefix(&fixed).unwrap() {
		CompactEventRef::Fixed(value) => {
			assert_eq!(value.amount.get(), 9);
			assert!(value.enabled.get());
		}
		_ => panic!("expected fixed variant"),
	}
}

#[test]
fn compact_tagged_union_patches_between_variant_shapes() {
	let mut buf = vec![0u8; CompactEvent::MAX_SIZE];
	let label_patch = CompactEventPatch::Label("hello");
	assert_eq!(label_patch.updated_len(&buf).unwrap(), 1 + 1 + 5);
	assert_eq!(
		CompactEvent::initialize(&mut buf, &label_patch).unwrap(),
		1 + 1 + 5
	);
	assert_eq!(&buf[..7], &[1, 5, b'h', b'e', b'l', b'l', b'o']);

	let empty_patch = CompactEventPatch::Empty;
	assert_eq!(empty_patch.updated_len(&buf).unwrap(), 1);
	assert_eq!(CompactEvent::update(&mut buf, &empty_patch).unwrap(), 1);
	assert_eq!(buf[0], 0);
	assert!(buf[1..7].iter().all(|byte| *byte == 0));
	assert!(matches!(
		CompactEvent::read_prefix(&buf[..1]).unwrap(),
		CompactEventRef::Empty
	));

	let points = [5u16.into(), 7u16.into(), 9u16.into()];
	let points_patch = CompactEventPatch::Points(&points);
	assert_eq!(points_patch.updated_len(&buf).unwrap(), 1 + 2 + 6);
	assert_eq!(
		CompactEvent::update(&mut buf, &points_patch).unwrap(),
		1 + 2 + 6
	);

	match CompactEvent::read_prefix(&buf[..9]).unwrap() {
		CompactEventRef::Points(values) => {
			assert_eq!(values.len(), 3);
			assert_eq!(values[2].get(), 9);
		}
		_ => panic!("expected points variant"),
	}
}

#[test]
fn compact_tagged_union_patches_fixed_payloads() {
	let mut buf = vec![0u8; CompactEvent::MAX_SIZE];

	let mut fixed_buf = vec![0u8; FixedEventPayload::SIZE];
	let fixed = FixedEventPayload::read_exact_mut(&mut fixed_buf).unwrap();
	fixed.amount = 42u64.into();
	fixed.enabled = true.into();

	let fixed_patch = CompactEventPatch::Fixed(fixed);
	assert_eq!(
		fixed_patch.updated_len(&buf).unwrap(),
		1 + FixedEventPayload::SIZE
	);
	assert_eq!(
		CompactEvent::initialize(&mut buf, &fixed_patch).unwrap(),
		1 + FixedEventPayload::SIZE
	);

	match CompactEvent::read_prefix(&buf[..10]).unwrap() {
		CompactEventRef::Fixed(value) => {
			assert_eq!(value.amount.get(), 42);
			assert!(value.enabled.get());
		}
		_ => panic!("expected fixed variant"),
	}
}

#[test]
fn compact_tagged_union_patch_rejects_invalid_values_and_capacity_atomically() {
	let mut buf = vec![0u8; 4];
	let snapshot = buf.clone();

	assert_eq!(
		CompactEvent::update(&mut buf, &CompactEventPatch::Label("too-long!")),
		Err(pinapod::PinaPodError::Overflow)
	);
	assert_eq!(buf, snapshot);

	let too_many_points = [1u16.into(), 2u16.into(), 3u16.into(), 4u16.into()];
	assert_eq!(
		CompactEvent::update(&mut buf, &CompactEventPatch::Points(&too_many_points)),
		Err(pinapod::PinaPodError::Overflow)
	);
	assert_eq!(buf, snapshot);

	assert_eq!(
		CompactEvent::update(&mut buf, &CompactEventPatch::Label("abcd")),
		Err(pinapod::PinaPodError::BufferTooSmall)
	);
	assert_eq!(buf, snapshot);
}

#[test]
fn compact_tagged_union_honors_wide_tags() {
	assert_eq!(
		<WideCompactEvent as pinapod::PinaPodCompact>::HEADER_SIZE,
		2
	);

	let mut buf = vec![0u8; WideCompactEvent::MAX_SIZE];
	let patch = WideCompactEventPatch::Label("hi");
	assert_eq!(
		WideCompactEvent::initialize(&mut buf, &patch).unwrap(),
		2 + 1 + 2
	);

	assert_eq!(&buf[..5], &[44, 1, 2, b'h', b'i']);

	match WideCompactEvent::read_prefix(&buf[..5]).unwrap() {
		WideCompactEventRef::Label(value) => assert_eq!(value, "hi"),
		WideCompactEventRef::Empty => panic!("expected label variant"),
	}

	assert_eq!(
		WideCompactEvent::validate(&[1, 0]),
		Err(pinapod::PinaPodError::InvalidDiscriminant)
	);
}

#[test]
fn compact_wide_tagged_union_patch_rejects_over_capacity_atomically() {
	let mut buf = vec![0u8; WideCompactEvent::MAX_SIZE];
	let seed = WideCompactEventPatch::Label("seed");
	let encoded_len = WideCompactEvent::initialize(&mut buf, &seed).unwrap();
	buf.truncate(encoded_len);
	let snapshot = buf.clone();

	// `String<8>` caps UTF-8 length at 8; nine characters must be rejected
	// without touching the wide-tag representation.
	let over_capacity = "ninechars";
	assert_eq!(over_capacity.len(), 9);
	assert_eq!(
		WideCompactEvent::update(&mut buf, &WideCompactEventPatch::Label(over_capacity)),
		Err(pinapod::PinaPodError::Overflow)
	);
	assert_eq!(buf, snapshot, "a rejected wide-tag patch must not mutate");

	// A fitting patch still commits over the same bytes.
	let new_len = WideCompactEvent::update(&mut buf, &WideCompactEventPatch::Label("ok")).unwrap();

	match WideCompactEvent::read_prefix(&buf[..new_len]).unwrap() {
		WideCompactEventRef::Label(value) => assert_eq!(value, "ok"),
		WideCompactEventRef::Empty => panic!("expected label variant"),
	}
}

#[test]
fn compact_tagged_union_rejects_invalid_tags_and_payloads() {
	assert_eq!(
		CompactEvent::validate(&[9]),
		Err(pinapod::PinaPodError::InvalidDiscriminant)
	);
	assert_eq!(
		CompactEvent::validate(&[1, 9, b'o', b'v', b'e', b'r']),
		Err(pinapod::PinaPodError::InvalidLength)
	);
	assert_eq!(
		CompactEvent::validate(&[2, 4, 0, 1, 0, 2, 0, 3, 0, 4, 0]),
		Err(pinapod::PinaPodError::InvalidLength)
	);
	assert_eq!(
		CompactEvent::validate(&[3, 0, 0, 0]),
		Err(pinapod::PinaPodError::BufferTooSmall)
	);
}

// --- Ref tests ---
#[test]
fn compact_ref_inline_via_deref() {
	let buf = vec![0u8; 100];
	let profile = Profile::read_prefix(&buf).unwrap();
	assert_eq!(profile.level.get(), 0);
	assert!(!profile.active.get());
}

#[test]
fn compact_ref_empty_tails() {
	let buf = vec![0u8; 100];
	let profile = Profile::read_prefix(&buf).unwrap();
	assert_eq!(profile.bio(), "");
	assert_eq!(profile.tags().len(), 0);
}

#[test]
fn compact_ref_bio_with_data() {
	let mut buf = vec![0u8; 100];
	// bio_len is at offset 41 (32+8+1), PFX=1
	buf[41] = 5;
	// bio data at offset 44 (header size)
	buf[44..49].copy_from_slice(b"hello");
	let profile = Profile::read_prefix(&buf).unwrap();
	assert_eq!(profile.bio(), "hello");
}

#[test]
fn compact_ref_tags_with_data() {
	let mut buf = vec![0u8; 200];
	// bio_len = 0 (offset 41)
	// tags_len at offset 42-43, PFX=2
	buf[42] = 1;
	buf[43] = 0; // 1 tag
	// tags data at offset 44 (header) + 0 (bio empty) = 44
	buf[44..76].copy_from_slice(&[0xAA; 32]);
	let profile = Profile::read_prefix(&buf).unwrap();
	assert_eq!(profile.tags().len(), 1);
	assert_eq!(profile.tags()[0], [0xAA; 32]);
}

// --- Validation tests ---
#[test]
fn compact_validate_overlength_bio() {
	let mut buf = vec![0u8; 200];
	buf[41] = 65; // bio_len=65 > max 64
	assert!(Profile::validate(&buf).is_err());
}

#[test]
fn compact_validate_tail_overflow() {
	let mut buf = vec![0u8; 50]; // header(44) + only 6 bytes
	buf[41] = 10; // bio_len=10, needs 44+10=54
	assert!(Profile::validate(&buf).is_err());
}

#[test]
fn compact_struct_rejects_malicious_eight_byte_prefix() {
	let data = u64::MAX.to_le_bytes();

	assert_eq!(
		WidePrefixProfile::validate(&data),
		Err(pinapod::PinaPodError::InvalidLength)
	);
	assert!(matches!(
		WidePrefixProfile::read_prefix(&data),
		Err(pinapod::PinaPodError::InvalidLength)
	));
}

#[test]
fn compact_enum_rejects_malicious_eight_byte_prefix() {
	let mut data = [0xFF; 9];
	data[0] = 1;

	assert_eq!(
		WidePrefixCompactEvent::validate(&data),
		Err(pinapod::PinaPodError::InvalidLength)
	);
	assert!(matches!(
		WidePrefixCompactEvent::read_prefix(&data),
		Err(pinapod::PinaPodError::InvalidLength)
	));
}

#[test]
fn compact_optional_tail_with_eight_byte_prefix_roundtrips() {
	// tag (1) + length prefix (8) + string capacity (8)
	let mut buffer = vec![0u8; 17];
	let patch = WidePrefixOptionalProfilePatch::new().note(Some("hello"));
	let encoded = WidePrefixOptionalProfile::initialize(&mut buffer, &patch).unwrap();
	assert_eq!(encoded, 1 + 8 + 5);

	let view = WidePrefixOptionalProfile::read_prefix(&buffer).unwrap();
	assert_eq!(view.note(), Some("hello"));

	let cleared = WidePrefixOptionalProfilePatch::new().note(None);
	let encoded = WidePrefixOptionalProfile::update(&mut buffer, &cleared).unwrap();
	assert_eq!(encoded, 1);

	let view = WidePrefixOptionalProfile::read_prefix(&buffer).unwrap();
	assert_eq!(view.note(), None);
}

// --- Present-but-empty optional payloads ---
//
// The staged-edit representation distinguishes an edited option from a
// cleared one by pointer: a present payload stages the (possibly null-for-
// empty) `slice::as_ptr()`, while a clear stages `core::ptr::null()`. That
// makes `Some("")` and `Some(&[])` the discriminating cases: their pointers
// are non-null with a zero length, so the commit must keep their tags set and
// their prefixes zero rather than demoting them to absent.

#[test]
fn present_empty_optional_tails_round_trip_through_initialize_and_update() {
	let mut buffer = vec![0u8; <OptionalTailProfile as PinaPodCompact>::MAX_SIZE];
	let patch = OptionalTailProfilePatch::new()
		.nickname(Some(""))
		.replace_tags(Some(&[][..]))
		.note("");
	let encoded = OptionalTailProfile::initialize(&mut buffer, &patch).unwrap();

	let view = OptionalTailProfile::read_prefix(&buffer).unwrap();
	assert_eq!(view.nickname(), Some(""));
	assert_eq!(view.tags(), Some(&[][..]));
	assert_eq!(view.note(), "");
	assert_eq!(encoded, view.encoded_len());

	// Growing over a present-empty value exercises the relocation path with a
	// zero-length old region on the left of the moved tails.
	let grown = OptionalTailProfilePatch::new()
		.nickname(Some("probe"))
		.replace_tags(Some(&[[1u8; 4], [2u8; 4]][..]))
		.note("hi");
	let encoded = OptionalTailProfile::update(&mut buffer, &grown).unwrap();
	let view = OptionalTailProfile::read_prefix(&buffer).unwrap();
	assert_eq!(view.nickname(), Some("probe"));
	assert_eq!(view.tags(), Some(&[[1u8; 4], [2u8; 4]][..]));
	assert_eq!(view.note(), "hi");
	assert_eq!(encoded, view.encoded_len());

	// Shrinking back to present-empty keeps the tags present: an empty value
	// is `Some` with zero length, never an absent payload.
	let shrunk = OptionalTailProfilePatch::new()
		.nickname(Some(""))
		.replace_tags(Some(&[][..]))
		.note("");
	let encoded = OptionalTailProfile::update(&mut buffer, &shrunk).unwrap();
	let view = OptionalTailProfile::read_prefix(&buffer).unwrap();
	assert_eq!(view.nickname(), Some(""));
	assert_eq!(view.tags(), Some(&[][..]));
	assert_eq!(view.note(), "");
	assert_eq!(encoded, view.encoded_len());

	// Clearing is still distinct from present-empty.
	let cleared = OptionalTailProfilePatch::new()
		.nickname(None)
		.replace_tags(None);
	let encoded = OptionalTailProfile::update(&mut buffer, &cleared).unwrap();
	let view = OptionalTailProfile::read_prefix(&buffer).unwrap();
	assert_eq!(view.nickname(), None);
	assert_eq!(view.tags(), None);
	assert_eq!(encoded, view.encoded_len());
}

#[test]
fn present_empty_vector_of_strings_round_trips() {
	let mut buffer = vec![0u8; <StringVectorProfile as PinaPodCompact>::MAX_SIZE];
	let patch = StringVectorProfilePatch::new()
		.replace_names(&[] as &[pinapod::String<8>])
		.note("");
	let encoded = StringVectorProfile::initialize(&mut buffer, &patch).unwrap();

	let view = StringVectorProfile::read_prefix(&buffer).unwrap();
	assert_eq!(view.names().len(), 0);
	assert_eq!(view.note(), "");
	assert_eq!(encoded, view.encoded_len());
}

// --- Patch tests ---
#[test]
fn borrowed_compact_patch_uses_the_patch_trait() {
	fn initialize_with_patch<P>(data: &mut [u8], patch: P) -> Result<usize, pinapod::PinaPodError>
	where
		P: pinapod::PinaPodPatch<Profile>,
	{
		<P as pinapod::PinaPodPatch<Profile>>::initialize(&patch, data)
	}

	let mut buf = vec![0u8; Profile::MAX_SIZE];
	let patch = ProfilePatch::new().bio("borrowed");
	let encoded_len = initialize_with_patch(&mut buf, &patch).unwrap();

	assert_eq!(
		Profile::read_prefix(&buf[..encoded_len]).unwrap().bio(),
		"borrowed"
	);
}

#[test]
fn compact_patch_updates_inline_fields() {
	let mut buf = vec![0u8; 200];
	let patch = ProfilePatch::new().level(42u64).active(true);
	Profile::update(&mut buf, &patch).unwrap();

	let profile = Profile::read_prefix(&buf).unwrap();
	assert_eq!(profile.level.get(), 42);
	assert!(profile.active.get());
}

#[test]
fn compact_patch_sets_bio() {
	let mut buf = vec![0u8; 200];
	let patch = ProfilePatch::new().bio("hello world");
	let new_size = Profile::initialize(&mut buf, &patch).unwrap();
	assert_eq!(new_size, 44 + 11);

	let view = Profile::read_prefix(&buf[..new_size]).unwrap();
	assert_eq!(view.bio(), "hello world");
}

#[test]
fn compact_patch_sets_bio_and_tags() {
	let mut buf = vec![0u8; 200];
	let first_tag = [0xAA; 32];
	let second_tag = [0xBB; 32];

	let tags = [first_tag, second_tag];
	let patch = ProfilePatch::new().bio("test").replace_tags(&tags);
	let new_size = Profile::initialize(&mut buf, &patch).unwrap();
	assert_eq!(new_size, 44 + 4 + 64);

	let view = Profile::read_prefix(&buf[..new_size]).unwrap();
	assert_eq!(view.bio(), "test");
	assert_eq!(view.tags().len(), 2);
	assert_eq!(view.tags()[0], [0xAA; 32]);
	assert_eq!(view.tags()[1], [0xBB; 32]);
}

#[test]
fn compact_patch_reports_updated_len() {
	let buf = vec![0u8; 200];
	assert_eq!(ProfilePatch::new().updated_len(&buf).unwrap(), 44);
	assert_eq!(
		ProfilePatch::new().bio("hello").updated_len(&buf).unwrap(),
		44 + 5
	);
}

#[test]
fn compact_patch_overwrite_shorter() {
	let mut buf = vec![0u8; 200];
	Profile::initialize(&mut buf, &ProfilePatch::new().bio("hello world")).unwrap();
	let new_size = Profile::update(&mut buf, &ProfilePatch::new().bio("hi")).unwrap();
	assert_eq!(new_size, 44 + 2);

	let view = Profile::read_prefix(&buf[..46]).unwrap();
	assert_eq!(view.bio(), "hi");
	assert!(buf[46..55].iter().all(|byte| *byte == 0));
}

#[test]
fn compact_patch_overflow_rejected_atomically() {
	let mut buf = vec![0u8; 200];
	let snapshot = buf.clone();
	let long = "x".repeat(65);
	let patch = ProfilePatch::new().bio(&long);

	assert_eq!(
		Profile::update(&mut buf, &patch),
		Err(pinapod::PinaPodError::Overflow)
	);
	assert_eq!(buf, snapshot);
}

#[test]
fn compact_patch_rejects_an_invalid_buffer_before_unchecked_writing() {
	let mut buf = vec![0u8; Profile::MAX_SIZE];
	Profile::initialize(&mut buf, &ProfilePatch::new().bio("before")).unwrap();
	buf[40] = 2;
	let snapshot = buf.clone();

	assert_eq!(
		Profile::update(&mut buf, &ProfilePatch::new().bio("after")),
		Err(pinapod::PinaPodError::InvalidBool)
	);
	assert_eq!(buf, snapshot);
}

// --- Commit-entry layout validation ---
#[test]
fn validate_layout_rejects_a_prefix_above_its_capacity() {
	// `Profile`'s header is authority(32) + level(8) + active(1) + bio_len(1) +
	// tags_len(2), so byte 41 is `bio_len`. `String<64>` caps the prefix at 64.
	let mut buf = vec![0u8; Profile::MAX_SIZE];
	Profile::initialize(&mut buf, &ProfilePatch::new().bio("hi")).unwrap();
	buf[41] = 65;

	assert_eq!(
		Profile::validate_layout(&buf),
		Err(pinapod::PinaPodError::InvalidLength),
		"a prefix above the field capacity is not a readable layout"
	);
	assert_eq!(
		Profile::validate(&buf),
		Err(pinapod::PinaPodError::InvalidLength),
		"the full walk rejects it for the same reason"
	);
}

#[test]
fn validate_layout_rejects_a_buffer_shorter_than_the_header() {
	// `validate_storage_len` runs first, so a short buffer is rejected before
	// the header cast. `Profile::MIN_SIZE` is its header size.
	let short = vec![0u8; <Profile as pinapod::PinaPodCompact>::HEADER_SIZE - 1];

	assert_eq!(
		Profile::validate_layout(&short),
		Err(pinapod::PinaPodError::InvalidLength)
	);
	assert!(Profile::validate(&short).is_err());
}

#[test]
fn validate_layout_rejects_a_tail_end_past_the_buffer() {
	// A prefix that is within its capacity but claims more bytes than the
	// allocation holds. This is the hazard a relocation must never trust.
	let mut buf = vec![0u8; 50]; // header(44) + 6 bytes of tail
	buf[41] = 10; // bio_len = 10 needs 44 + 10 = 54

	assert_eq!(
		Profile::validate_layout(&buf),
		Err(pinapod::PinaPodError::BufferTooSmall)
	);
	assert!(Profile::validate(&buf).is_err());
}

#[test]
fn validate_layout_accepts_a_semantically_invalid_but_readable_layout() {
	// The documented refinement: a layout-valid buffer whose *content* is
	// semantically invalid is no longer rejected at the relocation boundary,
	// because relocation never interprets those bytes. It is still rejected at
	// every value-exposing boundary.
	let mut buf = vec![0u8; Profile::MAX_SIZE];
	let encoded = Profile::initialize(&mut buf, &ProfilePatch::new().bio("hi")).unwrap();

	// Overwrite the active `bio` bytes with non-UTF-8 while leaving the
	// prefixes and the total length untouched.
	let header = <Profile as pinapod::PinaPodCompact>::HEADER_SIZE;
	buf[header] = 0xFF;
	buf[header + 1] = 0xFE;
	let corrupted = buf[..encoded].to_vec();

	assert_eq!(
		Profile::validate_layout(&corrupted),
		Ok(()),
		"the layout is intact: the prefix still decodes and the tail is in bounds"
	);
	assert_eq!(
		Profile::validate(&corrupted),
		Err(pinapod::PinaPodError::InvalidUtf8),
		"the full walk rejects the same bytes for their content"
	);
	assert_eq!(
		Profile::read_prefix(&corrupted).err(),
		Some(pinapod::PinaPodError::InvalidUtf8),
		"so a reader cannot observe the invalid value"
	);

	// The checks above are read-only, so the corrupted bytes are exactly what
	// the caller handed in — nothing here rewrote the buffer.
	assert_eq!(buf[..encoded], corrupted[..]);
}

#[test]
fn validate_layout_matches_the_layout_half_of_validate_on_valid_bytes() {
	// On a valid representation both depths agree, so callers that switch to
	// the layout check keep the same answer for the case that matters.
	let mut buf = vec![0u8; Profile::MAX_SIZE];
	let encoded = Profile::initialize(
		&mut buf,
		&ProfilePatch::new()
			.bio("hello")
			.replace_tags(&[[0x11u8; 32], [0x22u8; 32]]),
	)
	.unwrap();

	assert_eq!(Profile::validate_layout(&buf[..encoded]), Ok(()));
	assert_eq!(Profile::validate(&buf[..encoded]), Ok(()));
}

#[test]
fn validate_layout_rejects_a_corrupt_tag_in_an_optional_tail() {
	// An option tag that is neither 0 nor 1 decides which bounds apply, so the
	// layout walk must read it and reject it. `OptionalTailProfile` starts with
	// a 1-byte tag header.
	let mut buf = vec![0u8; OptionalTailProfile::MAX_SIZE];
	OptionalTailProfile::initialize(&mut buf, &OptionalTailProfilePatch::new().note("hi")).unwrap();
	buf[0] = 7;

	assert_eq!(
		OptionalTailProfile::validate_layout(&buf),
		Err(pinapod::PinaPodError::InvalidTag)
	);
	assert_eq!(
		OptionalTailProfile::validate(&buf),
		Err(pinapod::PinaPodError::InvalidTag)
	);
}

#[test]
fn compact_enum_validate_layout_rejects_bounds_it_must_keep() {
	// The compact-enum derive gets the same split. `WidePrefixCompactEvent`
	// tags with one byte and stores `PodVec<u64, 4, 8>`, so an eight-byte
	// count above the variant capacity is a layout failure.
	let mut data = vec![0u8; 64];
	data[0] = 1; // the `Values` variant tag

	for (i, byte) in 5u64.to_le_bytes().iter().enumerate() {
		data[1 + i] = *byte;
	}

	assert_eq!(
		WidePrefixCompactEvent::validate_layout(&data),
		Err(pinapod::PinaPodError::InvalidLength),
		"a count above the variant capacity fails the layout walk"
	);
	assert_eq!(
		WidePrefixCompactEvent::validate(&data),
		Err(pinapod::PinaPodError::InvalidLength)
	);
}

#[test]
fn compact_enum_validate_layout_rejects_an_unknown_discriminant() {
	// The tag selects which bounds apply, so the layout walk must read it.
	let data = [0xFFu8; 8];

	assert_eq!(
		WidePrefixCompactEvent::validate_layout(&data),
		Err(pinapod::PinaPodError::InvalidDiscriminant)
	);
}

#[test]
fn compact_enum_validate_layout_accepts_a_readable_but_invalid_payload() {
	// A string variant with non-UTF-8 bytes: the layout is readable, the value
	// is not. `WideCompactEvent` uses a two-byte tag because its `Label`
	// discriminant is 300, and its allocation must stay within `MAX_SIZE`.
	let mut data = vec![0u8; WideCompactEvent::MAX_SIZE];
	data[0..2].copy_from_slice(&300u16.to_le_bytes()); // the `Label` tag
	data[2] = 1; // one-byte string prefix
	data[3] = 0xFF; // a byte that is not valid UTF-8

	assert_eq!(
		WideCompactEvent::validate_layout(&data),
		Ok(()),
		"the prefix decodes and the payload is in bounds, so the layout is readable"
	);
	assert_eq!(
		WideCompactEvent::validate(&data),
		Err(pinapod::PinaPodError::InvalidUtf8),
		"the full walk rejects the same bytes for their content"
	);
	assert_eq!(
		WideCompactEvent::read_prefix(&data).err(),
		Some(pinapod::PinaPodError::InvalidUtf8)
	);
}

#[test]
fn compact_initialize_zeroes_the_destination_after_an_error() {
	let mut buf = vec![0xFF; Profile::MAX_SIZE];
	let long = "x".repeat(65);
	let patch = ProfilePatch::new().bio(&long);

	assert_eq!(
		Profile::initialize(&mut buf, &patch),
		Err(pinapod::PinaPodError::Overflow)
	);
	assert!(buf.iter().all(|byte| *byte == 0));
}

#[test]
fn compact_initialize_writes_inline_enums_before_commit_validates() {
	// `Tier` has no zero discriminant, so the zeroed destination header this
	// initialize starts from is invalid until the patch's inline value is
	// written. The inline writes must land before the commit-time
	// revalidation inspects the header.
	let mut buf = vec![0u8; TieredProfile::MAX_SIZE];
	let patch = TieredProfilePatch::new().tier(Tier::Silver).label("ok");

	let encoded_len = TieredProfile::initialize(&mut buf, &patch).unwrap_or_else(|error| {
		panic!("initializing a one-based inline enum must not report {error:?}")
	});
	assert_eq!(
		encoded_len,
		<TieredProfile as pinapod::PinaPodCompact>::HEADER_SIZE + 2
	);

	let view = TieredProfile::read_prefix(&buf).unwrap();
	assert!(view.tier.is(Tier::Silver));
	assert_eq!(view.label(), "ok");
}

#[test]
fn compact_initialize_over_an_existing_valid_account_rewrites_every_byte() {
	let mut buf = vec![0u8; Profile::MAX_SIZE];
	let first = ProfilePatch::new()
		.level(7u64)
		.bio("previous contents")
		.replace_tags(&[[0x11u8; 32], [0x22u8; 32]]);
	let first_len = Profile::initialize(&mut buf, &first).unwrap();
	assert_eq!(first_len, 44 + "previous contents".len() + 64);

	// Reinitializing an account that already holds a valid, longer
	// representation must produce exactly the new value and zero the vacated
	// suffix, so no byte of the previous value survives.
	let second = ProfilePatch::new().level(9u64).bio("new");
	let second_len = Profile::initialize(&mut buf, &second).unwrap();
	assert_eq!(second_len, 44 + 3);

	let view = Profile::read_prefix(&buf).unwrap();
	assert_eq!(view.level.get(), 9);
	assert_eq!(view.bio(), "new");
	assert_eq!(view.tags().len(), 0);
	assert!(
		buf[second_len..].iter().all(|byte| *byte == 0),
		"the vacated suffix of the previous value must be zeroed"
	);
}

#[test]
fn compact_empty_patch_preserves_unedited_fields() {
	let mut buf = vec![0u8; 200];
	Profile::initialize(&mut buf, &ProfilePatch::new().bio("hello")).unwrap();
	let new_size = Profile::update(&mut buf, &ProfilePatch::new()).unwrap();
	assert_eq!(new_size, 44 + 5);

	let view = Profile::read_prefix(&buf[..49]).unwrap();
	assert_eq!(view.bio(), "hello");
}

#[test]
fn compact_commit_fails_closed_on_a_corrupt_prefix_at_entry() {
	// The commit-entry check exists because a writer can be built over bytes
	// nothing validated: the generated `Mut` and `Patch` paths construct their
	// writer through `new_unchecked_with_len`, so the buffer's layout is the caller's to
	// establish. A prefix that decodes past the buffer must therefore fail
	// before any relocation arithmetic runs, rather than relocating tails over
	// bytes that were never checked.
	//
	// `Mut` is deliberately not exported, so the reachable behavioral proxy is
	// the layout check the commit entry calls. `validate_layout` is that exact
	// function, and this is the buffer commit would receive.
	let mut buf = vec![0u8; Profile::MAX_SIZE];
	Profile::initialize(&mut buf, &ProfilePatch::new().bio("ok")).unwrap();
	buf[41] = 0xFF; // bio_len = 255 > String<64> and past the allocation
	let snapshot = buf.clone();

	assert_eq!(
		Profile::validate_layout(&buf),
		Err(pinapod::PinaPodError::InvalidLength),
		"a prefix above its capacity must fail the layout check at commit entry"
	);

	// The `update` path reaches the same buffer through its preflight walk,
	// which is the semantic boundary and rejects it before a writer exists.
	assert_eq!(
		Profile::update(&mut buf, &ProfilePatch::new().bio("next")),
		Err(pinapod::PinaPodError::InvalidLength)
	);
	assert_eq!(
		buf, snapshot,
		"a rejected update must not have relocated or rewritten anything"
	);

	// `initialize` zeroes its destination before configuring it, so a corrupt
	// prefix cannot survive into commit entry on that path; the vacated bytes
	// are removed rather than trusted.
	assert_eq!(
		Profile::initialize(&mut buf, &ProfilePatch::new().bio("next")),
		Ok(44 + 4)
	);
	assert_eq!(Profile::read_prefix(&buf[..48]).unwrap().bio(), "next");
}

#[test]
fn compact_patch_bio_shift_preserves_tags() {
	let mut buf = vec![0u8; 300];
	let tag = [0xCC; 32];

	let tags = [tag];
	let initial = ProfilePatch::new()
		.bio("long bio text here!")
		.replace_tags(&tags);
	Profile::initialize(&mut buf, &initial).unwrap();

	// Now shorten bio. Tags must move but preserve content.
	{
		let patch = ProfilePatch::new().bio("hi");
		let new_size = Profile::update(&mut buf, &patch).unwrap();

		let view = Profile::read_prefix(&buf[..new_size]).unwrap();
		assert_eq!(view.bio(), "hi");
		assert_eq!(view.tags().len(), 1);
		assert_eq!(view.tags()[0], [0xCC; 32]);
	}
}

#[allow(dead_code)]
#[derive(pinapod::PinaPod)]
#[pinapod(compact)]
struct HelperNameCollision {
	pub preflight_lens: u64,
	pub validate_with_len: pinapod::String<16>,
}

#[test]
fn compact_field_names_do_not_collide_with_internal_helpers() {
	let mut buf = vec![0u8; HelperNameCollision::MAX_SIZE];
	let len = HelperNameCollision::initialize(
		&mut buf,
		&HelperNameCollisionPatch::new()
			.preflight_lens(42)
			.validate_with_len("ok"),
	)
	.unwrap();
	let view = HelperNameCollision::read_prefix(&buf[..len]).unwrap();
	assert_eq!(view.preflight_lens.get(), 42);
	assert_eq!(view.validate_with_len(), "ok");

	let next_len = HelperNameCollision::update(
		&mut buf,
		&HelperNameCollisionPatch::new()
			.preflight_lens(99)
			.validate_with_len("updated"),
	)
	.unwrap();
	let updated = HelperNameCollision::read_prefix(&buf[..next_len]).unwrap();
	assert_eq!(updated.preflight_lens.get(), 99);
	assert_eq!(updated.validate_with_len(), "updated");
}

#[allow(dead_code)]
#[derive(pinapod::PinaPod)]
#[pinapod(compact)]
struct CompactSkipPatchTails {
	pub active: bool,
	#[pinapod(skip_patch)]
	pub fixed_label: pinapod::String<16>,
	#[pinapod(skip_patch)]
	pub hidden_items: Option<pinapod::Vec<u32, 4>>,
	pub note: Option<pinapod::String<16>>,
	pub values: pinapod::Vec<u32, 4>,
}

#[test]
fn compact_direct_initialize_handles_skip_patch_tails_and_header_validation() {
	let vals = [
		pinapod::pod::PodU32::from(10),
		pinapod::pod::PodU32::from(20),
	];
	let patch = CompactSkipPatchTailsPatch::new()
		.active(true)
		.note(Some("hi"))
		.replace_values(&vals);

	let mut buf = vec![0xAAu8; CompactSkipPatchTails::MAX_SIZE];
	let len = CompactSkipPatchTails::initialize(&mut buf, &patch).unwrap();
	let view = CompactSkipPatchTails::read_prefix(&buf[..len]).unwrap();
	assert!(view.active.get());
	assert_eq!(view.fixed_label(), "");
	assert_eq!(view.hidden_items(), None);
	assert_eq!(view.note(), Some("hi"));
	assert_eq!(view.values(), &vals);

	// Adversarial dirty buffer with invalid inline bool (0x7F) on `initialize_zeroed`
	// when `active` is left unset MUST fail header validation and zero the buffer.
	let mut dirty = vec![0x7Fu8; CompactSkipPatchTails::MAX_SIZE];
	let unset_patch = CompactSkipPatchTailsPatch::new().note(None);
	assert_eq!(
		unset_patch.initialize_zeroed(&mut dirty),
		Err(pinapod::PinaPodError::InvalidBool)
	);
	assert!(dirty.iter().all(|&byte| byte == 0));

	// Once zeroed, `initialize_zeroed` with unset tails succeeds and leaves them empty/absent.
	let empty_len = unset_patch.initialize_zeroed(&mut dirty).unwrap();
	assert_eq!(empty_len, CompactSkipPatchTails::HEADER_SIZE);
	let empty_view = CompactSkipPatchTails::read_prefix(&dirty[..empty_len]).unwrap();
	assert!(!empty_view.active.get());
	assert_eq!(empty_view.fixed_label(), "");
	assert_eq!(empty_view.hidden_items(), None);
	assert_eq!(empty_view.note(), None);
	assert_eq!(empty_view.values(), [] as [pinapod::pod::PodU32; 0]);
}

#[allow(dead_code)]
#[derive(pinapod::PinaPod)]
#[pinapod(compact)]
struct CompactTrailingSkipPatch {
	pub head: pinapod::String<16>,
	pub opt_vals: Option<pinapod::Vec<u32, 4>>,
	#[pinapod(skip_patch)]
	pub pinned_tail: pinapod::String<16>,
}

#[allow(dead_code)]
#[derive(pinapod::PinaPod)]
#[pinapod(compact)]
struct CompactHeaderOnlyUpdate {
	pub seq: u64,
	pub active: bool,
}

mod const_cursor_collision {
	#![allow(dead_code, non_upper_case_globals)]

	#[derive(pinapod::PinaPod)]
	#[pinapod(compact)]
	pub struct HeaderOnlyConstCursorCollision<const __write_offset: usize> {
		pub seq: u64,
	}

	#[derive(pinapod::PinaPod)]
	#[pinapod(compact)]
	pub struct TailConstCursorCollision<const __pinapod_write_offset: usize> {
		pub label: pinapod::String<__pinapod_write_offset>,
	}
}

#[test]
fn compact_fused_update_shifts_skip_patch_and_handles_tail_free_schemas() {
	// Populate a trailing `skip_patch` tail by hand in valid wire format so
	// both forward and backward relocation of a `skip_patch` tail are tested.
	let mut buf = vec![0u8; CompactTrailingSkipPatch::MAX_SIZE];
	let init_len = CompactTrailingSkipPatch::initialize(
		&mut buf,
		&CompactTrailingSkipPatchPatch::new()
			.head("ab")
			.replace_opt_vals(Some(&[pinapod::pod::PodU32::from(7)])),
	)
	.unwrap();
	// Header layout: __head_len (1B), __opt_vals_tag (1B), __pinned_tail_len (1B).
	buf[2] = 4;
	buf[init_len..init_len + 4].copy_from_slice(b"KEEP");
	let view = CompactTrailingSkipPatch::read_prefix(&buf).unwrap();
	assert_eq!(view.head(), "ab");
	assert_eq!(view.opt_vals(), Some(&[pinapod::pod::PodU32::from(7)][..]));
	assert_eq!(view.pinned_tail(), "KEEP");

	// Grow `head` -> `pinned_tail` shifts forward (`new_off > old_off`).
	let grown = CompactTrailingSkipPatchPatch::new()
		.head("longer_head")
		.try_update_or_len(&mut buf)
		.unwrap()
		.unwrap();
	let after_grow = CompactTrailingSkipPatch::read_prefix(&buf[..grown]).unwrap();
	assert_eq!(after_grow.head(), "longer_head");
	assert_eq!(
		after_grow.opt_vals(),
		Some(&[pinapod::pod::PodU32::from(7)][..])
	);
	assert_eq!(after_grow.pinned_tail(), "KEEP");

	// Shrink `head` and clear `opt_vals` -> `pinned_tail` shifts backward (`new_off < old_off`)
	// and vacated tail bytes are zeroed.
	let shrunk = CompactTrailingSkipPatchPatch::new()
		.head("x")
		.replace_opt_vals(None)
		.try_update_or_len(&mut buf)
		.unwrap()
		.unwrap();
	let after_shrink = CompactTrailingSkipPatch::read_prefix(&buf[..shrunk]).unwrap();
	assert_eq!(after_shrink.head(), "x");
	assert_eq!(after_shrink.opt_vals(), None);
	assert_eq!(after_shrink.pinned_tail(), "KEEP");
	assert!(buf[shrunk..grown].iter().all(|&byte| byte == 0));

	// Buffer-too-small preflight returns `Ok(Err(required_len))` without mutation.
	let mut tight = buf[..shrunk].to_vec();
	let snapshot = tight.clone();
	let need = CompactTrailingSkipPatchPatch::new()
		.head("0123456789abcdef")
		.try_update_or_len(&mut tight)
		.unwrap();
	assert_eq!(need, Err(CompactTrailingSkipPatch::HEADER_SIZE + 16 + 4));
	assert_eq!(tight, snapshot);

	// Tail-free compact struct update round-trip.
	let mut hdr_buf = vec![0u8; CompactHeaderOnlyUpdate::MAX_SIZE];
	let hdr_len = CompactHeaderOnlyUpdate::initialize(
		&mut hdr_buf,
		&CompactHeaderOnlyUpdatePatch::new().seq(1).active(false),
	)
	.unwrap();
	assert_eq!(hdr_len, CompactHeaderOnlyUpdate::HEADER_SIZE);
	let updated_len = CompactHeaderOnlyUpdate::update(
		&mut hdr_buf,
		&CompactHeaderOnlyUpdatePatch::new().seq(99).active(true),
	)
	.unwrap();
	assert_eq!(updated_len, CompactHeaderOnlyUpdate::HEADER_SIZE);
	let hdr_view = CompactHeaderOnlyUpdate::read_prefix(&hdr_buf).unwrap();
	assert_eq!(hdr_view.seq.get(), 99);
	assert!(hdr_view.active.get());

	// Const generic names matching historical/default cursor identifiers must compile and initialize.
	let mut h_buf = [0u8; 8];
	let h_len = const_cursor_collision::HeaderOnlyConstCursorCollision::<8>::initialize(
		&mut h_buf,
		&const_cursor_collision::HeaderOnlyConstCursorCollisionPatch::<8>::new().seq(42),
	)
	.unwrap();
	assert_eq!(h_len, 8);
	assert_eq!(
		const_cursor_collision::HeaderOnlyConstCursorCollision::<8>::read_prefix(&h_buf)
			.unwrap()
			.seq
			.get(),
		42
	);

	let mut t_buf = vec![0u8; const_cursor_collision::TailConstCursorCollision::<8>::MAX_SIZE];
	let t_len = const_cursor_collision::TailConstCursorCollision::<8>::initialize(
		&mut t_buf,
		&const_cursor_collision::TailConstCursorCollisionPatch::<8>::new().label("hello"),
	)
	.unwrap();
	assert_eq!(
		t_len,
		const_cursor_collision::TailConstCursorCollision::<8>::HEADER_SIZE + 5
	);
	assert_eq!(
		const_cursor_collision::TailConstCursorCollision::<8>::read_prefix(&t_buf[..t_len])
			.unwrap()
			.label(),
		"hello"
	);
}

struct EvenOnlyFixed;

impl pinapod::PinaPod for EvenOnlyFixed {}

#[allow(unsafe_code)]
unsafe impl pinapod::PinaPodFixed for EvenOnlyFixed {
	type Zc = u8;

	fn validate_prefix(data: &[u8]) -> Result<(), pinapod::PinaPodError> {
		if data.is_empty() || (data[0] & 1) != 0 {
			return Err(pinapod::PinaPodError::InvalidLength);
		}
		Ok(())
	}
}

#[allow(dead_code)]
#[derive(pinapod::PinaPod)]
#[pinapod(compact)]
#[repr(u8)]
enum EvenPayloadEnum {
	Empty = 0,
	Even(EvenOnlyFixed) = 1,
}

#[test]
fn compact_enum_initialize_and_update_honor_custom_fixed_validate_prefix() {
	let mut buf = [0u8; EvenPayloadEnum::MAX_SIZE];
	let odd = 1u8;
	assert_eq!(
		EvenPayloadEnumPatch::Even(&odd).initialize_zeroed(&mut buf),
		Err(pinapod::PinaPodError::InvalidLength)
	);
	assert_eq!(buf, [0u8; EvenPayloadEnum::MAX_SIZE]);

	let even = 2u8;
	let len = EvenPayloadEnumPatch::Even(&even)
		.initialize_zeroed(&mut buf)
		.unwrap();
	assert_eq!(len, 2);
	match EvenPayloadEnum::read_prefix(&buf[..len]).unwrap() {
		EvenPayloadEnumRef::Even(val) => assert_eq!(*val, 2),
		EvenPayloadEnumRef::Empty => panic!("expected Even variant"),
	}

	assert_eq!(
		EvenPayloadEnum::update(&mut buf, &EvenPayloadEnumPatch::Even(&odd)),
		Err(pinapod::PinaPodError::InvalidLength)
	);
	match EvenPayloadEnum::read_prefix(&buf[..len]).unwrap() {
		EvenPayloadEnumRef::Even(val) => assert_eq!(*val, 2),
		EvenPayloadEnumRef::Empty => panic!("expected original Even variant preserved"),
	}
}
