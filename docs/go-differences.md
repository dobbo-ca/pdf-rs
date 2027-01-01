# Differences from pdf-go

pdf-rs keeps pdf-go's behaviour where byblos can see it: the same output bytes, the same error
class, the same limit rules. The parity job ([parity.md](parity.md)) checks that on a large
corpus. This page lists where the Rust API or behaviour differs on purpose, and what is known not
to match yet.

## Refused input

- **`/Encrypt` that is not an indirect reference.** pdf-go ignores a dictionary written directly in
  the trailer and reads the file as if it is not encrypted, so a write can drop `/Encrypt` and keep
  the ciphertext. pdf-rs refuses the file (`Error::UnsupportedEncryption`).
- **An object number of 2^63 - 1.** A repair can find one. No number is left for a new object: Go's
  next number wraps to a negative one. pdf-rs refuses the file (`Error::XRefObjectRange`), and also a
  file with object 2^63 - 2 when a new object is added.

## Output

- **Generations over 65535.** pdf-go writes the third field of the xref stream with 2 bytes and lets
  a larger generation (of a repaired file) overflow it, which shifts every row behind it. pdf-rs
  widens the field (and the second one) to the largest value. Other files have the same bytes.

## API

- **Bytes in, bytes out.** Go takes an `io.ReadSeeker` and writes to an `io.Writer`; pdf-rs takes
  `&[u8]` and returns `Vec<u8>`. There is no file I/O in the crate.
- **No `context.Context`.** Every long call takes `cancel: &AtomicBool` and returns
  `Error::Cancelled`. There are no `ProgressOptions`.
- **One config.** `Config { limits, cmd }` replaces `*model.Configuration`. The fixed Go settings
  (relaxed validation, no link validation, object and xref streams on write, optimize on,
  `DecodeAllStreams` off, empty passwords) are constants. Only `Cmd::{Validate, AddProperties,
  ListProperties}` exist.
