Sill is an early desktop editor. Keep backups when trying it on real projects. Open a sample folder in Restricted mode first.

* On Apple Silicon, open the DMG and drag Sill into Applications. An `ad-hoc` filename means the app has no Developer ID signature or Apple notarization.
* On Windows x64, run the MSI and open Sill from Start. An `unsigned` filename means the publisher is unverified.
* On a compatible x64 Debian or Ubuntu desktop, install the downloaded package with `sudo apt install ./sill_*.deb` from a folder containing just this release's DEB.

The DEB is unsigned. Gatekeeper or SmartScreen may warn about or block a new or unsigned build. If you cannot verify it, build from the matching source instead. Compare the package's SHA-256 digest with SHA256SUMS. The source archive includes Cargo dependencies and the build scripts. Use `cargo build --frozen --release` after installing the prerequisites in the README.

**Maintainer review before publication** — Replace this paragraph with the exact tested OS versions, display sessions, signing status, known limitations and workarounds. Confirm that all three packages pass the documented desktop checks.
