# Changelog

## [0.2.0] - Unreleased

### Security

- Upgraded `zip` from 8.1 to 9.9, clearing RUSTSEC-2026-0367, -0368, -0369,
  -0429, -0545, -0546, -0547 and -0548. `zip` is now built with only its
  `deflate` feature: a .docx uses Stored and Deflate, so the other codecs and
  AES are no longer compiled in, which also drops the `zstd` advisories.
- Reading a package is bounded by `ReadLimits` (by default 10 000 entries,
  512 MiB per part, 1 GiB in total). Each entry's read is capped, so an entry
  that inflates past its declared size cannot exhaust memory, and every part
  is held once rather than twice while the package opens.
- An embedded PNG is inflated no further than its header requires, and one
  declaring more than 100 megapixels is skipped. Rendering a page to PNG
  refuses an image larger than 100 megapixels instead of allocating it.
- PNG page renders no longer size a buffer from a JPEG header: a forged
  65535 x 65535 header could demand 17 GB.
- HTML and editable-HTML output no longer carry script from a document: a
  hyperlink whose scheme can run script (`javascript:`, `vbscript:`, `data:`)
  is emitted without its `href`, every `style` attribute is escaped, colours
  must be six-digit hex, and quotes are stripped from font names. A colour
  attribute such as `w:fill='0" onmouseover="…'` could previously add an
  event handler to the generated markup.

### Added

- `ReadLimits`, `OpcPackage::open_with_limits`,
  `OpcPackage::from_reader_with_limits`, `Document::open_with_limits` and
  `Document::from_bytes_with_limits`.
- `zavora_docx_pdf::raster::page_pixel_size` and `MAX_RENDER_PIXELS`.
- `Document::paragraph_at`, the paragraph at a body content index.

### Changed

- **Breaking:** `OpcError::Zip` wraps the `zip` 9 error type, and `OpcError` is
  `#[non_exhaustive]` with a new `LimitExceeded` variant.
- `Document::render_page_to_png` returns an error, not `Ok(None)`, when the
  page exists but is too large to rasterize at the requested dpi.
- `Document::insert_paragraph`, `Document::insert_table` and the matching
  `CT_Body` methods append when the index is past the end instead of
  panicking, as `insert_toc` and `add_page_background_at` already did
  (from #2).
- ZIP entries are written with the fixed 1980-01-01 timestamp, because the
  `time` feature of `zip` is no longer enabled.

### Fixed

- Relationship and content-type attribute values are unescaped on read. A
  hyperlink such as `https://example.com/?a=1&b=2` was written back as
  `&amp;amp;` and grew one level of escaping on every save.
- Relationship targets with `.` or `..` segments, such as Word's
  `../customXml/item1.xml`, resolve to their part.
- A table with zero columns no longer divides by zero (from #2).
- A relationship id of `rId4294967295` no longer overflows the id counter, and
  generated ids skip ones already in use.
- PNG dimensions whose product overflows `u32` no longer panic in debug builds.
- A table cell with a forged `gridSpan` (up to `u32::MAX`) no longer stalls
  layout in a loop over nonexistent columns, and a table without a grid infers
  at most 1000 columns instead of allocating one per claimed column.

## [0.1.4] - 2026-08-25

### Security

- Upgraded `quick-xml` to 0.41 to close the namespace-allocation and duplicate-
  attribute denial-of-service advisories.
- Migrated text and entity-reference handling to the hardened parser event model
  without losing escaped document-property content.

## [0.1.3] - 2026-08-14

### Added
- First coordinated Zavora release of the complete DOCX engine stack: OPC,
  OOXML, high-level document APIs, layout, PDF/PNG rendering, HTML/Markdown
  conversion, and the `rdocx` CLI.
- Preserved standalone WebAssembly bindings as an explicitly non-published
  package.

### Changed
- Raised the workspace MSRV to Rust 1.94.1.
- Moved release metadata and automation to the owned
  `zavora-ai/zavora-docx` repository while retaining upstream attribution.
