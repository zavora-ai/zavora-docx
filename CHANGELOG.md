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
- `Document::set_header_with_fields` and `set_footer_with_fields`: `{{PAGE}}`
  and `{{NUMPAGES}}` in the text become `PAGE` and `NUMPAGES` fields.
- `Document::update_toc_page_numbers`, which sets the page numbers of a table
  of contents from the current layout.
- `Paragraph::comment_text`, which marks text the paragraph already contains
  as a comment's range (splitting runs at its edges) without adding text.
- `ImageFormat` and `image_dimensions`: an image's format and pixel size from
  its header (PNG, JPEG, GIF, BMP; TIFF format only).
- `PicProps::description`, the picture's alternative text (`wp:docPr/@descr`).
- `Document::comment_ids`, `Document::bookmarked_text`,
  `Document::cross_reference`, `Paragraph::cross_reference_showing` and
  `CT_Bookmark::cross_reference_xml_showing`.
- `Chart::to_part_bytes_with_data` and `Chart::sheet_xml`;
  `CT_Body::content_to_xml` and `CT_Body::content_from_xml`;
  `settings::COMPAT_WORD_2013`; `raw_xml::escape_xml` is public.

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
- **Breaking:** `RunContent` has a `Raw` variant. Run children the model does
  not interpret (field characters, field instructions, comment and note marks,
  symbols, alternate content) are kept in place among the run's content
  instead of being moved after it or dropped, so an exhaustive `match` on
  `RunContent` needs the new arm.
- **Breaking:** `PicProps` has a `description` field; a struct literal needs
  `..Default::default()` or the field.
- **Breaking:** `CT_Styles`, `CT_Numbering`, `CT_Footnotes` and `CT_Settings`
  have an `extra_namespaces` field, the namespace declarations of the part's
  root as read, so a struct literal of one needs the field.
- New documents declare Word 2013 compatibility (`w:compat`, mode 15), so Word
  opens them without "Compatibility Mode". An opened document keeps its own
  setting.
- `insert_toc` writes each entry's text and its page number from the layout
  (`TOC \o "1-N" \h \z \u`, unique `_Toc` bookmarks), refreshed again on save,
  and no longer sets `w:updateFields`, so Word does not ask to update fields
  on open.
- `settings.xml` children are written in schema order, with the namespaces
  they use; track changes is written as `w:trackRevisions` (`w:trackChanges`
  is still read).
- Footnote and endnote paragraphs start with their reference mark
  (`w:footnoteRef`, `w:endnoteRef`), as Word writes them.
- `set_theme` writes all twelve colour-scheme slots (unset accents keep the
  Office defaults) and escapes font names.
- `set_line_numbering` replaces an earlier setting instead of adding a second
  `w:lnNumType`, accepts only Word's restart values, and counts by at least 1.
- `embed_image` takes the format from the image bytes rather than the file
  name, and `add_chart` embeds the chart's data as a workbook
  (`word/embeddings/Microsoft_Excel_WorksheetN.xlsx`) with cell ranges that
  match it, so Word's "Edit Data" opens it.
- `append`, `append_with_break` and `insert_document` bring what the other
  document's body refers to: pictures, charts, embedded objects and
  hyperlinks are copied in under new relationship ids, comments, footnotes and
  endnotes under new ids, and bookmarks whose names are taken are renamed with
  their references. Headers, footers and the other document's last section
  settings are still not copied, and a comment from the other document's file
  keeps its text but not its formatting.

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
- Saving a document Word wrote no longer corrupts it. The root namespace
  declarations of `styles.xml`, `settings.xml`, `numbering.xml` and
  `footnotes.xml` (`w14`, `w15`, `m`, `v`, `o`, ...) were dropped while their
  prefixes stayed in use, so Word reported unreadable content even for a file
  opened and saved unchanged.
- Opening a document and saving it again kept neither field characters nor
  comment marks inside runs (`w:fldChar`, `w:instrText`, `w:commentReference`
  were moved after the run's text or lost), which broke every complex field
  and orphaned comments.
- Adding a comment to an opened document no longer drops the comments,
  threading and people the file already had.
- Text is escaped wherever markup is built from it: bookmark names, field
  instructions and results, form-field names, defaults and options,
  tracked-change authors and text, watermark text, theme fonts, run effect
  colours and comment authors. A `&`, `<` or `"` in any of them made Word
  refuse the file.
- Text read from `w:t`, `wp:docPr` and hyperlink attributes is unescaped
  once: `&apos;` no longer grows into `&amp;apos;` on each save.
- An image added to an opened file no longer overwrites a media part when the
  file's media numbers have gaps, and every drawing gets a unique `wp:docPr`
  id.
- A chart added to an opened file no longer overwrites an existing chart part
  when the file's chart numbers have gaps.
- A chart's cell references (`c:f`) and number formats (`c:formatCode`) are
  element text, as the schema requires, not `val` attributes.
- A cross-reference shows the bookmarked paragraph's text, not the bookmark
  name, until Word updates the field.
- Merging a document whose body has pictures, links, comments or notes no
  longer writes references to parts and ids that do not exist in the result;
  Word reported such a merge as unreadable.
- A `{{PAGE}}` placeholder in a header or footer set with the `_with_fields`
  setters renders as the page number in PDF and PNG output, and a table of
  contents is no longer blank in them.
- Layout measures tab stops from the margin, not from the paragraph's indent,
  and a right or centre tab aligns the text after it at the stop; a tab no
  longer counts as 36 pt when the line's width is computed. Table of contents
  page numbers now line up at the right margin in PDF and PNG output.
- Text is shaped without standard ligatures, as Word lays it out by default. A
  ligature such as Carlito's `ti` left fewer glyphs than characters, and line
  breaking then dropped or repeated letters ("Subsection" drawn as
  "Subsection d", "paragraph" as "aragraph") in PDF and PNG output.
- Footnote text is laid out word after word; every word of a footnote was drawn
  at the same position. Notes added since the document was last saved are
  rendered too.
- Each paragraph and table is laid out at the width of the section it belongs
  to. Layout used the previous section's page size (the last section's, for
  the first section), so text in a landscape section wrapped at the portrait
  width, and the reverse.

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
