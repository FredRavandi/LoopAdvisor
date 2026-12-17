# Third-party material

LoopAdvisor contains no code, UI assets or text copied from commercial products.

## Rust crates

LoopAdvisor depends on open-source Rust crates listed in `Cargo.lock`. `cargo deny check licenses` (configuration in `deny.toml`) allows only MIT, Apache-2.0, BSD, zlib and closely related permissive licences, with three scoped exceptions:

| Crate | Licence | Why it is allowed |
|---|---|---|
| `epaint_default_fonts` | OFL-1.1 and Ubuntu Font Licence 1.0 (plus MIT for the parts below) | The fonts egui draws text with. Both font licences permit bundling the fonts in software. |
| `libloading` | ISC | Used by the graphics stack to load system graphics libraries at run time. ISC is functionally equivalent to MIT. |
| `plctag-sys` (libplctag 2.6.3) | MIT (crate) and MPL-2.0 or LGPL-2.0-or-later (libplctag), used under MPL-2.0 | The Logix protocol library (SPEC §6.2), statically linked and unmodified. Source: https://github.com/libplctag/libplctag (v2.6.3). The MPL-2.0 text is in `crates/lt-comms/licenses/libplctag-MPL-2.0.txt` and in the About box. Approved by the user on 2026-12-16 (DECISIONS D-027). |

`rustfft` 6.4 (MIT or Apache-2.0) is used by `lt-diag` for the spectra and autocorrelations of the diagnostics. It brings `num-complex`, `num-integer`, `num-traits`, `primal-check`, `strength_reduce` and `transpose`, all MIT or Apache-2.0 and so inside the policy. It is on the approved list in `CLAUDE.md` §2.

`rust_xlsxwriter` 0.106 (MIT or Apache-2.0, default features off) writes the optional XLSX workbook of a report (`lt-report`). It is on the approved list in `CLAUDE.md` §2 and was added in M5 with the user's approval of 2026-12-17. Its dependencies, all inside the licence policy, are `zip` 9.9 (MIT), `zopfli` 0.8 (Apache-2.0), `typed-path` 0.13 (MIT or Apache-2.0), `zeroize` 1.9 and `zeroize_derive` 1.5 (Apache-2.0 or MIT), `constant_time_eq` 0.6 (CC0-1.0, MIT-0 or Apache-2.0) and `nix` 0.32 (MIT, not built on Windows). The SHA-256 used for the program hash in reports and the audit log is our own implementation of FIPS 180-4 (`lt-report`); it needs no crate.

`png` 0.18 (MIT or Apache-2.0) is used by `lt-gui` to write the screenshots of the Help pages as PNG files and to decode the pictures that are compiled into the program. It was added in M7 with the user's approval of 2026-12-17 (DECISIONS D-049). It was already in the dependency tree through `eframe`, so it adds no crate: its own dependencies are `bitflags`, `crc32fast`, `fdeflate`, `flate2` and `miniz_oxide`, all MIT or Apache-2.0 (`fdeflate` and `miniz_oxide` also Zlib).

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
