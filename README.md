# ![Sill logo](docs/sill-icon.png) Sill

[![Desktop checks](https://github.com/KevinvOosterhout/Sill/actions/workflows/ci.yml/badge.svg?event=pull_request)](https://github.com/KevinvOosterhout/Sill/actions/workflows/ci.yml)
[![Nightly and tagged releases](https://github.com/KevinvOosterhout/Sill/actions/workflows/packages.yml/badge.svg?branch=main)](https://github.com/KevinvOosterhout/Sill/actions/workflows/packages.yml)

Sill is an open-source desktop code editor with keyboard shortcuts and workflows familiar to JetBrains IDE users. Built in Rust, it supports Python, JavaScript, TypeScript, Vue/Nuxt and Rust. Each project opens in its own window with separate tabs, tasks and output.

[User guide](docs/user-guide.md) · [Releases](https://github.com/KevinvOosterhout/Sill/releases) · [Build from source](#build-from-source) · [Benchmarks](docs/benchmarks.md) · [Contributing](CONTRIBUTING.md)

![Sill editing route.ts in the Wayfinder project, with the project tree, open TypeScript tabs and Git change markers visible](docs/screenshots/editor.png)

Double-tap **Shift** to [search files and symbols](docs/search-and-editing.md). [Run tests](docs/run-and-debug.md#test-navigation-and-results) from a saved configuration and [review changes](docs/git.md) in the Commit pane. Sill stores project state locally.

## Try the alpha

Choose a [tagged release](https://github.com/KevinvOosterhout/Sill/releases) or try the [latest nightly from main](https://github.com/KevinvOosterhout/Sill/releases/tag/nightly). Each includes installers for Apple Silicon Macs (DMG), Windows x64 (MSI) and Debian-compatible Linux x64 (DEB), matching source and SHA-256 checksums. Check the release notes for signing status. Minimum OS versions are unverified.

Start with a sample folder in [Restricted mode](docs/user-guide.md#work-in-a-project). Keep backups and review the [alpha limitations](docs/user-guide.md#alpha-limitations) before using Sill on real projects.

## Build from source

Install Git and [current stable Rust](https://rustup.rs/) for the locked dependencies. The manifest declares Rust 1.88. Use a desktop session with working graphics drivers.

- **macOS** — Install Xcode Command Line Tools.
- **Windows** — Use the MSVC Rust toolchain with Visual Studio C++ Build Tools and a Windows SDK.
- **Debian or Ubuntu** — Install `build-essential pkg-config libx11-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev`.

```sh
git clone https://github.com/KevinvOosterhout/Sill.git
cd Sill
cargo run --locked --release
```

The first build downloads crates. Keep `vendor/eframe` in the checkout. Basic editing works without language servers or interpreters.

## Contributing

We built Sill with the help of AI. We welcome [issues](https://github.com/KevinvOosterhout/Sill/issues/new/choose) and [pull requests](CONTRIBUTING.md#submit-a-change), including AI-assisted contributions. Review and test changes before submitting them. See the [integration checks](docs/testing.md#integration-checks) for language servers, pytest and other tools.

Copyright © The Sill Contributors. Sill's original code is licensed under [GNU GPL version 3 only](LICENSE). See [third-party notices](THIRD_PARTY.md) for bundled software and artwork.
