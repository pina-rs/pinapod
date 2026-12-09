# Releasing PinaPod

PinaPod uses [MonoChange](https://github.com/MonoChange/monochange) for changesets, release pull requests, version updates, tags, crates.io publication, and GitHub releases. The `pinapod-workspace` release group contains both `pinapod` and `pinapod-derive` and publishes `pinapod/v*` tags. Run every command inside the repository's devenv shell:

```sh
devenv shell
monochange run change --package pinapod --bump patch --reason "Describe the user-facing change"
monochange step validate
monochange step prepare-release --dry-run --format json
```

## Derive lockstep

`pinapod` pins `pinapod-derive` to its exact matching version (`=x.y.z`) because generated code expands against private runtime helpers. Both crates release together through `pinapod-workspace`, and MonoChange updates the pin automatically via `monochange.toml` — never edit it by hand.

MonoChange also serves as the semantic-versioning gate via the `changeset-policy` workflow (`detection-level: semantic`).

## Pre-merge verification

Before merging a pull request, run:

```sh
devenv shell test:all
devenv shell test:miri
devenv shell lint:all
devenv shell verify:security
devenv shell bench:compare
```

CI also runs the Kani proof suite and the Valgrind/iai-callgrind instruction-count gate.

## Release flow

1. Merging a pull request with a `.changeset/*.md` file triggers `release-pr.yml`, which opens or updates the `chore(release): prepare release` pull request (never auto-merged).
2. Merging the release pull request creates the `pinapod/v*` tag and draft GitHub release, then dispatches `publish.yml` to publish `pinapod-derive` and `pinapod` in dependency order via GitHub OIDC trusted publishing.
3. The `docs-pages.yml` workflow builds the mdBook and Rust API docs (`-D warnings`) on pushes to `main` when documentation-related paths change (plus on published `pinapod/v*` releases and manual dispatches), publishing to GitHub Pages when both pass.

When coordinating a breaking PinaPod change with Pina, merge and publish PinaPod first, then update Pina's dependency to the released crate version.
