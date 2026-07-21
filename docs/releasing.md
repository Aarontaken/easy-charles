# Releasing easy-charles

Releases are built by cargo-dist and GitHub Actions. A successful version tag
produces four native archives, SHA-256 checksums, a shell installer, a GitHub
Release, and an updated Homebrew formula.

## One-time repository setup

1. Keep `Aarontaken/homebrew-tap` public. cargo-dist publishes the generated
   `easy-charles.rb` formula there.
2. Create a fine-grained GitHub personal access token with access only to
   `Aarontaken/homebrew-tap` and `Contents: Read and write` permission.
3. Add it to `Aarontaken/easy-charles` as an Actions repository secret named
   `HOMEBREW_TAP_TOKEN`.
4. Make `Aarontaken/easy-charles` public before announcing public installation
   commands. Homebrew and the shell installer cannot anonymously download
   assets from a private release.

The regular `GITHUB_TOKEN` creates the Release in this repository. The separate
tap token is necessary because GitHub does not allow that token to write to a
different repository.

## Release a version

1. Update the workspace version in the root `Cargo.toml`:

   ```toml
   [workspace.package]
   version = "0.2.0"
   ```

2. Refresh the lockfile and run the checks:

   ```bash
   cargo check --workspace
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets --all-features --locked
   cargo test --workspace --all-targets --all-features --locked
   cargo dist plan
   ```

3. Commit and merge the version change to `main`.
4. Create and push a tag matching the Cargo version exactly:

   ```bash
   git tag -a v0.2.0 -m "easy-charles v0.2.0"
   git push origin v0.2.0
   ```

5. Watch the `Release` workflow. It runs the shared CI checks first, then builds:

   - `aarch64-apple-darwin`
   - `x86_64-apple-darwin`
   - `aarch64-unknown-linux-gnu`
   - `x86_64-unknown-linux-gnu`

6. Verify the resulting GitHub Release and Homebrew installation:

   ```bash
   brew update
   brew upgrade easy-charles || brew install Aarontaken/tap/easy-charles
   ec --version
   ```

## Changing the release configuration

Install the pinned cargo-dist version, edit `dist-workspace.toml`, and regenerate
the checked-in workflow:

```bash
cargo install cargo-dist --version 0.32.0 --locked
cargo dist generate
cargo dist plan
```

Commit both `dist-workspace.toml` and the regenerated
`.github/workflows/release.yml`. Do not hand-edit the generated release workflow.
