//! What Microsoft Word needs from a saved document, and what a save-and-reopen must keep.
//!
//! Each test is named for one defect a practical test in Word found: a placeholder written
//! as text instead of a field, a table of contents that was blank, a comment that duplicated
//! the text it marked, markup that broke on a quote or an ampersand, and content a second
//! save lost.

use std::io::{Cursor, Read};

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;
use zavora_docx::{Document, ImageFormat, Length, PicProps, image_dimensions};

/// Text with every character XML escapes.
const SPECIAL: &str = r#"R&D <beta> "quoted" 'single'"#;

/// The named part of a saved package, as text.
fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).expect("package");
    let mut file = zip
        .by_name(name)
        .unwrap_or_else(|_| panic!("no part {name}"));
    let mut text = String::new();
    file.read_to_string(&mut text).expect("utf-8 part");
    text
}

/// Every XML part of a saved package parses, and every prefix it uses is declared.
fn assert_well_formed(bytes: &[u8]) {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).expect("package");
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).expect("entry");
        let name = file.name().expect("entry name").to_string();
        if !(name.ends_with(".xml") || name.ends_with(".rels")) {
            continue;
        }
        let mut xml = String::new();
        file.read_to_string(&mut xml).expect("utf-8 part");
        let mut reader = NsReader::from_str(&xml);
        loop {
            match reader.read_resolved_event() {
                Ok((ResolveResult::Unknown(prefix), _)) => panic!(
                    "{name}: undeclared prefix {}",
                    String::from_utf8_lossy(&prefix)
                ),
                Ok((_, Event::Start(e) | Event::Empty(e))) => {
                    for attr in e.attributes() {
                        let attr = attr.unwrap_or_else(|err| panic!("{name}: {err}"));
                        if let (ResolveResult::Unknown(prefix), _) =
                            reader.resolver().resolve_attribute(attr.key)
                        {
                            panic!(
                                "{name}: undeclared attribute prefix {}",
                                String::from_utf8_lossy(&prefix)
                            );
                        }
                        attr.normalized_value(quick_xml::XmlVersion::default())
                            .unwrap_or_else(|err| panic!("{name}: {err}"));
                    }
                }
                Ok((_, Event::Text(t))) => {
                    t.decode().unwrap_or_else(|err| panic!("{name}: {err}"));
                }
                Ok((_, Event::Eof)) => break,
                Ok(_) => {}
                Err(err) => panic!("{name}: {err} at {}", reader.buffer_position()),
            }
        }
    }
}

/// A PNG header for an image `width` x `height` pixels: enough for size detection and for
/// the format a package part gets.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    data.extend_from_slice(&width.to_be_bytes());
    data.extend_from_slice(&height.to_be_bytes());
    data.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
    data
}

