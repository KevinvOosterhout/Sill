# Third-party notices and artwork

The [GPLv3 license](LICENSE) covers Sill's original code under version 3 only. Third-party components retain their own licenses.

## Files in this repository

- [eframe 0.33.3](https://github.com/emilk/egui/tree/0.33.3/crates/eframe) is distributed under [MIT](vendor/eframe/LICENSE-MIT) or [Apache 2.0](vendor/eframe/LICENSE-APACHE). The Sill copy modifies native viewport handling, texture sharing, and accessibility across project windows. The local patch is part of the build.
- [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) is embedded under the [SIL Open Font License 1.1](assets/fonts/OFL.txt).
- The Tokyo Night palettes adapt colors by Enkia. See the [MIT notice](LICENSES/Tokyo-Night-MIT.txt).
- Sill's Vira presets use Sill-specific color roles based on [Vira Software's public previews](https://marketplace.visualstudio.com/items?itemName=vira.vsc-vira-theme). The extension, its icons, and its screenshots are not bundled. The names identify the inspiration for the presets.
- The Sill application icon was generated in ChatGPT from a text prompt. The source artwork is in `assets/Sill.icon`.

## Cargo dependencies

[Cargo.lock](Cargo.lock) records dependency versions. See each crate's package metadata and distribution for its license and notices, including the default fonts in epaint. To inspect the packages for your platform run `cargo tree --locked`. The two MPL-2.0 dependencies in the initial lockfile are [option-ext](https://crates.io/crates/option-ext) and [version-ranges](https://crates.io/crates/version-ranges). Their source files remain under MPL-2.0.

Sill can invoke separately installed development tools. Those tools have their own licensing and installation terms.
