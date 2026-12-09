# Benchmarks

PinaPod tracks performance with two complementary harnesses:

1. **Instruction-count regression gate (`pinapod/benches/iai_hot_paths.rs`)**: deterministic retired-instruction (`Ir`) counts under Valgrind Callgrind via `iai-callgrind`, gating every pull request.
2. **Throughput and safety-overhead comparison (`pinapod/benches/api_comparison.rs`)**: Criterion wall-clock benchmarks comparing PinaPod against an unchecked `bytemuck` cast floor and reference wire-identical baselines.

## Workloads

The shared fixtures under `pinapod/benches/common/` assert byte-for-byte wire equality before timing begins:

| Workload         |      Wire bytes | What is measured                                                                                                              |
| ---------------- | --------------: | ----------------------------------------------------------------------------------------------------------------------------- |
| Fixed            |              45 | Parse, validation-only, read four fields, mutate a valid value, and safe initialization                                       |
| Compact small    |              36 | Parse, validation-only, access a 5-byte string and two `u64` values, and atomic patch update                                  |
| Compact maximum  |             207 | Parse, validation-only, access a 64-byte string and 16 `u64` values, and grow-to-max patch update                             |
| Many-tail fields |             145 | Parse, full 6-field sweep, and last-field-only read on a 6-tail compact schema                                                |
| Large tails      | 8 KiB – 256 KiB | Parse, validation-only, first/last element read, and half-to-full growth on 1,024 / 8,192 / 32,768-element `u64` tails        |
| Unchecked floor  |              45 | Alignment-1 `bytemuck` cast over the same fixed bytes without validation, isolating the exact cost of PinaPod's safety checks |

Fixed, small, and max benchmarks run on stack buffers with zero heap allocation in the hot path (the `large_grow_to_full_update` iai benchmark is an exception: its measured function allocates a `Vec` for the 8 KiB–256 KiB seed buffer, so its count includes that allocation). Fixed write and initialization workloads derive their inputs from black-boxed runtime fixture bytes so LLVM cannot constant-fold away the stores.

## Deliberate security costs

Several byte writes are load-bearing for soundness and privacy and must never be optimized away:

- Shortening a string, vector, or compact tail zeroes vacated bytes.
- Clearing a `PodOption` zeroes its payload.
- Fixed and compact `initialize` zero destination storage before configuration and on configuration or validation failure once the buffer passes the length check (a length mismatch returns an error without modifying the supplied bytes).
- Compact `update` validates inputs and storage before mutating, runs layout validation at commit entry, and zeroes any vacated suffix.

Stale-capacity disclosure is part of the threat model in [`SECURITY.md`](https://github.com/pina-rs/pinapod/blob/main/SECURITY.md); removing a zero-fill is a security regression, not an optimization.

## Reference Criterion measurements

Measured on an aarch64 Apple Silicon host (single Criterion 0.8.2 process, 100 samples, 3s warmup, 5s measurement; 95% median confidence intervals):

| Workload                      |        PinaPod | Reference ZeroPod (`78e6e5f`) |
| ----------------------------- | -------------: | ----------------------------: |
| Fixed parse                   |   0.71–0.73 ns |                  0.72–0.74 ns |
| Fixed validation              |   0.46–0.47 ns |                  0.48–0.51 ns |
| Fixed read                    |   1.05–1.08 ns |                  1.06–1.10 ns |
| Fixed mutation                |   1.29–1.32 ns |                  1.31–1.33 ns |
| Fixed initialization          |   2.70–2.86 ns |                  1.37–1.46 ns |
| Compact-small parse           |   5.14–5.35 ns |                  5.25–5.59 ns |
| Compact-small validation      |   5.27–5.60 ns |                  5.24–5.39 ns |
| Compact-small access          |   1.18–1.20 ns |                  1.16–1.22 ns |
| Compact-small update          | 24.86–27.04 ns |                21.48–22.84 ns |
| Compact-max parse             | 10.29–10.55 ns |                  9.64–9.84 ns |
| Compact-max validation        |  9.98–10.10 ns |                 9.92–10.07 ns |
| Compact-max access            |   1.26–1.33 ns |                  1.17–1.19 ns |
| Compact grow-to-max update    | 17.11–17.36 ns |                 9.96–10.25 ns |
| Tail count 8 — validate       |   5.76–6.71 ns |                  7.41–8.20 ns |
| Tail count 8 — access         |   1.31–1.45 ns |                  2.23–2.85 ns |
| Tail count 16 — validate      |   4.00–4.04 ns |                  3.96–4.02 ns |
| Tail count 16 — update        | 18.11–18.74 ns |                11.39–11.92 ns |
| Many-tail fields — parse      | 23.93–24.69 ns |                             — |
| Many-tail access (all fields) |   2.26–2.28 ns |                             — |
| Many-tail access (last field) |   1.33–1.42 ns |                             — |

Fixed parse, validation, read, and mutation match or beat the baseline. Fixed initialization includes full zero-fill and failure-zeroing safety (whereas `initialize_zeroed` skips the upfront zero-fill on freshly allocated memory). Compact updates pay a small deterministic cost for atomic preflight, commit-entry layout validation, and vacated-suffix zeroing.

Host Criterion numbers measure native CPU throughput and byte volume; on-chain SBF compute-unit measurements live in the [Pina performance suite](https://pina.rs/compute-unit-performance.html).

## Instruction-count regression gate (`iai-callgrind`)

Because retired instruction counts are a deterministic property of the compiled binary, `pinapod/benches/iai_hot_paths.rs` eliminates machine timing noise on Linux CI runners. The `performance` workflow runs on every pull request and compares counts against `pinapod/benches/iai-baseline.json` via `scripts/check-iai-baseline.ts` with a `+3%` tolerance.

Update the baseline only intentionally on Linux under the `perf` profile (which ships Valgrind):

```sh
devenv --profile perf shell -- bench:iai:update
```

Review the diff and justify any movement in the pull request.

## Running Criterion locally

```sh
# Full comparison against the locked baselines
devenv shell bench:compare

# Save and compare a local before/after baseline around a change
devenv shell bench:compare:baseline
devenv shell bench:compare:after
```

Results are written to `target/criterion/`.
