//! `word/settings.xml` — document-level settings (CT_Settings).
//!
//! Typed for the settings we author; every other child is captured verbatim
//! into `extra_xml` so opened documents round-trip losslessly.

use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, Event};
use quick_xml::{Reader, Writer};
use std::io::Write;

use crate::error::Result;
use crate::namespace::{W_NS, matches_local_name};
use crate::units::Twips;

/// Proofing/theme language triple (`w:themeFontLang`): (val, eastAsia, bidi).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThemeFontLang {
    pub val: Option<String>,
    pub east_asia: Option<String>,
    pub bidi: Option<String>,
}

/// `word/settings.xml` root.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(non_camel_case_types)]
pub struct CT_Settings {
    pub update_fields: bool,
    pub even_odd_headers: bool,
    pub auto_hyphenation: bool,
    /// Document protection edit mode (e.g. "readOnly"), enforcement implied.
    pub protection: Option<String>,
    pub default_tab_stop: Option<Twips>,
    pub mirror_margins: bool,
    pub track_changes: bool,
    pub zoom_percent: Option<u32>,
    pub theme_font_lang: Option<ThemeFontLang>,
    /// Unknown children captured verbatim for round-trip.
    pub extra_xml: Vec<Vec<u8>>,
    /// Namespace declarations from the root of an opened part, replayed on save so the
    /// prefixes used by markup kept verbatim (`w14:docId`, `m:mathPr`) stay declared.
    pub extra_namespaces: Vec<(String, String)>,
}

/// The children of `w:settings` in schema order (ECMA-376 CT_Settings). Word refuses a
/// settings part whose children are out of this order; names not listed (extension elements
/// such as `w14:docId`) are written last.
const SETTINGS_ORDER: &[&str] = &[
    "writeProtection",
    "view",
    "zoom",
    "removePersonalInformation",
    "removeDateAndTime",
    "doNotDisplayPageBoundaries",
    "displayBackgroundShape",
    "printPostScriptOverText",
    "printFractionalCharacterWidth",
    "printFormsData",
    "embedTrueTypeFonts",
    "embedSystemFonts",
    "saveSubsetFonts",
    "saveFormsData",
    "mirrorMargins",
    "alignBordersAndEdges",
    "bordersDoNotSurroundHeader",
    "bordersDoNotSurroundFooter",
    "gutterAtTop",
    "hideSpellingErrors",
    "hideGrammaticalErrors",
    "activeWritingStyle",
    "proofState",
    "formsDesign",
    "attachedTemplate",
    "linkStyles",
    "stylePaneFormatFilter",
    "stylePaneSortMethod",
    "documentType",
    "mailMerge",
    "revisionView",
    "trackRevisions",
    "doNotTrackMoves",
    "doNotTrackFormatting",
    "documentProtection",
    "autoFormatOverride",
    "styleLockTheme",
    "styleLockQFSet",
    "defaultTabStop",
    "autoHyphenation",
    "consecutiveHyphenLimit",
    "hyphenationZone",
    "doNotHyphenateCaps",
    "showEnvelope",
    "summaryLength",
    "clickAndTypeStyle",
    "defaultTableStyle",
    "evenAndOddHeaders",
    "bookFoldRevPrinting",
    "bookFoldPrinting",
    "bookFoldPrintingSheets",
    "drawingGridHorizontalSpacing",
    "drawingGridVerticalSpacing",
    "displayHorizontalDrawingGridEvery",
    "displayVerticalDrawingGridEvery",
    "doNotUseMarginsForDrawingGridOrigin",
    "drawingGridHorizontalOrigin",
    "drawingGridVerticalOrigin",
    "doNotShadeFormData",
    "noPunctuationKerning",
    "characterSpacingControl",
    "printTwoOnOne",
    "strictFirstAndLastChars",
    "noLineBreaksAfter",
    "noLineBreaksBefore",
    "savePreviewPicture",
    "doNotValidateAgainstSchema",
    "saveInvalidXml",
    "ignoreMixedContent",
    "alwaysShowPlaceholderText",
    "doNotDemarcateInvalidXml",
    "saveXmlDataOnly",
    "useXSLTWhenSaving",
    "saveThroughXslt",
    "showXMLTags",
    "alwaysMergeEmptyNamespace",
    "updateFields",
    "hdrShapeDefaults",
    "footnotePr",
    "endnotePr",
    "compat",
    "docVars",
    "rsids",
    "mathPr",
    "attachedSchema",
    "themeFontLang",
    "clrSchemeMapping",
    "doNotIncludeSubdocsInStats",
    "doNotAutoCompressPictures",
    "forceUpgrade",
    "captions",
    "readModeInkLockDown",
    "smartTagType",
    "schemaLibrary",
    "shapeDefaults",
    "doNotEmbedSmartTags",
    "decimalSymbol",
    "listSeparator",
];

