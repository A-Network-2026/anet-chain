# Verifying ANET Core release downloads

ANET Core releases (https://github.com/A-Network-2026/anet-chain/releases) are built and
published by the `release` job of `.github/workflows/node-ci.yml` when a `v*` tag is pushed.

| File | Contents |
|---|---|
| `anet-core-<tag>-linux-x86_64.tar.gz` | Linux and WSL2, 64-bit x86 |
| `anet-core-<tag>-macos-arm64.tar.gz` | macOS on Apple silicon |
| `anet-core-<tag>-windows-x86_64.tar.gz` | Windows, 64-bit x86 |
| `anet-core-<tag>-android-aarch64.tar.gz` | Android phones (Termux), 64-bit ARM |
| `anet-core-<tag>-windows-x86_64-setup.exe` | Windows installer of A Network Node (from v0.8.0; not code-signed yet) |
| `anet-node-mobile-<tag>-android.tar.gz` | Node library of the A Network Android app, `jniLibs/<abi>/libanet_node.so` (from v0.8.0) |
| `anet-node-mobile-<tag>-ios.zip` | Node library of the A Network iOS app, `AnetNode.xcframework` (from v0.8.0) |
| `SHA256SUMS` | SHA-256 of each file above |
| `anet-core-<tag>-sbom.cdx.json` | Software bill of materials (CycloneDX) |

A release that has the SBOM file also has signed build provenance for every file above.
Releases without it (v0.6.8 and earlier) can be checked with `SHA256SUMS` only.

## 1. Checksum

Download your archive and `SHA256SUMS` from the same release into one folder. Replace
`vX.Y.Z` with the release tag.

macOS:

```bash
grep ' anet-core-vX.Y.Z-macos-arm64.tar.gz$' SHA256SUMS | shasum -a 256 -c -
```

Linux and WSL2:

```bash
grep ' anet-core-vX.Y.Z-linux-x86_64.tar.gz$' SHA256SUMS | sha256sum -c -
```

Android (Termux; `packaging/termux/install.sh` runs the same check itself):

```bash
grep ' anet-core-vX.Y.Z-android-aarch64.tar.gz$' SHA256SUMS | sha256sum -c -
```

These print `<file>: OK`. Anything else means the file is not the published one: delete it.

Windows (PowerShell):

```powershell
$file = 'anet-core-vX.Y.Z-windows-x86_64-setup.exe'   # or the .tar.gz
$expected = (Select-String -Path .\SHA256SUMS -SimpleMatch " $file").Line.Split(' ')[0]
if ((Get-FileHash ".\$file" -Algorithm SHA256).Hash -eq $expected) { 'OK' } else { 'MISMATCH' }
```

Or compare by eye: `Get-FileHash <file> -Algorithm SHA256` prints the hash in capitals, and it
must match the line for that file in `SHA256SUMS`, which is in lower case.

## 2. Build provenance

This needs the GitHub CLI (https://cli.github.com; on Termux `pkg install gh`), signed in
with `gh auth login`. Any GitHub account works.

```bash
gh attestation verify anet-core-vX.Y.Z-linux-x86_64.tar.gz --repo A-Network-2026/anet-chain
```

Stricter, also requiring the release workflow and the tag:

```bash
gh attestation verify anet-core-vX.Y.Z-linux-x86_64.tar.gz --repo A-Network-2026/anet-chain \
  --signer-workflow A-Network-2026/anet-chain/.github/workflows/node-ci.yml \
  --source-ref refs/tags/vX.Y.Z
```

The same works for `SHA256SUMS` and the SBOM. `gh` exits with status 0 only if a valid
attestation from this repository matches the file.

## What this proves, and what it does not

**The checksum** shows that your file is byte for byte the one listed in that release's
`SHA256SUMS`. It catches a corrupted or swapped download. It does not show who made the
release: `SHA256SUMS` comes from the same place as the file, so anyone who can change the
release can change both.

**The provenance** shows that the file was built by the `node-ci.yml` workflow of
`A-Network-2026/anet-chain`, on a GitHub-hosted runner, from the commit and tag recorded in the
attestation. It is signed with a short-lived Sigstore certificate issued to that workflow run
and logged in Sigstore's public transparency log, so it cannot be produced later on another
computer.

Neither shows:

- that the code is correct or safe, or that anyone besides the maintainer reviewed it
  (`GOVERNANCE.md`);
- that the maintainer approved the release: anyone with write access to the repository can
  push a tag and get a valid attestation from the same workflow;
- that GitHub and the actions the workflow uses (pinned by commit) behaved correctly; you
  trust them;
- that you can rebuild the same bytes: builds are not reproducible yet.

Not in place yet:

- **No maintainer-held release signing key.** Tags, `SHA256SUMS` and binaries are not signed
  with a key the maintainer controls. Signed tags or signed checksums are a pending decision
  of the owner.
- **No code signing.** macOS and Windows may warn the first time you run the binary.

## The SBOM

`anet-core-<tag>-sbom.cdx.json` is CycloneDX 1.5, made by `cargo-cyclonedx` 0.5.10 with
`--target all`. It lists every crate from `Cargo.lock` that any of the four builds can use,
with versions and package URLs. It does not list system libraries or the Rust toolchain. To
check a release's crates against RustSec advisories, run `cargo audit` in a checkout of its
tag.

## Building from source

Instead of trusting any download, check out the tag and run `cargo build --release --locked`;
`rust-toolchain.toml` pins the compiler. Your binary will not be byte-identical to the
release.
