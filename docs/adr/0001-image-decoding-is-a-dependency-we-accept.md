# Image decoding comes from tiny-skia's `png-format`

Inserting an image needs a PNG decoder, and this repository's rule is "no new dependencies".
`tiny-skia` already ships one behind its default-on `png-format` feature, which this tree switches off
(`default-features = false, features = ["std", "simd"]`); enabling it adds `png`, `flate2`,
`miniz_oxide` and `fdeflate` — four pure-Rust crates with no C code and no runtime library, which is the
cheapest honest way to read a PNG. We take them.

**Considered Options**

- Run an external tool at import (`magick`, `pngtopnm`, `ffmpeg`) and keep a derived raw-RGBA cache next
  to the source. Zero build dependencies, but a runtime dependency on a program that is neither
  guaranteed to exist nor versioned, and a cache that has to be regenerated when it is missing or stale.
- Write the decoder: a PNG chunk parser plus a zlib inflate. That is a decompression implementation we
  would own and audit, to read a file format we did not invent.

**Consequences**

AGENTS.md's "no new dependencies" rule now carries an explicit carve-out for format codecs: one crate,
pure Rust, recorded in an ADR and registered in that rule. JPEG and WebP stay unsupported and are
refused with a message rather than transcoded.
