//! Documents built to break the reader.
//!
//! A .docx arrives from anywhere: a mail attachment, an upload, an agent's tool call. Each test
//! here hands the library one kind of hostile or degenerate input and checks that the answer is
//! an error or a bounded result, never a panic, an abort, or a loop that does not end.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::time::Duration;

use zavora_docx::{Document, Length, ReadLimits};
use zavora_docx_opc::OpcPackage;

/// A document with the parts a real one has: styles, a table, a header, a
/// footnote, a hyperlink whose URL needs escaping, and an image.
fn realistic_document() -> Vec<u8> {
    let mut doc = Document::new();
    doc.add_paragraph("Master Services Agreement")
        .style("Heading1");
    doc.add_paragraph("This agreement is made between the parties named below.");
    let mut table = doc.add_table(2, 2);
    if let Some(mut cell) = table.cell(0, 0) {
        cell.set_text("Party");
    }
    doc.set_header("Confidential");
    let footnote = doc.add_footnote("See schedule A.");
    let rel = doc.add_hyperlink_rel("https://example.com/terms?a=1&b=2");
    if let Some(mut para) = doc.paragraph_mut(1) {
        para.add_run("").footnote_ref(footnote);
        para.add_hyperlink_run("terms", Some(&rel), None);
    }
    doc.add_picture(
        &png_1x1(),
        "dot.png",
        Length::inches(1.0),
        Length::inches(1.0),
    );
    doc.to_bytes().unwrap()
}

/// A valid 1x1 RGB PNG.
fn png_1x1() -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0, 0, 0, 0]);
    };
    chunk(&mut out, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    // zlib stream of the single scanline [filter 0, r, g, b]
    chunk(
        &mut out,
        b"IDAT",
        &[
            0x78, 0x01, 0x01, 0x04, 0x00, 0xfb, 0xff, 0x00, 0xff, 0x00, 0x00, 0x03, 0x01, 0x01,
            0x00,
        ],
    );
    chunk(&mut out, b"IEND", &[]);
    out
}

/// The same package with `/word/document.xml` replaced.
fn with_document_xml(package: &[u8], xml: &[u8]) -> Vec<u8> {
    let mut pkg = OpcPackage::from_reader(std::io::Cursor::new(package)).unwrap();
    pkg.set_part("/word/document.xml", xml.to_vec());
    let mut out = std::io::Cursor::new(Vec::new());
    pkg.write_to(&mut out).unwrap();
    out.into_inner()
}

/// Open the bytes and use the document every way a reader would.
fn exercise(bytes: &[u8]) {
    if let Ok(mut doc) = Document::from_bytes(bytes) {
        let _ = doc.to_plain_text();
        let _ = doc.to_markdown();
        let _ = doc.to_html_fragment();
        let _ = doc.document_outline();
        let _ = doc.to_bytes();
    }
}

/// Run `work` on another thread and fail if it does not finish in time.
fn finishes_within(seconds: u64, work: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    finished
        .recv_timeout(Duration::from_secs(seconds))
        .expect("the work did not finish; a layout loop is likely");
}

#[test]
fn bytes_that_are_not_a_zip_are_an_error() {
    assert!(Document::from_bytes(b"not a zip at all").is_err());
    assert!(Document::from_bytes(&[]).is_err());
}

#[test]
fn a_truncated_package_is_an_error_not_a_panic() {
    let bytes = realistic_document();
    for len in (0..bytes.len()).step_by(97) {
        let result = catch_unwind(|| exercise(&bytes[..len]));
        assert!(result.is_ok(), "panicked on a package cut at {len} bytes");
    }
}

