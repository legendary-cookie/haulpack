# Releasing & Code Signing Guide

## Standard Release Checklist

1. Ensure `Cargo.toml` (`version`), `Cargo.lock`, `installer/ALL-TS-Mod-Manager.iss` (`AppVersion`), and `CHANGELOG.md` all match `X.Y.Z`.
2. Run local dual-platform gates:
   ```powershell
   cargo fmt --all -- --check
   cargo clippy --locked --all-targets -- -D warnings
   cargo test --locked
   cargo build --release --locked
   ```
3. Commit, tag `vX.Y.Z`, and push:
   ```powershell
   git tag vX.Y.Z
   git push origin main --tags
   ```
4. `.github/workflows/release.yml` automatically builds, tests, smoke-tests (including silent Inno Setup install/upgrade/uninstall on Windows and extracted tarball smoke tests on Linux), generates `.sha256` files, and publishes all 6 assets to GitHub Releases.

## Verifying Downloaded Releases (Windows SmartScreen & SHA-256)

Until an Authenticode code-signing certificate is configured (see below), Windows SmartScreen may display **"Windows protected your PC"** on first launch for new release versions. Users can verify binary integrity before running:

```powershell
# PowerShell SHA-256 check against the published .sha256 file
Get-FileHash .\ALL-TS-Mod-Manager.exe -Algorithm SHA256
Get-Content .\ALL-TS-Mod-Manager.exe.sha256
```

```bash
# Linux SHA-256 check
sha256sum -c ALL-TS-Mod-Manager-linux-x86_64.tar.gz.sha256
```

## Enabling Windows Authenticode Code Signing

`release.yml` already supports optional Authenticode signing (signing both `ALL-TS-Mod-Manager.exe` and `ALL-TS-Mod-Manager-Setup.exe` with SHA-256 + DigiCert RFC 3161 timestamps **before** generating `.sha256` checksums).

- **Option A — PFX Certificate via GitHub Secrets:** Add repository secrets `WINDOWS_SIGN_PFX_BASE64` (base64-encoded `.pfx`) and `WINDOWS_SIGN_PASSWORD`.
- **Option B — Free Open-Source Signing (SignPath Foundation):** Apply at [signpath.org](https://signpath.org/) for an OSS signing policy and trigger SignPath from the `publish` job.
- **Option C — Azure Trusted Signing:** Configure an Azure Trusted Signing profile (`azure/trusted-signing-action`) in place of the local PFX `signtool` step for instant SmartScreen reputation without managing raw PFX keys.
