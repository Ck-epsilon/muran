# Native release channel (`native-v*`)

This directory is the release-only tooling for the native Windows application
and updater. The application, its UI and the listening backend are the Rust
implementation under `native/` (`native/src/backend/` holds the playback,
library, download, subtitle, preference and classical modules). The native job
never runs a Node package manager, a web bundler or any legacy host tooling.

## What a tag carries

`.github/workflows/native-release.yml` is triggered only by pushed
`native-v*.*.*` tags. That tag must point at a commit containing:

- the complete native source under `native/`;
- the native workflow and the pinned release tooling in this directory.

The candidate under `native/` is maintained in this release repository as a
reviewed composite, not as a byte-for-byte export of a single upstream commit.
It started from upstream native commit
`fced1c571fdff31d659670c189f2c39318984036` (the R26 closure candidate) and
accumulated later reviewed changes, the MITNC license and notice inputs,
release identity files, and release version pinning. The tagged commit and its
Cargo.lock hash printed in the notice are the authoritative input; later
development heads and their test sets are not claimed to reproduce this
snapshot exactly. Exported build trees, logs and other untracked files are not
part of the snapshot. The workflow only addresses `native/` and
`scripts/native-release/`; it reads no other application tree.

When advancing the native snapshot, export the reviewed native commit's
tracked files into `native/`, keep the packaging README and installer version
in step with `Cargo.toml`/`Cargo.lock`, review the diff, and put the release
tag on the resulting commit. Do not copy a `target/` directory or other
uncommitted files into the snapshot.

## Tag and version contract

The only accepted tag spelling is stable `native-vMAJOR.MINOR.PATCH` with no
leading zeroes, suffix, prerelease or build metadata. Before any build signs
anything, `Get-NativeReleaseMetadata.ps1` checks that this version matches:

- the single `muran-native` package from
  `cargo metadata --locked --no-deps`, including its `license-file = "LICENSE"`
  metadata;
- the `muran-native` entry in `native/Cargo.lock`;
- `APP_VERSION` in `native/packaging/windows/installer.nsi`;
- the installer examples in `native/packaging/windows/README.md`.

It also requires root `LICENSE` and `native/LICENSE` to be byte-identical and
pins their SHA-256 to the exact adopted MITNC-1.0 bytes
(`b85ff5ed…90be6c`). It checks that `native-release.yml` resolves
`native\LICENSE` and passes it as `/DLICENSE_FILE`, pins the reviewed
`native\THIRD_PARTY_NOTICES.txt` by length and SHA-256, and checks that the
workflow resolves and passes it as `/DNOTICES_FILE` after regenerating it with
`-Check`. No license or third-party notice text is part of the four updater
bundle assets. The installer checks pin required literal anchors: staging as
`LICENSE.txt.new`, a single staged-license commit after the
`WriteUninstaller` call text, license and notice staging/commit anchors, and
uninstall deletion strings. They do not parse NSIS control flow, prove branch
reachability, or verify all ordering and cleanup behavior. These are static
input guards, not a substitute for building the candidate and exercising the
installer.

It also checks that the vendored updater public key is the exact text embedded
by `native/src/update/verify.rs`, is an Ed25519 minisign key, and has the
expected native updater key id `627893B4C1AF4C8E`.

## Native third-party notices

