# Releasing a Sill alpha

Sill targets early adopters. Publish source first. A successful CI run produces candidates. Only list an OS version as verified after someone has exercised the installed package on that desktop.

## Prepare a candidate

1. Review the diff, dependency changes, [third-party notices](THIRD_PARTY.md) and tracked assets. Keep credentials, settings, test projects, and generated binaries out of Git. Run the [contributor checks](CONTRIBUTING.md).
2. Set the version in Cargo.toml and update Cargo.lock. Use `major.minor.patch-alpha.N` with increasing N from 1 to 999. The MSI uses `major.minor.(patch × 1000 + N)`, with the last field capped at 65535. Debian uses `~alpha.N`. Keep the bundle ID, MSI UpgradeCode and Debian package name stable.
3. Run **Alpha packages** on the reviewed main commit in [GitHub Actions](https://github.com/KevinvOosterhout/Sill/actions/workflows/packages.yml). Packaging changes also trigger this workflow on push. Download the artifacts from the same run. Each native job extracts the uploaded source archive, checks REVISION against the commit, and builds offline with an empty Cargo cache.
4. Review the target dependencies using `cargo tree --locked --target <triple> --edges normal,build` for each triple below. Check the installed license and NOTICES.txt against the inventory, including font and artwork notices. Keep the matching source archive available alongside the installers.

| Platform | Rust target | Local packaging command | Additional requirements |
| --- | --- | --- | --- |
| Apple Silicon | aarch64-apple-darwin | `packaging/macos.sh` | Xcode tools, hdiutil |
| Windows x64 | x86_64-pc-windows-msvc | `./packaging/windows.ps1` | PowerShell 7.3+, WiX 5 CLI and .NET |
| Debian-compatible x64 | x86_64-unknown-linux-gnu | `packaging/linux.sh` | dpkg-dev |

Start with the [build prerequisites](README.md#build-from-source) and Python 3. Use a clean checkout and a fresh dist directory. On macOS or Linux, `packaging/source.sh` exports **HEAD** with the eframe patch, Cargo sources and offline configuration. Extract the resulting archive, enter its top-level directory and run `cargo build --frozen --release` or the appropriate packaging command. The source archive includes REVISION. GitHub's automatic source snapshots omit registry sources.

## macOS runners

On Sill’s `main` branch, Desktop checks and Alpha packages use the self-hosted runner labeled `macOS` and `ARM64`. It needs Xcode Command Line Tools, an accepted Xcode license, Python 3 and network access to install the job-local Rust toolchain. Each packaging run uses its own source artifact. The Mac produces an ad hoc DMG without signing credentials.

Pull requests, forks and release tags use GitHub-hosted Macs. If a main build is queued, check that the Apple Silicon runner is online and available to the repository.

## Optional signing

Branch builds use ad hoc signing on macOS and no Windows publisher signature. Debian packages are unsigned. For local signing set MAC_SIGN_IDENTITY and a MAC_NOTARY_PROFILE configured in Keychain, or WINDOWS_SIGN_THUMBPRINT for a certificate in the current user's store with SignTool installed.

For tagged builds use repository secrets on trusted GitHub-hosted runners. Only give maintainers permission to create release tags. Configure the full set for each platform you intend to sign.

- macOS uses MAC_CERTIFICATE (base64 PKCS#12), MAC_CERT_PASSWORD, MAC_SIGN_IDENTITY (Developer ID Application), APPLE_ID, APPLE_TEAM and APPLE_PASSWORD (app-specific). The job signs the app and image, submits the image for notarization and validates the stapled ticket.
- Windows uses WINDOWS_CERTIFICATE (base64 PFX) and WINDOWS_CERT_PASSWORD. The job timestamps and verifies both the executable and MSI.

Never commit signing files or values. Partial credentials or a failed signing step stop that package. Fix the issue and rerun, or explicitly clear that platform's signing secrets for an unsigned alpha. Recheck all resulting bytes and labels.

## Stage and test the release

After the candidate passes CI, push an annotated tag matching the manifest, for example `v0.1.0-alpha.1`. The tag workflow repeats desktop checks and packaging, verifies the source revision, hashes the final files, and creates a **draft pre-release**. Leave it in draft while testing. If code changes, use a fresh version and tag.

On each clean desktop without Rust, use the actual draft downloads. Record the OS version, architecture, display session, signing status, test results and any workarounds. On Linux record X11 and Wayland separately where available. Keep test data disposable.

- Verify all four downloads against SHA256SUMS. Use `shasum -a 256` on macOS, `Get-FileHash -Algorithm SHA256` on Windows, or `sha256sum -c SHA256SUMS` on Linux.
- Install using the [release instructions](packaging/alpha.md). Launch from the desktop, check the icon and open a sample folder in Restricted mode. Find a file, edit, save, close and reopen. Modify it externally with unsaved edits present. Verify both versions survive and test Save As.
- Wait for a recovery journal update, terminate the sample instance and reopen. Restore the draft as unsaved text and check the disk file. Repeat with **Later**, a new edit to the same file and another interruption. Verify both drafts remain available.
- Create, duplicate, rename, move and trash files and nested folders. Check collisions and an unavailable Trash destination leave originals intact. Rename an open file and save to its new path. Try a parent folder move with unsaved edits and an overlapping project window. Save and close the affected project, then retry.
- Upgrade from the previous alpha when available. Quit, uninstall and reinstall. Check shortcuts and package files are removed on uninstall and settings, history, drafts and recoverable trash survive.

Replace the maintainer paragraph in the draft with the recorded results, warnings and limitations. Publish the three installers, corresponding source and SHA256SUMS together only after these checks pass. Avoid claiming a minimum OS based on the CI runner.