#[test]
fn damaged_document_xml_never_panics() {
    let package = realistic_document();
    let doc = OpcPackage::from_reader(std::io::Cursor::new(&package)).unwrap();
    let xml = doc.get_part("/word/document.xml").unwrap().to_vec();

    let mut failures = Vec::new();
    for at in (0..xml.len()).step_by(13) {
        // Cut the XML short, and separately corrupt one byte, at the same place.
        let mut corrupted = xml.clone();
        corrupted[at] = match corrupted[at] {
            b'<' => b'>',
            b'>' => b'<',
            b'"' => b'\'',
            _ => b'<',
        };
        for variant in [xml[..at].to_vec(), corrupted] {
            let bytes = with_document_xml(&package, &variant);
            if catch_unwind(AssertUnwindSafe(|| exercise(&bytes))).is_err() {
                failures.push(at);
            }
        }
    }
    assert!(failures.is_empty(), "panicked at XML offsets {failures:?}");
}

#[test]
fn an_entity_bomb_is_not_expanded() {
    let xml = br#"<?xml version="1.0"?>
<!DOCTYPE w:document [
  <!ENTITY a "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa">
  <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
  <!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;">
  <!ENTITY d "&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;">
  <!ENTITY e "&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;">
  <!ENTITY f "&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;">
]>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>&f;&f;&f;&f;&f;&f;&f;&f;</w:t></w:r></w:p></w:body>
</w:document>"#;
    let bytes = with_document_xml(&realistic_document(), xml);
    finishes_within(30, move || {
        if let Ok(doc) = Document::from_bytes(&bytes) {
            // 68 * 20^5 * 8 is 1.7 GB once expanded; unexpanded it is a handful of bytes.
            assert!(doc.to_plain_text().len() < 10_000);
        }
    });
}

#[test]
fn a_forged_grid_span_does_not_stall_layout() {
    // A table with no grid whose cells each claim u32::MAX columns.
    let cell = r#"<w:tc><w:tcPr><w:gridSpan w:val="4294967295"/></w:tcPr><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc>"#;
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl><w:tr>{}</w:tr></w:tbl><w:p/></w:body>
</w:document>"#,
        cell.repeat(4)
    );
    let bytes = with_document_xml(&realistic_document(), xml.as_bytes());
    finishes_within(30, move || {
        let doc = Document::from_bytes(&bytes).unwrap();
        doc.layout_json().unwrap();
        doc.to_pdf().unwrap();
    });
}

#[test]
fn a_zip_bomb_is_refused_within_the_limits() {
    let mut pkg = OpcPackage::from_reader(std::io::Cursor::new(realistic_document())).unwrap();
    pkg.set_part("/word/media/zeros.bin", vec![0u8; 8 * 1024 * 1024]);
    let mut out = std::io::Cursor::new(Vec::new());
    pkg.write_to(&mut out).unwrap();
    let bytes = out.into_inner();
    assert!(bytes.len() < 256 * 1024);

    let limits = ReadLimits {
        max_part_size: 1024 * 1024,
        ..ReadLimits::default()
    };
    let err = Document::from_bytes_with_limits(&bytes, limits)
        .err()
        .expect("the bomb should be refused");
    assert!(err.to_string().contains("too large"), "{err}");
    assert!(Document::from_bytes(&bytes).is_ok());
}

#[test]
fn a_forged_jpeg_header_does_not_take_the_renderer_down() {
    // SOI, then SOF0 claiming 65535 x 65535 pixels, then EOI.
    let jpeg = [
        0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0x03, 0x01, 0x11, 0x00,
        0xFF, 0xD9,
    ];
    let mut doc = Document::new();
    doc.add_paragraph("A picture follows.");
    doc.add_picture(
        &jpeg,
        "forged.jpg",
        Length::inches(1.0),
        Length::inches(1.0),
    );
    let png = doc.render_page_to_png(0, 72.0).unwrap();
    assert!(png.is_some());
    assert!(doc.to_pdf().is_ok());
}

#[test]
fn a_page_too_large_to_rasterize_is_an_error() {
    let mut doc = Document::new();
    doc.set_page_size(Length::inches(200.0), Length::inches(200.0));
    doc.add_paragraph("Billboard");
    let err = doc.render_page_to_png(0, 600.0).unwrap_err();
    assert!(err.to_string().contains("lower dpi"), "{err}");
    assert!(doc.render_page_to_png(0, 10.0).unwrap().is_some());
    assert!(doc.render_page_to_png(5, 10.0).unwrap().is_none());
}