`native/THIRD_PARTY_NOTICES.txt` is delivered beside the executable and MITNC
license. The 1.21.6 file has 296 package entries, 3,134,689 bytes and
SHA-256 `98c17b956b8aa5deda82f30ced79599d6bf4d290571630a4b353dc3d2057b348`. `New-NativeThirdPartyNotices.ps1` runs locked
`cargo metadata --filter-platform x86_64-pc-windows-msvc`, includes every
external package in the Windows resolved graph (normal, build-time and
alternative entries; not an assertion that each is linked), and reproduces
each package's declared license expression and complete UTF-8 license/notice
text. Recursive filename matching finds 518 files in 272 crate archives (including
`cfg_aliases`'s plural `NOTICES.md`).
For the 24 archives without license-named files, the script reads the reviewed
upstream files pinned in `third-party-license-overrides/SOURCES.json` (35 file
copies from 12 source records, each keyed to the crate's exact
`.cargo_vcs_info.json` commit) and verifies every file hash. No local absolute
path is stored in that index.

The release metadata check hashes the two LICENSE files and
`native/THIRD_PARTY_NOTICES.txt` as raw bytes. The notice generator hashes
`native/Cargo.lock` and the supplemental license files, then `-Check` compares
the complete regenerated notice. The root `.gitattributes` pins all of these
to LF so a Windows checkout with `core.autocrlf=true` does not silently change
a digest. It also pins `SOURCES.json` and the CSV inventory for which the docs
record a size and SHA-256; those two files are not themselves byte-compared by
the preflight scripts. A clean clone with that setting must pass both
`Get-NativeReleaseMetadata.ps1` and `New-NativeThirdPartyNotices.ps1 -Check`;
RC1 for 1.21.4 stopped precisely because those pinning rules were missing.

Run it from the release checkout with no output override to regenerate, or with
`-Check` to compare the generated bytes without writing:

```powershell
.\scripts\native-release\New-NativeThirdPartyNotices.ps1 -Check
```

`-Check` requires the locked dependency metadata and source packages to be
available (use a populated Cargo cache or network access). The workflow runs it
after the locked test matrix and before building the installer. The release
metadata preflight separately pins the final notice hash, checks workflow and
installer anchors, and therefore also fails if the notice, generator input or
packaging contract drifts. The human-readable scope, counts, provenance and
limits are in [`docs/原生第三方通知.md`](../../docs/原生第三方通知.md), with a
per-package [`CSV`](../../docs/native-third-party-components.csv). This is an
inventory and reproducibility check, not legal advice or proof of formal
release acceptance.

## Native Rust signer

`sign-native/` is a small locked Rust tool. Its `Cargo.toml` and `Cargo.lock`
pin `base64` 0.23.1 and `minisign` 0.10.0, with `minisign-verify` 0.3.2 as a
test-only dependency so the emitted signature is checked by the same verifier
crate the native updater uses. The workflow builds it with `--locked --release`
before signing anything. Its tests generate an encrypted minisign key, sign a
file, and verify the signature and trusted comment through both the signing
crate and the updater's verifier:

```powershell
cargo test --manifest-path scripts/native-release/sign-native/Cargo.toml
```

The signer reads the existing repository secrets `TAURI_SIGNING_PRIVATE_KEY`
and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` from the environment. Those secret
names are kept because they already hold the native updater's protected key;
the workflow no longer runs a Node package manager or the Tauri CLI. The
variables are scoped to the probe-signing and installer-signing steps. No key
is created, written to a file, printed or checked into this branch. If the
secret is not configured, signing fails.

The signer accepts the base64-encoded encrypted minisign secret key, decodes
it with the password, writes a trusted comment of
`timestamp:<unix>\tfile:<filename>\tversion:<version>`, and stores the
standard base64 minisign signature in `<file>.sig` without a trailing newline.
Before the tests and release build, a small probe is signed with `--version`
and checked by the standalone verifier. That proves the protected secret
controls the same key and version that the native updater trusts. The
installer is signed the same way afterward.

`verify-signature/` is a small locked Rust tool using the same pinned
`minisign-verify` 0.3.2 and `base64` 0.23.1 crates as the native updater. It
streams the installer, authenticates the native `.sig` asset (standard base64
whose decoded text is a complete minisign signature), requires the signed
trusted-comment version to be canonical stable semver equal to the manifest
version, and pins the public key id. It is built with `--locked` and reused
for the probe, the staged installer and the uploaded installer.

## Bundle and feed

`New-NativeReleaseBundle.ps1` writes the four release assets into the isolated
stage directory: the signed installer, its normalized `.sig`, its lowercase
SHA-256 file, and `latest-native.json`. The workflow keeps the NSIS payload in
a sibling `input/` directory; only the `bundle/` directory is passed to the
validator and contains those four files.

`latest-native.json` contains exactly the native updater's fields. Its one
target key is `windows-x86_64-nsis`; its URL is exactly
`https://github.com/<owner>/<repo>/releases/download/native-v<version>/Muran-Native_<version>_x64-setup.exe`.
The manifest `signature` is text-identical to the `.sig` asset and remains the
base64 minisign encoding the updater expects.

`Test-NativeReleaseBundle.ps1` requires exactly those four assets. It verifies
the installer hash against the checksum asset, the signature text against the
manifest, strict manifest fields/version/URL, and the normalized minisign
structure. It is run on the local stage and again on the files actually
downloaded back from the draft.

## Publish sequence and gates

The job uses the job-scoped GitHub token only for the three `gh` steps. It
checks formatting (`cargo fmt --all -- --check`) and runs locked tests serially
in both default and `--features native-updater` configurations, then builds
`--release --locked --features native-updater`. The NSIS installer is
compiled only from a staged copy of that executable under `input/`, writing
the installer into the otherwise empty four-asset `bundle/` directory.

Publishing is fail-closed and ordered:

1. build the bundle and verify its structure and signature locally;
2. `gh release create ... --draft --verify-tag` (never creates a tag and never
   publishes, deletes or edits the old release);
3. read the release back, require `isDraft == true`, the exact four asset
   names and non-empty sizes;
4. download all assets from the draft and rerun bundle validation plus the
   Rust signature verifier on those downloaded bytes;
5. only then `gh release edit ... --draft=false --latest` and read the API
   state back for `isDraft == false` and `isPrerelease == false`, then require
   the repository's `GET /releases/latest` endpoint to name this exact tag
   (`gh release view` does not expose an `isLatest` JSON field).

If validation fails after draft creation, the workflow stops and the assets
remain an unpublished draft. It never edits an already published release.
Investigate the failed draft before deleting only that native draft by hand
and retrying; do not touch any historical tag or release.

Version-by-version delivery assets, hashes and validation scope are recorded in
[`RELEASE.md`](../../RELEASE.md). Releases recorded there before this cleanup
may list a fifth compatibility manifest asset; the current workflow and
validator publish and require exactly the four native assets. Protected
secrets, GitHub-hosted Windows network access, release permissions, an
available NSIS compiler (installed or provisioned by the workflow, which logs
`makensis /VERSION`), repository tag protection, and a protected release
environment remain operational prerequisites for future versions and are
outside this workflow.
