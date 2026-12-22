# Dependencies

The conventions put dependency reasons here, not in the README. `Cargo.lock` is committed.

| Crate | Source | Why |
|---|---|---|
| `deflate` | git, `dobbo-ca/deflate-rs`, rev `211232f` | inflate and zlib decoding with limits and cancellation. It only decodes; the encoder is in-crate (`src/filter/goflate`) because Go's output must be reproduced byte for byte |
| `jpeg` | git, `dobbo-ca/jpeg-rs`, rev `cf437ee` | the image types `src/filter/gojpeg.rs` returns (`Gray`, `YCbCr`, `Rgba`, `Cmyk`, `Rect`, `Subsample`), the error type behind `Error::Jpeg`, and the encoder the tests build JPEGs with. The decode itself is the in-crate port of Go's `image/jpeg` |
| `rayon` | crates.io, `=1.12.0` | the worker pool, justified in [threading.md](threading.md) |

Both git dependencies are public GitHub repositories, fetched once in the `deps` stage of
`.github/ci/Dockerfile`; every later step builds offline.
There is no `cc`, `bindgen` or `-sys` crate, and no FFI. The separate fuzz crate (`tests/fuzz`)
adds `libfuzzer-sys`, which the conventions allow there only.

NFC (the Unicode normalization that Go applies before it reverses right-to-left text) is not a
crate: it is ported into `src/form/nfc.rs` and `src/form/nfc_tables.rs` from
golang.org/x/text/unicode/norm v0.43.0, BSD-3-Clause (NOTICE). Accepted in review: 2760 lines, of
which 2148 are converted tables.

The Go side of the parity harness has no private imports: pdf-go's non-test sources and the public
modules they build with are vendored under `tests/parity/go` ([parity.md](parity.md)).

Form export and fill, and the TrueType parser, subsetter and embedding that the fill needs
(`src/form`, `src/font`), add no crate. Roboto 2.137 (`src/font/Roboto-Regular.ttf`, Apache-2.0,
NOTICE) is embedded; do not update it, as Roboto 3.x is under another licence.