- **Accessors.** Go returns the map stored in the table, so writes through it persist. Rust has
  `*_mut` accessors for those sites (`catalog_mut`, `dereference_dict_mut`, `entry_mut`).
  `dereference_stream_dict` returns an owned clone that shares the `Bytes`. `page_dict` returns
  copies; `InheritedPageAttrs::resources_owner` names the ancestor page tree node whose
  `/Resources` the page inherits (Go returns that node's map, xreftable.go:2164-2170), so a
  change to inherited resources goes through `dereference_dict_mut` on it.
- **Image.** `extract_image` returns `Option<Image { data, file_type }>`; `Some` always, because
  Go returns a nil image only together with an error.
- **Lazy image streams.** `api::read_lazy(Arc<Vec<u8>>, ..)` is pdf-go's `WithLazyImageStreams`
  (pdf-go 9a5424da, after the 113d693 port base). Go opts in through a context value and keeps the
  `io.ReadSeeker`; pdf-rs opts in by entry point and keeps the shared input, so a lazy document
  always has its source. Image streams (`/Subtype /Image`, unencrypted, positive known `/Length`)
  keep only their offset and length; the read charges the declared length to the object read
  budget and `max_stream_total_bytes`, and `api::load_stream_raw` or any image decode copies the
  bytes out under `max_stream_bytes` and the ledger. Differences: `extract_image` also loads an
  unfiltered image (Go, extract.go:483, renders from the nil bytes), and `optimize_xref_table`
  refuses a lazy document in which a stream was deferred (Go hashes unloaded bytes as empty and
  can merge distinct images); a lazy read that deferred nothing optimizes as an eager one.
  Writing a lazy document fails as in Go.
- **Errors.** One `Error` enum with a predicate for each `errors.Is` of Go, and `Error::class()`
  for the stable token. A validation error does not keep the object number Go puts in the message.
  `Display` gives Go's `err.Error()` text for sentinels (`page not found`), untyped `fmt.Errorf`
  errors (`wrong type <<nil>>`, keeping each Go site's `%v` or `%T` verb) and
  `dereferenceDictTypeError` (`obj#3 gen#0: expected types.Dict, got types.StreamDict`); the
  other variants keep a `pdf: ` prefix.
- **MD5.** `pdf::crypto::md5(&[data])` is Go's `md5.Sum(data)` (for a document `/ID`). It takes
  no `Limits`, unlike the rest of the API: it allocates nothing and cannot fail.
- **Go panics.** A site where Go panics returns `Error::Panic`. The library is written not to panic on
  any input (see [safety.md](safety.md)).

## Limits and memory

- The `%v` text of an object in an error message (`wrong type <...>`) is cut after 64 KiB and ends in
  `...`; Go prints it whole. Shorter text is identical.
- Limit fields are unsigned. Go's negative `MaxDecodeBytes` ("unlimited") cannot be written; a
  value over `i64::MAX` is clamped to it.
- `max_alloc` and `max_threads` are new, and `Error::Alloc` and `Error::OutOfMemory` are Rust-only
  classes (`limit/alloc`, `oom`). Go never answers them. [limits.md](limits.md) has the rest.
- `max_recursion_depth` above 256 (`config::MAX_RECURSION_DEPTH_CEILING`, the parser's `MAX_NESTING`) acts as 256,
  because the native recursions (page tree, outlines, number trees, forms, optimize, write) share a fixed stack
  where Go's grows. The error stays `Sentinel::MaxRecursionDepth`. The defaults are unaffected.
- A stream read without a length charges the object read budget for every byte up to `endstream`.
  Go charges the data without the end of line bytes at its end, so a stream of newlines costs
  nothing each time it is read. `max_stream_total_bytes` counts as Go does.
  A read that finds no `endstream` is charged too; Go charges nothing and reads the rest of the
  input again for each such stream it repairs. A damaged file with many of them ends in
  `object read budget exceeded` here.
- The repair of a cross-reference table ends at the first `object read budget exceeded`. Go skips
  that object and scans on, and the read fails with the same error later.
- `Error::Alloc`, `Error::OutOfMemory` and `Error::Cancelled` never start a repair: it cannot find
  the objects in object streams, so they would be lost without an error.
- The walk that marks the objects of a duplicate font or image counts a direct dictionary or array as a level of
  `max_recursion_depth`, as the comparison of two objects does. Go counts only the references, so a graph of deeply
  nested direct objects is `Sentinel::MaxRecursionDepth` here, and so is a long chain of references that sit in direct
  arrays or dictionaries (at the default of 100, more than 50 objects `<< /N [n 0 R] >>` in a row; Go takes 100).
- A qualified resource name (`Fm0.Fm1.Im0`) in an error message of the optimizer is cut after 4 KiB and ends in
  `...`; Go prints it whole.
- Validation also limits the stack of the levels that all its recursions have open together
  (`MAX_NESTED_STACK`, 1568 KiB at a fixed cost per level of 1 to 3.75 KiB), with the same error: one
  kind of graph can nest in another (a page tree, its resources, a form in them, its annotations'
  actions), each within its own limit. At the default depth limit the graphs that can nest stay below it.
- Go's cumulative decode budget counts slice capacity, not length. pdf-rs models Go's capacity
  (`src/gocap.rs`: `bytes.Buffer` growth, `roundupsize`) so the same stream trips the same limit.

## Time, randomness and order

- **Clock.** `WriteEnv` carries the time. `Default` reads the system clock in UTC; Go uses the
  local zone. There is no zone database. Parity pins the clock to 2000-01-01T00:00:00Z.
- **Randomness.** `WriteEnv` carries the random source: `/dev/urandom` by default (Unix only, no
  Windows), used for the AES initialisation vectors of the encrypted write fallback and the
  subset prefix of a font that a form fill embeds. Parity pins it to byte `i mod 256` per request.
- **Map order.** Go randomises map iteration, so some of its output (object order in the write
  fallback, resource dictionary order, file identifiers) varies from run to run. pdf-rs always
  visits `BTreeMap`s in sorted order, which is one execution Go allows. The oracle's Go side
  carries a patch that sorts those loops, and runs twice to prove it found them all
  ([parity.md](parity.md), Determinism).

## Ported inside the crate

Where Go's output is bit-exact, the Go algorithm is ported rather than replaced with a library
that would differ:

- the Flate encoder (Go's `compress/flate` levels 1, 6 (default) and 9, and `compress/zlib`), because PNG IDAT
  chunk boundaries and the encode parity follow Go's `Write` calls; deflate-rs only decodes;
- Go's `image/jpeg` decoder (entropy decode, IDCT and colour handling; jpeg-rs's libjpeg-style
  entropy decoder differs from Go on corrupt data, so jpeg-rs only supplies the image types, `Error::Jpeg` and the test encoder), the
  `encoding/gob` encoder and decoder subset for the CMYK path, the PNG writer, the TIFF writer
  (hhrutter/tiff), and the crypto primitives (MD5, RC4, AES, SHA-2).

DCT status: `src/filter/gojpeg.rs` ports Go 1.27 `image/jpeg` end to end (marker loop, Huffman
tables and decode, baseline and progressive scans, restarts, IDCT, colour conversion) and never
calls jpeg-rs to decode. CMYK and Adobe YCCK JPEGs, and Go's non-standard ("flex") sampling
factors, decode exactly as Go does, with Go's `FormatError`/`UnsupportedError` text and classes
`jpeg/format`/`jpeg/unsupported`; none of them is a known gap.

## Validation

- **`GoTo3DView` target.** The action checks that its target annotation (`TA`) is a 3D annotation
  before it validates that annotation, not after. In Go the target can be the widget that holds the
  action, which overflows the stack. A valid file gives the same result; an invalid one can name
  another entry in its error.
- **Outline cycles.** The repair of an item list can link an item to one that leads back to it. Go
  then walks the cycle for ever; here the outline is removed, as for other items that cannot be
  repaired.
- **Shared masks.** An image that other images share as `Mask`, `SMask` or `Alternates` is
  validated once per pass (again on a deeper path, for the depth limit). Go validates it once per
  path to it, which doubles with each level.
- **Repairs.** Relaxed validation drops a name tree node, an appearance, a page label tree or a font
  that fails. It never does so because the call was cancelled or `max_alloc` was reached: the call
  fails.

## Fonts

- One font, the embedded Roboto (pdf-go's copy), is installed into a process-wide in-memory
  repository. There is no font directory, no gob file, no user font and no name sanitising, and
  Roboto is there under every configuration (Go has none with a stateless configuration).
- `TTFLight` is shared by reference, so there is no clone, and its maps cannot be nil.
- Reversing right-to-left text runs Go's NFC pass first, from a port of
  golang.org/x/text/unicode/norm (`src/form/nfc.rs`, Unicode 17.0.0, the tables that Go 1.27
  builds; a Go before 1.27 builds older ones). Accepted in review: 612 lines of code and tests
  and 2148 lines of converted tables, from x/text v0.43.0, BSD-3-Clause (NOTICE).
- `prep_bytes` and `word_wrap` refuse a text over 1 MiB (Go has no cap), and report an unknown
  font or a missing font name with the class `Corrupt`.
- The subsetter takes the font bytes, not a font name, and refuses a rebuilt `glyf` over the
  table cap while it builds it (Go refuses it when it writes the font). It checks the cancel flag
  for every glyph.
- A parse error has the class `Corrupt`, ending in `invalid font data` where Go wraps
  `ErrInvalidFontData`.
- Deliberate difference: when an embedded font is updated, `Length1` is the length of the new
  stream. pdf-go keeps the old value, so a filled font file states the length of the empty
  subset, and a viewer reads the TrueType font by that key. The parity dump sets `Length1` on
  the Go side to the content length; no other key is changed.
- Only Type 0 fonts without a script are built. There is no TrueType, core or CJK font
  dictionary, and no rebuild of an existing Type 0 dictionary.
- Go marks every error of inspecting a font dictionary in `UpdateUserfonts` as
  `ErrCorruptFontDict`; here a failed dereference keeps only its own class.
- Where two CJK scripts share an encoding, `script_for_encoding` takes the first of its table
  (Go's answer is random).

## Known gaps

- **CCITT.** `K > 0` is unsupported, with the same error class as Go.
- **Not reviewed in detail** (design.md section 16): the segmentation of the LZW, ASCII85 and
  CCITT readers for the capacity model, and the exact gob type-descriptor bytes. The parity `.cap`
  and golden outputs settle them.

## Form export

`src/form` ports `ExportForm` (export.go) with the helpers of form.go, `primitives/date.go` and
`FieldFlags` that it uses. `Cmd::FillFormFields` is the command of the Go `FILLFORMFIELDS`; it
changes nothing in the read, validate and optimize passes here.

- **`inheritedV` and `inheritedDV`.** Go recurses up the `Parent` chain with no depth or cycle
  check, so a parent cycle overflows its stack. Here the walk is iterative and uses the same cycle
  guard (`FormFieldVisit`) and recursion limit as the other walks up the field tree.
- **Names.** Go keeps the bytes of a radio button name; here an option, a default or a value that is
  not UTF-8 gets U+FFFD for the bad bytes.
- **Radio options without `Opt`.** The appearance states other than `Off` of a widget come from a
  Go map in random order; here they are in byte order. The parity op prints them sorted.
- **Header.** `version` is `pdf-rs` and the crate version, and `creation` is the time of the
  `WriteEnv` clock in the layout `2006-01-02 15:04:05 MST`. `id` is always empty.
- **Model.** `Form.Pages` and `Form.FileName` (set by other Go functions, not by the export) and
  the JSON tags are not modelled; a caller writes JSON from the fields.

## Form fill

`src/form/fill.rs` ports `FillForm`, `RemoveSignature` and `dropFormRights`; `da.rs`,
`ap_text.rs` and `ap_choice.rs` make the fonts and the appearance streams.

- **Typed form.** Go reads the values from JSON (`FillDetails`); `fill_form` takes the `Form` that
  `export_form` returns, so the nil guards of Go's JSON path have no counterpart. A field without
  an entry is left alone, as in Go.
- **Not filled.** Images and `NeedAppearances` are not ported.
- **Map order.** Go picks the `CalcCheckBoxASNames` states, the radio state of `fillRadioButtons`
  and the legacy radio match in map order. Here a dictionary iterates in byte order: the greatest
  key other than `Off` for `CalcCheckBoxASNames` (default `Yes`), the first for
  `fillRadioButtons`, the first decoded match for the legacy match. A `FillFonts` key that matches
  the font of a `DA` by prefix is the first in byte order, and the Roboto object of the document
  that an update reuses is the one of the lowest number.
- **Radio state names that are not UTF-8.** The export gives such a name with U+FFFD, so the fill takes that text
  for the state it came from. If it is the text of the current `V`, nothing changes. Else the first state with that
  text is chosen, if no state has exactly that name. Two states with the same text cannot be told apart. Go compares
  the bytes.
- **The form font cache.** Go's `CacheFormFonts` writes `FormFontObjects`, which the fill never
  reads: `ensureUTF8FormFont` reads the `FontObjects` of the optimization. So the optimization
  keeps only the Roboto object of `FontObjects` on the context, and `cache_form_fonts` is still
  dropped. It registers a font once, however many names refer to it, and takes the cancel flag.
- **Appearance streams.** A stream over 16 MiB is an error (Go has no cap). An existing appearance
  is rewritten only if its filter is Flate or it has none; another filter is
  `Error::UnsupportedFilter` (Go encodes it).
- **Font size.** A `DA` size written as a Go hexadecimal float is an error.
- **Aliasing.** Go changes the field dictionary in place. Here `fill_field` works on a copy and
  stores it back only if it changed; a kid that is a reference is changed in the table, a direct
  kid in the copy. A field that is its own kid does not see its own change mid-walk.
- **Pages.** The widgets of a page come from `vstate.page_annots`, so the loop visits only pages
  that have annotations and allocates nothing per page of the document.
- **`RemoveSignature` without a form.** Go sets a nil form into `AcroForm`; here an empty direct
  dictionary.
- **Missing `FT`.** The error text omits the dictionary.

## Not ported

Everything byblos never calls: the CLI, signing, images, and creating forms
(form export and fill are ported),
stamps and watermarks, n-up, booklets,
merging, page edits, bookmarks, attachments, fonts beyond the embedded Roboto, creating or changing
encryption, non-empty passwords, configuration files. [scope.md](scope.md) lists them with the
reason.
