# Building and releasing the Rust CLI

Hippo's Cargo package is `hippo-core`, and its executable is `hippo`. For a first public release, distribute prebuilt executables through GitHub Releases so users can run Hippo without installing Rust. The package currently has `publish = false` in [Cargo.toml](../../core/Cargo.toml).

## Build and check locally

From the repository root, run the checks, build the executable, and confirm its version.

```sh
just lint
just core-test
just core-build
./core/target/release/hippo --version
```

`just lint` checks formatting and runs Clippy. `just core-build` runs Cargo with `--release --locked`, which builds an optimized executable and requires the dependency versions in `Cargo.lock`. The local build targets the machine it runs on. [Justfile](../../Justfile) · [Cargo build reference](https://doc.rust-lang.org/cargo/commands/cargo-build.html)

## Version format

`hippo --version` and `hippo -V` print `v<sem-ver>-<commit-hash>`, such as
`v0.1.0-79abeeb4`. Cargo takes the package version from
[Cargo.toml](../../core/Cargo.toml) and [build.rs](../../core/build.rs) embeds
the short Git HEAD hash at build time. Rebuild after Git HEAD changes. A build
without Git metadata uses `unknown` for the hash.

## GitHub Actions release pipeline

Hippo's existing CI checks formatting, runs Clippy, and runs the Rust tests on Linux for pull requests and pushes to `main`. A separate release workflow can use the following steps. [Hippo CI workflow](../../.github/workflows/ci.yml) · [GitHub's Rust workflow guide](https://docs.github.com/en/actions/tutorials/build-and-test-code/rust)

1. **Tag a tested commit.** Match the tag to the version in `core/Cargo.toml`, for example `v0.1.0` for version `0.1.0`.
2. **Build and test each supported target.** Run `cargo build --release --locked` for each supported operating system and CPU architecture. Run the built executable with `--version` and smoke-test a basic command such as `hippo vault list` against a temporary, migrated SQLite database.
3. **Package the executables.** Create a `.tar.gz` or `.zip` per target, with the version and target in the filename. For example, `hippo-0.1.0-aarch64-apple-darwin.tar.gz` contains the Apple Silicon macOS executable. Generate a SHA-256 checksum for each archive.
4. **Publish after all target builds pass.** Attach the archives, checksums, and release notes to the GitHub Release for the tag. An artifact attestation lets users verify which workflow produced a binary. [Ripgrep release workflow](https://github.com/BurntSushi/ripgrep/blob/master/.github/workflows/release.yml) · [GitHub artifact attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations)

Start with the targets you can test. A small tag-triggered workflow is enough for the first release. If Hippo later needs installers or a wider build matrix, `cargo-dist` can generate a release workflow and package its outputs. [cargo-dist guide](https://axodotdev.github.io/cargo-dist/book/)

## Publishing to crates.io

GitHub Releases distributes ready-to-run executables. crates.io distributes a versioned source package that users compile locally with `cargo install --locked <package>`. [Cargo install reference](https://doc.rust-lang.org/cargo/commands/cargo-install.html)

If Hippo enables registry publishing, run `cargo package --list` from `core/` to see which files Cargo would include, and run `cargo publish --dry-run` to verify the package before upload. For future automated releases, crates.io Trusted Publishing lets GitHub Actions obtain short-lived publishing credentials. [Cargo publishing guide](https://doc.rust-lang.org/cargo/reference/publishing.html) · [crates.io Trusted Publishing](https://blog.rust-lang.org/2025/07/11/crates-io-development-update-2025-07/)