/// Where an element serialized as `raw` goes among the settings' children.
fn settings_rank(raw: &[u8]) -> usize {
    let name_end = raw
        .iter()
        .position(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
        .unwrap_or(raw.len());
    let name = String::from_utf8_lossy(raw.get(1..name_end).unwrap_or_default());
    let (prefix, local) = name.split_once(':').unwrap_or(("", &name));
    // `mathPr` is the one child outside the w: namespace that the schema places.
    if matches!(prefix, "w" | "m") {
        SETTINGS_ORDER
            .iter()
            .position(|n| *n == local)
            .unwrap_or(SETTINGS_ORDER.len())
    } else {
        SETTINGS_ORDER.len()
    }
}

/// The `w:compat` block Word 2013 and later write: compatibility mode 15, so Word opens the
/// document without "Compatibility Mode" and lays it out as a current document.
pub const COMPAT_WORD_2013: &str = concat!(
    r#"<w:compat>"#,
    r#"<w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/>"#,
    r#"<w:compatSetting w:name="overrideTableStyleFontSizeAndJustification" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/>"#,
    r#"<w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/>"#,
    r#"<w:compatSetting w:name="doNotFlipMirrorIndents" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/>"#,
    r#"<w:compatSetting w:name="differentiateMultirowTableHeaders" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/>"#,
    r#"</w:compat>"#,
);

#[allow(non_snake_case)]
impl CT_Settings {
    /// True when nothing needs to be written.
    pub fn is_empty(&self) -> bool {
        !self.update_fields
            && !self.even_odd_headers
            && !self.auto_hyphenation
            && self.protection.is_none()
            && self.default_tab_stop.is_none()
            && !self.mirror_margins
            && !self.track_changes
            && self.zoom_percent.is_none()
            && self.theme_font_lang.is_none()
            && self.extra_xml.is_empty()
    }

    pub fn from_xml(xml: &[u8]) -> Result<Self> {
        let mut reader = Reader::from_reader(xml);
        reader.config_mut().trim_text(true);
        let mut s = CT_Settings::default();
        let mut buf = Vec::new();
        loop {
            // Read into a fresh event we can branch on by kind.
            let ev = reader.read_event_into(&mut buf)?;
            match ev {
                Event::Start(e) => {
                    let name = e.name();
                    let local = name.as_ref().to_vec();
                    if matches_local_name(&local, b"settings") {
                        s.extra_namespaces = crate::raw_xml::root_namespaces(&e, &[b"xmlns:w"]);
                    } else if !s.apply_known(&local, &e) {
                        // Unknown element with children: capture the whole subtree.
                        s.extra_xml
                            .push(crate::raw_xml::capture_element(&mut reader, &e)?);
                    }
                }
                Event::Empty(e) => {
                    let name = e.name();
                    let local = name.as_ref().to_vec();
                    if !matches_local_name(&local, b"settings") && !s.apply_known(&local, &e) {
                        s.extra_xml.push(crate::raw_xml::capture_empty_element(&e)?);
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }
        Ok(s)
    }

    /// Apply a recognized child element; returns true if handled.
    fn apply_known(&mut self, local: &[u8], e: &BytesStart) -> bool {
        if matches_local_name(local, b"updateFields") {
            self.update_fields = true;
        } else if matches_local_name(local, b"evenAndOddHeaders") {
            self.even_odd_headers = true;
        } else if matches_local_name(local, b"autoHyphenation") {
            self.auto_hyphenation = true;
        } else if matches_local_name(local, b"mirrorMargins") {
            self.mirror_margins = true;
        } else if matches_local_name(local, b"trackRevisions")
            || matches_local_name(local, b"trackChanges")
        {
            self.track_changes = true;
        } else if matches_local_name(local, b"documentProtection") {
            self.protection = attr(e, b"edit");
        } else if matches_local_name(local, b"defaultTabStop") {
            self.default_tab_stop = attr(e, b"val").and_then(|v| v.parse().ok()).map(Twips);
        } else if matches_local_name(local, b"zoom") {
            self.zoom_percent = attr(e, b"percent").and_then(|v| v.parse().ok());
        } else if matches_local_name(local, b"themeFontLang") {
            self.theme_font_lang = Some(ThemeFontLang {
                val: attr(e, b"val"),
                east_asia: attr(e, b"eastAsia"),
                bidi: attr(e, b"bidi"),
            });
        } else {
            return false;
        }
        true
    }

    pub fn to_xml<W: Write>(&self, writer: &mut Writer<W>) -> Result<()> {
        writer.write_event(Event::Decl(BytesDecl::new(
            "1.0",
            Some("UTF-8"),
            Some("yes"),
        )))?;
        let mut root = BytesStart::new("w:settings");
        root.push_attribute(("xmlns:w", W_NS));
        for (key, value) in &self.extra_namespaces {
            root.push_attribute((key.as_str(), value.as_str()));
        }
        writer.write_event(Event::Start(root))?;

        // Every child, typed or kept verbatim, is serialized alone and then written in
        // schema order.
        let mut children: Vec<Vec<u8>> = Vec::new();
        let mut push = |e: BytesStart<'_>| -> Result<()> {
            let mut w = Writer::new(Vec::new());
            w.write_event(Event::Empty(e))?;
            children.push(w.into_inner());
            Ok(())
        };
        if let Some(zoom_percent) = self.zoom_percent {
            let mut z = BytesStart::new("w:zoom");
            let v = zoom_percent.to_string();
            z.push_attribute(("w:percent", v.as_str()));
            push(z)?;
        }
        if self.mirror_margins {
            push(BytesStart::new("w:mirrorMargins"))?;
        }
        if self.track_changes {
            push(BytesStart::new("w:trackRevisions"))?;
        }
        if let Some(ref edit) = self.protection {
            let mut p = BytesStart::new("w:documentProtection");
            p.push_attribute(("w:edit", edit.as_str()));
            p.push_attribute(("w:enforcement", "1"));
            push(p)?;
        }
        if let Some(tab) = self.default_tab_stop {
            let mut t = BytesStart::new("w:defaultTabStop");
            let v = tab.0.to_string();
            t.push_attribute(("w:val", v.as_str()));
            push(t)?;
        }
        if self.auto_hyphenation {
            let mut h = BytesStart::new("w:autoHyphenation");
            h.push_attribute(("w:val", "true"));
            push(h)?;
        }
        if let Some(ref l) = self.theme_font_lang {
            let mut e = BytesStart::new("w:themeFontLang");
            if let Some(ref v) = l.val {
                e.push_attribute(("w:val", v.as_str()));
            }
            if let Some(ref v) = l.east_asia {
                e.push_attribute(("w:eastAsia", v.as_str()));
            }
            if let Some(ref v) = l.bidi {
                e.push_attribute(("w:bidi", v.as_str()));
            }
            push(e)?;
        }
        if self.even_odd_headers {
            push(BytesStart::new("w:evenAndOddHeaders"))?;
        }
        if self.update_fields {
            let mut u = BytesStart::new("w:updateFields");
            u.push_attribute(("w:val", "true"));
            push(u)?;
        }
        children.extend(self.extra_xml.iter().cloned());
        children.sort_by_key(|raw| settings_rank(raw));
        for raw in &children {
            writer.get_mut().write_all(raw)?;
        }

        writer.write_event(Event::End(BytesEnd::new("w:settings")))?;
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.to_xml(&mut Writer::new(&mut out))?;
        Ok(out)
    }
}

fn attr(e: &BytesStart, key: &[u8]) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        let an = a.key.as_ref();
        // match local name ignoring w: prefix
        let matches = an == key || an.rsplit(|&b| b == b':').next() == Some(key);
        if matches {
            String::from_utf8(a.value.into_owned()).ok()
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_typed_settings() {
        let s = CT_Settings {
            mirror_margins: true,
            default_tab_stop: Some(Twips(720)),
            zoom_percent: Some(150),
            ..Default::default()
        };
        let xml = String::from_utf8(s.to_bytes().unwrap()).unwrap();
        assert!(xml.contains("w:mirrorMargins"), "{xml}");
        assert!(xml.contains(r#"w:val="720""#), "{xml}");
        assert!(xml.contains(r#"w:percent="150""#), "{xml}");
    }

    #[test]
    fn preserves_unknown_settings() {
        let xml = r#"<?xml version="1.0"?><w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:mirrorMargins/><w:doNotExpandShiftReturn/></w:settings>"#;
        let s = CT_Settings::from_xml(xml.as_bytes()).unwrap();
        assert!(s.mirror_margins);
        let out = String::from_utf8(s.to_bytes().unwrap()).unwrap();
        assert!(
            out.contains("w:doNotExpandShiftReturn"),
            "lost unknown: {out}"
        );
    }

    #[test]
    fn children_are_written_in_schema_order_with_their_namespaces() {
        let xml = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:zoom w:percent="100"/><w:defaultTabStop w:val="720"/><w:characterSpacingControl w:val="doNotCompress"/><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat><m:mathPr><m:mathFont m:val="Cambria Math"/></m:mathPr><w:themeFontLang w:val="en-US"/><w14:docId w14:val="1A2B3C4D"/></w:settings>"#;
        let mut s = CT_Settings::from_xml(xml.as_bytes()).unwrap();
        s.update_fields = true;
        s.track_changes = true;
        let out = String::from_utf8(s.to_bytes().unwrap()).unwrap();
        let at = |needle: &str| {
            out.find(needle)
                .unwrap_or_else(|| panic!("{needle} in {out}"))
        };
        assert!(at("<w:zoom") < at("<w:trackRevisions"));
        assert!(at("<w:trackRevisions") < at("<w:defaultTabStop"));
        assert!(at("<w:characterSpacingControl") < at("<w:updateFields"));
        assert!(at("<w:updateFields") < at("<w:compat>"));
        assert!(at("<w:compat>") < at("<m:mathPr>"));
        assert!(at("<m:mathPr>") < at("<w:themeFontLang"));
        assert!(at("<w:themeFontLang") < at("<w14:docId"));
        assert!(
            out.contains(r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#)
        );
        assert!(
            out.contains(r#"xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math""#)
        );
    }

    #[test]
    fn round_trips_lang() {
        let xml = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:themeFontLang w:val="fr-FR"/></w:settings>"#;
        let s = CT_Settings::from_xml(xml.as_bytes()).unwrap();
        assert_eq!(
            s.theme_font_lang.as_ref().unwrap().val.as_deref(),
            Some("fr-FR")
        );
        let out = String::from_utf8(s.to_bytes().unwrap()).unwrap();
        assert!(out.contains(r#"w:val="fr-FR""#), "{out}");
    }
}