#[test]
fn degenerate_page_geometry_still_lays_out() {
    for (width, height, margin) in [(0.0, 0.0, 0.0), (1.0, 1.0, 5.0), (8.5, 11.0, 6.0)] {
        finishes_within(60, move || {
            let mut doc = Document::new();
            doc.set_page_size(Length::inches(width), Length::inches(height));
            let m = Length::inches(margin);
            doc.set_margins(m, m, m, m);
            for i in 0..20 {
                doc.add_paragraph(&format!("Paragraph {i} with enough words to wrap a line."));
            }
            let _ = doc.layout_json();
            let _ = doc.render_page_to_png(0, 72.0);
            let _ = doc.to_pdf();
        });
    }
}

#[test]
fn a_table_with_no_columns_does_not_panic() {
    let mut doc = Document::new();
    doc.add_table(2, 0);
    doc.insert_table(0, 1, 0);
    let bytes = doc.to_bytes().unwrap();
    assert_eq!(Document::from_bytes(&bytes).unwrap().table_count(), 2);
}

#[test]
fn inserting_past_the_end_appends() {
    let mut doc = Document::new();
    doc.add_paragraph("first");
    doc.insert_paragraph(99, "last");
    doc.insert_table(usize::MAX, 1, 1);
    assert_eq!(doc.content_count(), 3);
    assert_eq!(doc.paragraphs()[1].text(), "last");
    assert_eq!(doc.table_count(), 1);
}

#[test]
fn a_hyperlink_url_survives_save_and_reopen() {
    let bytes = realistic_document();
    let reopened = Document::from_bytes(&bytes).unwrap();
    let mut again = Document::from_bytes(&bytes).unwrap();
    let twice = Document::from_bytes(&again.to_bytes().unwrap()).unwrap();
    let urls = |doc: &Document| -> Vec<String> {
        doc.links()
            .into_iter()
            .filter_map(|link| link.url)
            .collect()
    };
    assert_eq!(urls(&reopened), vec!["https://example.com/terms?a=1&b=2"]);
    assert_eq!(urls(&twice), urls(&reopened));
}

#[test]
fn html_output_carries_no_script_from_the_document() {
    let mut doc = Document::new();
    doc.add_paragraph("Links: ");
    for url in [
        "javascript:alert(1)",
        "JaVa\tScRiPt:alert(2)",
        "data:text/html,<script>alert(3)</script>",
        "https://example.com/ok",
    ] {
        let rel = doc.add_hyperlink_rel(url);
        doc.paragraph_mut(0)
            .unwrap()
            .add_hyperlink_run("link", Some(&rel), None);
    }
    let html = doc.to_html_fragment();
    let lower = html.to_ascii_lowercase();
    assert!(!lower.contains("javascript:"), "{html}");
    assert!(!lower.contains("script:"), "{html}");
    assert!(!lower.contains("data:text/html"), "{html}");
    assert!(html.contains(r#"href="https://example.com/ok""#), "{html}");

    // Formatting values written with single-quoted attributes can hold a double
    // quote; none may close the style attribute they are copied into.
    let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:shd w:val="clear" w:fill='000000" onmouseover="alert(4)'/></w:pPr>
      <w:r>
        <w:rPr><w:rFonts w:ascii='Arial" onclick="alert(5)'/><w:color w:val='red" onfocus="alert(6)'/></w:rPr>
        <w:t>styled</w:t>
      </w:r>
    </w:p>
  </w:body>
</w:document>"#;
    let bytes = with_document_xml(&realistic_document(), xml.as_bytes());
    let doc = Document::from_bytes(&bytes).unwrap();
    for html in [doc.to_html_fragment(), doc.to_editable_html()] {
        // The injected text may survive as inert characters inside the CSS value;
        // what must not appear is an attribute of its own.
        for handler in ["onmouseover=\"", "onclick=\"", "onfocus=\""] {
            assert!(!html.contains(handler), "{handler} escaped into {html}");
        }
        assert!(html.contains("styled"));
    }
}
