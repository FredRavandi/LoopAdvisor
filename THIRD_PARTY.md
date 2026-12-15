# Third-party material

LoopAdvisor contains no code, UI assets or text copied from commercial products.

## Rust crates

LoopAdvisor depends on open-source Rust crates listed in `Cargo.lock`. `cargo deny check licenses` (configuration in `deny.toml`) allows only MIT, Apache-2.0, BSD, zlib and closely related permissive licences, with two scoped exceptions:

| Crate | Licence | Why it is allowed |
|---|---|---|
| `epaint_default_fonts` | OFL-1.1 and Ubuntu Font Licence 1.0 (plus MIT for the parts below) | The fonts egui draws text with. Both font licences permit bundling the fonts in software. |
| `libloading` | ISC | Used by the graphics stack to load system graphics libraries at run time. ISC is functionally equivalent to MIT. |

## Fonts embedded in the desktop application

The desktop application (`lt-gui`) embeds the default fonts of egui. Their licence texts are in `crates/lt-gui/licenses/` and are shown in the application under About.

| Font | Licence | Licence file |
|---|---|---|
| Ubuntu Light | Ubuntu Font Licence 1.0 | `UFL.txt` |
| Noto Emoji | SIL Open Font License 1.1 | `OFL.txt` |
| Hack | MIT; the Bitstream Vera portions are under the Bitstream Vera License | `Hack-Regular.txt` |
| emoji-icon-font (egui icons subset) | MIT, Copyright (c) 2014 John Slegers | `emoji-icon-font-mit-license.txt`, `egui-icons.txt` |

## Engineering references

Tuning rules and identification methods are implemented from published literature. Each algorithm names its reference (author, year, title) in its doc comment. No code was copied from these sources.
