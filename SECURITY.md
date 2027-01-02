# Security Policy

## Supported Versions

Only the latest published minor/patch release of **ALL TS Mod Manager** receives security updates.

## Reporting a Vulnerability

If you discover a security issue (such as archive path traversal, symlink escape, zip-bomb DoS, SSRF in direct downloads, or unintended file modification outside configured ETS2/ATS directories):

1. **Do not open a public GitHub issue** with exploit details.
2. Use GitHub's private **Security Advisories** tab on `legendary-cookie/haulpack` (`Security -> Advisories -> Report a vulnerability`), or contact the repository maintainer directly via GitHub.
3. Include affected version, OS, reproduction steps, and (if applicable) a sanitized diagnostics report from **Settings -> Copy Sanitized Report**.

## Release Integrity & Verification

Every GitHub Release ships matching `.sha256` checksum files generated after CI builds:

- Windows portable: `ALL-TS-Mod-Manager.exe` + `ALL-TS-Mod-Manager.exe.sha256`
- Windows installer: `ALL-TS-Mod-Manager-Setup.exe` + `ALL-TS-Mod-Manager-Setup.exe.sha256`
- Linux x86_64: `ALL-TS-Mod-Manager-linux-x86_64.tar.gz` + `ALL-TS-Mod-Manager-linux-x86_64.tar.gz.sha256`

Always verify checksums before running downloaded release binaries.
