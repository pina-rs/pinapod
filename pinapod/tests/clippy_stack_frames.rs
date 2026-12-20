//! Verifies `#[derive(PinaPod)]` passes host Clippy under a strict
//! `stack-size-threshold = 768` and `[lints.clippy] large_stack_frames = "deny"`
//! without silencing user-written functions or triggering `unexpected_cfgs`.

#![cfg(not(miri))]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct TempCrate {
	path: PathBuf,
}

impl TempCrate {
	fn new(prefix: &str) -> Self {
		let timestamp = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map_or(0, |duration| duration.as_nanos());
		let path = std::env::temp_dir().join(format!(
			"pinapod_clippy_stack_frames_{prefix}_{}_{}",
			std::process::id(),
			timestamp
		));
		fs::create_dir_all(path.join("src"))
			.unwrap_or_else(|error| panic!("failed to create temp crate dir: {error}"));
		Self { path }
	}
}

impl Drop for TempCrate {
	fn drop(&mut self) {
		let _ = fs::remove_dir_all(&self.path);
	}
}

const CLEAN_LIB_RS: &str = r#"#![no_std]
#![allow(clippy::inline_always, dead_code)]

use pinapod::PinaPod;

#[derive(PinaPod)]
pub struct MultiFieldFixed {
	discriminator: [u8; 1],
	version: [u8; 1],
	pub authority: [u8; 32],
	pub balance: u64,
	pub total_deposits: u64,
	pub bump: u8,
}

#[derive(PinaPod)]
pub struct WideFixed {
	pub authority: [u8; 32],
	pub payload: [u8; 800],
}

#[derive(PinaPod, Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ManyVariantFixedEnum {
	V0 = 0,
	V1 = 1,
	V2 = 2,
	V3 = 3,
	V4 = 4,
	V5 = 5,
	V6 = 6,
	V7 = 7,
	V8 = 8,
	V9 = 9,
	V10 = 10,
	V11 = 11,
	V12 = 12,
	V13 = 13,
	V14 = 14,
	V15 = 15,
}

#[derive(PinaPod)]
#[pinapod(compact)]
pub struct CompactProfile {
	#[pinapod(skip_accessor, skip_patch)]
	discriminator: [u8; 1],
	pub owner: [u8; 32],
	pub bump: u8,
	pub display_name: pinapod::String<64>,
	pub delegates: pinapod::Vec<[u8; 32], 8>,
}

#[derive(PinaPod)]
#[pinapod(compact, codec = "table")]
pub struct TableCompactProfile {
	#[pinapod(skip_accessor, skip_patch)]
	discriminator: [u8; 1],
	pub owner: [u8; 32],
	pub bump: u8,
	pub display_name: pinapod::String<64>,
	pub delegates: pinapod::Vec<[u8; 32], 8>,
}

#[derive(PinaPod)]
#[pinapod(compact)]
#[repr(u8)]
pub enum CompactMessage {
	Empty = 0,
	Text(pinapod::String<64>) = 1,
	Members(pinapod::Vec<[u8; 32], 8>) = 2,
	Record(MultiFieldFixed) = 3,
}

pub fn small_user_fn(input: u64) -> u64 {
	input.wrapping_add(1)
}
"#;

const USER_OVERSIZED_FN: &str = r"
pub fn oversized_user_fn() -> u8 {
	let buf = [1_u8; 900];
	buf[0]
}
";

#[test]
fn derive_passes_host_clippy_large_stack_frames_while_user_code_is_still_checked() {
	let clippy_available = Command::new(env!("CARGO"))
		.args(["clippy", "--version"])
		.output()
		.is_ok_and(|output| output.status.success());
	if !clippy_available {
		return;
	}

	let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
	let workspace_root = manifest_dir
		.parent()
		.unwrap_or_else(|| panic!("pinapod manifest dir must have workspace parent"));
	let target_dir = workspace_root.join("target/clippy-stack-frames-test");

	let temp = TempCrate::new("derive");
	let pinapod_path = manifest_dir.to_string_lossy().replace('\\', "/");
	let cargo_toml = format!(
		r#"[package]
name = "pinapod_clippy_stack_frames_fixture"
version = "0.1.0"
edition = "2024"

[dependencies]
pinapod = {{ path = "{pinapod_path}", default-features = false }}

[lints.clippy]
large_stack_frames = "deny"
"#
	);
	fs::write(temp.path.join("Cargo.toml"), cargo_toml)
		.unwrap_or_else(|error| panic!("failed to write fixture Cargo.toml: {error}"));
	fs::copy(
		workspace_root.join("Cargo.lock"),
		temp.path.join("Cargo.lock"),
	)
	.unwrap_or_else(|error| panic!("failed to copy workspace Cargo.lock: {error}"));
	fs::write(
		temp.path.join("clippy.toml"),
		"stack-size-threshold = 768\n",
	)
	.unwrap_or_else(|error| panic!("failed to write fixture clippy.toml: {error}"));
	fs::write(temp.path.join("src/lib.rs"), CLEAN_LIB_RS)
		.unwrap_or_else(|error| panic!("failed to write fixture src/lib.rs: {error}"));

	let clean_output = Command::new(env!("CARGO"))
		.args([
			"clippy",
			"--offline",
			"--all-targets",
			"--",
			"-D",
			"warnings",
		])
		.current_dir(&temp.path)
		.env("CARGO_TARGET_DIR", &target_dir)
		.env_remove("RUSTFLAGS")
		.env_remove("CARGO_ENCODED_RUSTFLAGS")
		.env_remove("LLVM_PROFILE_FILE")
		.output()
		.unwrap_or_else(|error| panic!("failed to invoke cargo clippy: {error}"));
	assert!(
		clean_output.status.success(),
		"expected PinaPod-derived fixed/compact structs and enums to pass clippy under \
		 stack-size-threshold = 768 without crate-level allows\nstdout:\n{}\nstderr:\n{}",
		String::from_utf8_lossy(&clean_output.stdout),
		String::from_utf8_lossy(&clean_output.stderr),
	);

	// Append an oversized user function and prove the lint still catches it.
	let dirty_lib = format!("{CLEAN_LIB_RS}{USER_OVERSIZED_FN}");
	fs::write(temp.path.join("src/lib.rs"), dirty_lib)
		.unwrap_or_else(|error| panic!("failed to update fixture src/lib.rs: {error}"));

	let dirty_output = Command::new(env!("CARGO"))
		.args([
			"clippy",
			"--offline",
			"--all-targets",
			"--",
			"-D",
			"warnings",
		])
		.current_dir(&temp.path)
		.env("CARGO_TARGET_DIR", &target_dir)
		.env_remove("RUSTFLAGS")
		.env_remove("CARGO_ENCODED_RUSTFLAGS")
		.env_remove("LLVM_PROFILE_FILE")
		.output()
		.unwrap_or_else(|error| panic!("failed to invoke cargo clippy on dirty fixture: {error}"));
	assert!(
		!dirty_output.status.success(),
		"expected oversized user function to still be rejected by clippy::large_stack_frames"
	);
	let dirty_stderr = String::from_utf8_lossy(&dirty_output.stderr);
	assert!(
		dirty_stderr.contains("oversized_user_fn") && dirty_stderr.contains("large_stack_frames"),
		"expected clippy::large_stack_frames diagnostic naming oversized_user_fn, \
		 got:\n{dirty_stderr}"
	);
}