#[test]
fn page_placeholders_in_headers_and_footers_become_fields() {
    let mut doc = Document::new();
    doc.add_paragraph("Body");
    doc.set_header_with_fields("Draft {{PAGE}}");
    doc.set_footer_with_fields("Page {{PAGE}} of {{NUMPAGES}}");
    let bytes = doc.to_bytes().unwrap();

    let footer = part(&bytes, "word/footer1.xml");
    assert!(!footer.contains("{{"), "{footer}");
    assert!(footer.contains(r#"w:instr=" PAGE ""#), "{footer}");
    assert!(footer.contains(r#"w:instr=" NUMPAGES ""#), "{footer}");
    assert!(
        footer.contains(">Page </w:t>") && footer.contains("> of </w:t>"),
        "{footer}"
    );
    let header = part(&bytes, "word/header1.xml");
    assert!(header.contains(r#"w:instr=" PAGE ""#), "{header}");

    // The plain setters still write what they are given.
    let mut doc = Document::new();
    doc.set_footer("{{PAGE}}");
    let footer = part(&doc.to_bytes().unwrap(), "word/footer1.xml");
    assert!(footer.contains("{{PAGE}}"), "{footer}");
}

#[test]
fn table_of_contents_entries_are_text_with_layout_page_numbers() {
    let mut doc = Document::new();
    doc.add_paragraph("Alpha").style("Heading1");
    doc.add_paragraph("First page.");
    doc.add_paragraph("Beta")
        .style("Heading1")
        .page_break_before(true);
    doc.add_paragraph("Second page.");
    assert_eq!(doc.insert_toc(0, 3), 2);

    let text = doc.to_plain_text();
    assert!(text.contains("Alpha\t1"), "{text}");
    assert!(text.contains("Beta\t2"), "{text}");

    // Saved, the entries are a TOC field with PAGEREFs to bookmarks on the headings.
    let bytes = doc.to_bytes().unwrap();
    assert_well_formed(&bytes);
    let body = part(&bytes, "word/document.xml");
    assert!(body.contains(r#"TOC \o "1-3" \h \z \u"#), "{body}");
    assert!(body.contains(r#"<w:hyperlink w:anchor="_Toc1">"#), "{body}");
    assert!(body.contains(r#"w:name="_Toc2""#), "{body}");
    assert_eq!(body.matches("PAGEREF _Toc").count(), 2);
    assert!(
        !part(&bytes, "word/settings.xml").contains("updateFields"),
        "Word asks before updating fields on open; the numbers are already set"
    );

    // Reopened, the text and numbers are still there, and a second TOC gets new bookmarks.
    let mut reopened = Document::from_bytes(&bytes).unwrap();
    assert!(reopened.to_plain_text().contains("Beta\t2"));
    assert_eq!(reopened.insert_toc(0, 1), 2);
    let body = part(&reopened.to_bytes().unwrap(), "word/document.xml");
    assert!(body.contains(r#"w:name="_Toc3""#), "{body}");
    assert!(body.contains(r#"w:name="_Toc4""#), "{body}");
}

#[test]
fn update_toc_page_numbers_follows_later_edits() {
    let mut doc = Document::new();
    doc.add_paragraph("Alpha").style("Heading1");
    doc.insert_toc(0, 1);
    assert!(doc.to_plain_text().contains("Alpha\t1"));
    // Push the heading to page 2: the saved file and the renders show 2.
    doc.paragraph_mut(2).unwrap().page_break_before(true);
    let text = doc.to_plain_text();
    assert!(
        text.contains("Alpha\t1"),
        "unchanged until laid out again: {text}"
    );
    assert_eq!(doc.update_toc_page_numbers().unwrap(), 1);
    assert!(doc.to_plain_text().contains("Alpha\t2"));
}

#[test]
fn comment_text_marks_existing_text_without_duplicating_it() {
    let mut doc = Document::new();
    doc.add_comment(1, "Ana", "Check the figure");
    doc.add_paragraph("Revenue grew ")
        .add_run("eight percent")
        .bold(true);
    let mut para = doc.paragraph_mut(0).unwrap();
    assert!(para.comment_text(1, "grew eight"));
    assert!(!para.comment_text(1, "absent"));
    assert_eq!(para.text(), "Revenue grew eight percent");

    let bytes = doc.to_bytes().unwrap();
    assert_well_formed(&bytes);
    let body = part(&bytes, "word/document.xml");
    let start = body.find("commentRangeStart").unwrap();
    let end = body.find("commentRangeEnd").unwrap();
    let marked: String = body[start..end]
        .split("<w:t")
        .skip(1)
        .filter_map(|t| {
            t.split_once('>')
                .and_then(|(_, rest)| rest.split_once("</w:t>"))
        })
        .map(|(text, _)| text)
        .collect();
    assert_eq!(marked, "grew eight");
    assert!(body.find("commentReference").unwrap() > end);

    let reopened = Document::from_bytes(&bytes).unwrap();
    assert_eq!(
        reopened.paragraphs()[0].text(),
        "Revenue grew eight percent"
    );
}

#[test]
fn image_format_and_size_come_from_the_bytes() {
    assert_eq!(image_dimensions(&png(640, 400)), Some((640, 400)));
    assert_eq!(ImageFormat::detect(&png(1, 1)), Some(ImageFormat::Png));
    assert_eq!(ImageFormat::detect(b"<svg/>"), None);

    // A PNG named .jpg is stored as a PNG; a second image never replaces the first.
    let mut doc = Document::new();
    let first = doc.embed_image(&png(2, 1), "chart.jpg");
    let second = doc.embed_image(&png(1, 2), "chart.png");
    assert_ne!(first, second);
    let bytes = doc.to_bytes().unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes[..])).unwrap();
    let media: Vec<String> = zip
        .file_names()
        .filter_map(Result::ok)
        .filter(|n| n.starts_with("word/media/"))
        .map(|n| n.to_string())
        .collect();
    assert_eq!(media.len(), 2, "{media:?}");
    assert!(media.iter().all(|n| n.ends_with(".png")), "{media:?}");
    assert!(zip.by_name("word/media/image1.png").is_ok());
}

#[test]
fn media_names_taken_in_an_opened_file_are_not_reused() {
    let mut doc = Document::new();
    doc.embed_image(&png(1, 1), "a.png");
    doc.embed_image(&png(1, 1), "b.png");
    let bytes = doc.to_bytes().unwrap();
    // Remove image1 so the count of media parts no longer names a free number.
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes[..])).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..zip.len() {
        let file = zip.by_index_raw(index).unwrap();
        if file.name().expect("entry name") != "word/media/image1.png" {
            out.raw_copy_file(file).unwrap();
        }
    }
    let trimmed = out.finish().unwrap().into_inner();

    let mut reopened = Document::from_bytes(&trimmed).unwrap();
    reopened.embed_image(&png(3, 3), "c.png");
    let saved = reopened.to_bytes().unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&saved[..])).unwrap();
    let mut kept = Vec::new();
    zip.by_name("word/media/image2.png")
        .unwrap()
        .read_to_end(&mut kept)
        .unwrap();
    assert_eq!(
        image_dimensions(&kept),
        Some((1, 1)),
        "image2 was overwritten"
    );
}

#[test]
fn picture_alt_text_is_written_and_drawing_ids_are_unique() {
    let mut doc = Document::new();
    doc.add_picture_with(
        &png(4, 3),
        "a.png",
        Length::inches(4.0),
        Length::inches(3.0),
        PicProps {
            description: Some(SPECIAL.to_string()),
            title: Some("Chart".to_string()),
            ..Default::default()
        },
    );
    doc.add_picture(
        &png(4, 3),
        "b.png",
        Length::inches(1.0),
        Length::inches(0.75),
    );
    let bytes = doc.to_bytes().unwrap();
    assert_well_formed(&bytes);
    let body = part(&bytes, "word/document.xml");
    assert!(
        body.contains(r#"descr="R&amp;D &lt;beta&gt; &quot;quoted&quot; &apos;single&apos;""#),
        "{body}"
    );
    assert!(body.contains(r#"<wp:docPr id="1""#) && body.contains(r#"<wp:docPr id="2""#));

    let reopened = Document::from_bytes(&bytes).unwrap();
    assert_eq!(
        reopened.images()[0].description.as_deref(),
        Some(SPECIAL),
        "alt text reads back unescaped"
    );
}

#[test]
fn markup_built_from_text_escapes_it() {
    let mut doc = Document::new();
    {
        let mut para = doc.add_paragraph(SPECIAL);
        para.bookmark(1, SPECIAL);
        para.cross_reference(SPECIAL);
        para.add_field(&format!("REF {SPECIAL}"), Some(SPECIAL));
        para.add_text_field(SPECIAL, SPECIAL);
        para.add_checkbox(SPECIAL, true);
        para.add_dropdown(SPECIAL, &[SPECIAL, "plain"], 0);
        para.add_tracked_insert(SPECIAL, SPECIAL);
        para.add_tracked_delete(SPECIAL, SPECIAL);
        para.add_run(SPECIAL)
            .shadow(2.0, 2.0, SPECIAL)
            .glow(2.0, SPECIAL)
            .text_outline(1.0, SPECIAL);
    }
    doc.set_theme(
        &[("accent1", SPECIAL), ("accent2", "#00ff00")],
        SPECIAL,
        SPECIAL,
    );
    doc.set_text_watermark(SPECIAL, SPECIAL, None);
    doc.set_line_numbering(1, SPECIAL);
    doc.add_comment(1, SPECIAL, SPECIAL);
    let bytes = doc.to_bytes().unwrap();
    assert_well_formed(&bytes);

    let theme = part(&bytes, "word/theme/theme1.xml");
    assert!(
        theme.contains(r#"<a:accent2><a:srgbClr val="00FF00"/></a:accent2>"#),
        "{theme}"
    );
    assert!(
        theme.contains(r#"<a:accent1><a:srgbClr val="4472C4"/></a:accent1>"#),
        "{theme}"
    );
    assert!(!theme.contains("lastClr"), "{theme}");
    for slot in ["dk1", "lt1", "dk2", "lt2", "hlink", "folHlink"] {
        assert!(
            theme.contains(&format!("<a:{slot}>")),
            "{slot} missing: {theme}"
        );
    }
    let watermark = part(&bytes, "word/header_watermark.xml");
    assert!(
        watermark.contains(r##"fillcolor="#C0C0C0""##),
        "{watermark}"
    );
    let body = part(&bytes, "word/document.xml");
    assert!(body.contains(r#"w:restart="continuous""#), "{body}");
}

#[test]
fn escaped_text_survives_save_and_reopen_unchanged() {
    let mut doc = Document::new();
    doc.add_paragraph(SPECIAL);
    doc.add_paragraph("report's \"draft\" & <notes>");
    let once = doc.to_bytes().unwrap();
    let mut reopened = Document::from_bytes(&once).unwrap();
    let twice = reopened.to_bytes().unwrap();
    let again = Document::from_bytes(&twice).unwrap();
    let texts: Vec<String> = again.paragraphs().iter().map(|p| p.text()).collect();
    assert_eq!(texts, [SPECIAL, "report's \"draft\" & <notes>"]);
}

#[test]
fn field_characters_and_comment_marks_survive_reopen() {
    let mut doc = Document::new();
    doc.add_comment(4, "Ana", "Note");
    {
        let mut para = doc.add_paragraph("Total: ");
        para.add_field("DATE", Some("today"));
        para.add_hyperlink_run("link", None, Some("anchor"));
    }
    let mut para = doc.paragraph_mut(0).unwrap();
    assert!(para.comment_text(4, "link"));
    let once = doc.to_bytes().unwrap();
    let mut reopened = Document::from_bytes(&once).unwrap();
    let twice = reopened.to_bytes().unwrap();
    assert_well_formed(&twice);
    let body = part(&twice, "word/document.xml");
    for kind in ["begin", "separate", "end"] {
        assert!(
            body.contains(&format!(r#"w:fldCharType="{kind}""#)),
            "{kind}: {body}"
        );
    }
    assert!(body.contains("<w:instrText"), "{body}");
    assert!(body.contains(r#"<w:commentReference w:id="4"/>"#), "{body}");
    // The range start is outside the hyperlink it precedes, and both ends survive.
    assert!(body.contains("commentRangeStart") && body.contains("commentRangeEnd"));
    let start = body.find("commentRangeStart").unwrap();
    let link = body.find("<w:hyperlink").unwrap();
    assert!(start < link, "{body}");
}

#[test]
fn new_documents_open_in_word_2013_mode() {
    let mut doc = Document::new();
    doc.add_paragraph("x");
    let settings = part(&doc.to_bytes().unwrap(), "word/settings.xml");
    assert!(
        settings.contains(r#"w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15""#),
        "{settings}"
    );
}

#[test]
fn notes_carry_their_own_reference_mark() {
    let mut doc = Document::new();
    let footnote = doc.add_footnote("See appendix.");
    let endnote = doc.add_endnote("Source data.");
    {
        let mut para = doc.add_paragraph("Claim");
        para.add_run("").footnote_ref(footnote);
        para.add_run("").endnote_ref(endnote);
    }
    assert_eq!(doc.footnotes_list(), vec![(1, "See appendix.".to_string())]);
    let bytes = doc.to_bytes().unwrap();
    assert!(part(&bytes, "word/footnotes.xml").contains("<w:footnoteRef/>"));
    assert!(part(&bytes, "word/endnotes.xml").contains("<w:endnoteRef/>"));
}

#[test]
fn footnote_words_are_laid_out_side_by_side() {
    let mut doc = Document::new();
    let footnote = doc.add_footnote("alpha beta gamma");
    doc.add_paragraph("Claim")
        .add_run("")
        .footnote_ref(footnote);

    let layout: serde_json::Value = serde_json::from_str(&doc.layout_json().unwrap()).unwrap();
    let mut origins = Vec::new();
    for element in layout["pages"][0]["elements"].as_array().unwrap() {
        let run = &element["Text"];
        if ["alpha ", "beta ", "gamma"].contains(&run["text"].as_str().unwrap_or_default()) {
            origins.push(run["origin"]["x"].as_f64().unwrap());
        }
    }
    assert_eq!(origins.len(), 3, "{layout}");
    assert!(
        origins.windows(2).all(|pair| pair[0] < pair[1]),
        "each word starts after the one before it: {origins:?}"
    );
}

#[test]
fn opened_comments_are_kept_when_comments_are_added() {
    let mut doc = Document::new();
    doc.add_comment(1, "Ana", "First");
    doc.add_paragraph("One two three");
    doc.paragraph_mut(0).unwrap().comment_text(1, "One");
    let once = doc.to_bytes().unwrap();

    let mut reopened = Document::from_bytes(&once).unwrap();
    assert_eq!(reopened.comment_ids(), vec![1]);
    reopened.add_comment(2, "Ben", "Second");
    reopened.paragraph_mut(0).unwrap().comment_text(2, "three");
    reopened.add_comment_reply(3, 1, "Ben", "Reply");
    let twice = reopened.to_bytes().unwrap();
    assert_well_formed(&twice);
    let comments = part(&twice, "word/comments.xml");
    for text in ["First", "Second", "Reply"] {
        assert!(comments.contains(text), "{text} lost: {comments}");
    }
    let extended = part(&twice, "word/commentsExtended.xml");
    assert_eq!(extended.matches("<w15:commentEx ").count(), 3, "{extended}");
    assert!(extended.contains("w15:paraIdParent"), "{extended}");
    let people = part(&twice, "word/people.xml");
    assert_eq!(people.matches(r#"w15:author="Ana""#).count(), 1, "{people}");
    assert_eq!(people.matches(r#"w15:author="Ben""#).count(), 1, "{people}");
}

#[test]
fn word_namespaces_survive_a_rewrite_of_their_parts() {
    // Parts as Word writes them: prefixes declared on the root and used deep inside.
    let mut doc = Document::new();
    doc.add_paragraph("x");
    doc.add_footnote("note");
    doc.add_numbered_list_item("item", 0);
    let bytes = doc.to_bytes().unwrap();
    let w14 = r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;
    let replace = |xml: String, root: &str, inner: &str| {
        let open = xml.find(&format!("<{root}")).unwrap();
        let close = open + xml[open..].find('>').unwrap();
        let end = xml.rfind(&format!("</{root}>")).unwrap();
        format!(
            "{} {w14}>{}{inner}{}",
            &xml[..close],
            &xml[close + 1..end],
            &xml[end..]
        )
    };
    let settings = replace(
        part(&bytes, "word/settings.xml"),
        "w:settings",
        r#"<w14:docId w14:val="1A2B3C4D"/>"#,
    );
    let styles = replace(
        part(&bytes, "word/styles.xml"),
        "w:styles",
        r#"<w:latentStyles w:defLockedState="0"><w14:x w14:val="1"/></w:latentStyles>"#,
    );
    let numbering = replace(
        part(&bytes, "word/numbering.xml"),
        "w:numbering",
        r#"<w:numIdMacAtCleanup w:val="1"/>"#,
    );
    let footnotes = part(&bytes, "word/footnotes.xml")
        .replacen("<w:footnotes ", &format!("<w:footnotes {w14} "), 1)
        .replace("<w:p>", r#"<w:p w14:paraId="00000001">"#);
    assert!(footnotes.contains("w14:paraId"), "{footnotes}");
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes[..])).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).unwrap();
        let name = file.name().expect("entry name").to_string();
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        let data = match name.as_str() {
            "word/settings.xml" => settings.clone().into_bytes(),
            "word/styles.xml" => styles.clone().into_bytes(),
            "word/numbering.xml" => numbering.clone().into_bytes(),
            "word/footnotes.xml" => footnotes.clone().into_bytes(),
            _ => data,
        };
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut out, &data).unwrap();
    }
    let word_like = out.finish().unwrap().into_inner();
    assert_well_formed(&word_like);

    let mut reopened = Document::from_bytes(&word_like).unwrap();
    reopened.add_footnote("second");
    reopened.add_numbered_list_item("item 2", 0);
    let saved = reopened.to_bytes().unwrap();
    assert_well_formed(&saved);
    let numbering = part(&saved, "word/numbering.xml");
    assert!(
        numbering.find("<w:numIdMacAtCleanup").unwrap() > numbering.rfind("<w:num ").unwrap(),
        "{numbering}"
    );
}

#[test]
fn line_numbering_replaces_an_earlier_setting() {
    let mut doc = Document::new();
    doc.add_paragraph("x");
    doc.set_line_numbering(1, "newPage");
    doc.set_line_numbering(5, "continuous");
    let body = part(&doc.to_bytes().unwrap(), "word/document.xml");
    assert_eq!(body.matches("<w:lnNumType").count(), 1, "{body}");
    assert!(body.contains(r#"w:countBy="5""#), "{body}");
}

#[test]
fn cross_references_show_the_bookmarked_text() {
    let mut doc = Document::new();
    doc.add_paragraph(SPECIAL).bookmark(7, "intro");
    doc.add_paragraph("See ");
    assert_eq!(doc.cross_reference(1, "intro").as_deref(), Some(SPECIAL));
    assert_eq!(
        doc.cross_reference(1, "missing").as_deref(),
        Some("missing")
    );
    assert_eq!(doc.cross_reference(9, "intro"), None);

    let bytes = doc.to_bytes().unwrap();
    assert_well_formed(&bytes);
    let reopened = Document::from_bytes(&bytes).unwrap();
    assert_eq!(
        reopened.paragraphs()[1].text(),
        format!("See {SPECIAL}missing")
    );
    assert!(part(&bytes, "word/document.xml").contains(r#"REF intro \h"#));
}

/// A document with a bookmarked, commented heading, a footnote, a link and a picture.
fn annex(tag: &str) -> Document {
    let mut doc = Document::new();
    doc.add_paragraph(&format!("{tag} heading"))
        .bookmark(1, "intro");
    doc.add_comment(1, "Ana", &format!("{tag} comment"));
    doc.paragraph_mut(0).unwrap().comment_text(1, "heading");
    let note = doc.add_footnote(&format!("{tag} note"));
    let link = doc.add_hyperlink_rel(&format!("https://example.com/{tag}"));
    {
        let mut para = doc.add_paragraph("Claim ");
        para.add_run("").footnote_ref(note);
        para.add_hyperlink_run(" source", Some(&link), None);
    }
    doc.add_picture(
        &png(4, 3),
        "a.png",
        Length::inches(1.0),
        Length::inches(0.75),
    );
    doc
}

/// The value of each `attribute="..."` in `xml`, in order.
fn values<'a>(xml: &'a str, attribute: &str) -> Vec<&'a str> {
    xml.split(&format!(" {attribute}=\""))
        .skip(1)
        .map(|rest| &rest[..rest.find('"').unwrap()])
        .collect()
}

#[test]
fn merged_documents_bring_their_pictures_links_comments_notes_and_bookmarks() {
    let mut doc = annex("own");
    let fresh = annex("fresh");
    let opened = Document::from_bytes(&annex("opened").to_bytes().unwrap()).unwrap();
    doc.append(&fresh);
    doc.append(&opened);
    let bytes = doc.to_bytes().unwrap();
    assert_well_formed(&bytes);

    let body = part(&bytes, "word/document.xml");
    let rels = part(&bytes, "word/_rels/document.xml.rels");
    let target_of = |id: &str| {
        let rel = rels
            .split("<Relationship ")
            .find(|rel| rel.contains(&format!(r#"Id="{id}""#)))
            .unwrap_or_else(|| panic!("no relationship {id}: {rels}"));
        (
            rel.contains("/image\""),
            values(rel, "Target")[0].to_string(),
        )
    };
    let mut media: Vec<String> = values(&body, "r:embed")
        .into_iter()
        .map(|id| {
            let (is_image, target) = target_of(id);
            assert!(is_image, "r:embed {id} names {target}");
            target
        })
        .collect();
    media.dedup();
    assert_eq!(
        media.len(),
        3,
        "each picture keeps its own media part: {media:?}"
    );
    let links: Vec<String> = values(&body, "r:id")
        .into_iter()
        .map(|id| target_of(id).1)
        .collect();
    assert_eq!(
        links,
        [
            "https://example.com/own",
            "https://example.com/fresh",
            "https://example.com/opened"
        ]
    );

    assert_eq!(values(&body, "w:name"), ["intro", "intro_2", "intro_3"]);
    let mut bookmark_ids: Vec<&str> = body
        .split("<w:bookmarkStart")
        .skip(1)
        .map(|tag| values(tag, "w:id")[0])
        .collect();
    bookmark_ids.sort_unstable();
    bookmark_ids.dedup();
    assert_eq!(
        bookmark_ids.len(),
        3,
        "bookmark ids are unique: {bookmark_ids:?}"
    );
    let comments = part(&bytes, "word/comments.xml");
    for tag in ["own", "fresh", "opened"] {
        assert!(comments.contains(&format!("{tag} comment")), "{comments}");
        assert!(part(&bytes, "word/footnotes.xml").contains(&format!("{tag} note")));
    }

    let reopened = Document::from_bytes(&bytes).unwrap();
    assert_eq!(reopened.comment_ids(), vec![1, 2, 3]);
    let notes: Vec<String> = reopened
        .footnotes_list()
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert_eq!(notes, ["own note", "fresh note", "opened note"]);
}

#[test]
fn charts_carry_their_data_workbook() {
    use zavora_docx_oxml::chart::{Chart, ChartKind, Series};
    let chart = Chart {
        kind: ChartKind::Column,
        title: Some(SPECIAL.to_string()),
        categories: vec!["Q1".into(), "Q2".into()],
        series: vec![Series {
            name: "Sales".into(),
            values: vec![3.0, 5.0],
        }],
        labels: None,
    };
    let mut doc = Document::new();
    doc.add_chart(&chart, Length::inches(4.0), Length::inches(3.0));
    let mut reopened = Document::from_bytes(&doc.to_bytes().unwrap()).unwrap();
    reopened.add_chart(&chart, Length::inches(4.0), Length::inches(3.0));
    let bytes = reopened.to_bytes().unwrap();
    assert_well_formed(&bytes);

    for n in 1..=2 {
        let part_xml = part(&bytes, &format!("word/charts/chart{n}.xml"));
        assert!(
            part_xml.contains(r#"<c:externalData r:id="rId1">"#),
            "{part_xml}"
        );
        let rels = part(&bytes, &format!("word/charts/_rels/chart{n}.xml.rels"));
        let target = format!("../embeddings/Microsoft_Excel_Worksheet{n}.xlsx");
        assert!(rels.contains(&target), "{rels}");
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let mut workbook = Vec::new();
        zip.by_name(&format!(
            "word/embeddings/Microsoft_Excel_Worksheet{n}.xlsx"
        ))
        .unwrap()
        .read_to_end(&mut workbook)
        .unwrap();
        let sheet = part(&workbook, "xl/worksheets/sheet1.xml");
        assert!(sheet.contains(r#"<c r="B3"><v>5</v></c>"#), "{sheet}");
        assert!(part(&workbook, "xl/workbook.xml").contains(r#"name="Sheet1""#));
    }
    assert!(part(&bytes, "[Content_Types].xml").contains("spreadsheetml.sheet\""));
}
