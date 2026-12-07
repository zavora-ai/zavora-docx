//! The main Document type — entry point for the rdocx API.

use std::path::Path;

use zavora_docx_opc::relationship::rel_types;
use zavora_docx_opc::{OpcPackage, ReadLimits};
use zavora_docx_oxml::document::{BodyContent, CT_Columns, CT_Document, CT_SectPr};
use zavora_docx_oxml::drawing::{CT_Anchor, CT_Drawing, CT_Inline};
use zavora_docx_oxml::header_footer::{CT_HdrFtr, HdrFtrRef, HdrFtrType};
use zavora_docx_oxml::numbering::CT_Numbering;
use zavora_docx_oxml::properties::{CT_PPr, CT_RPr};
use zavora_docx_oxml::shared::{ST_PageOrientation, ST_SectionType};
use zavora_docx_oxml::styles::{CT_Styles, StyleType};
use zavora_docx_oxml::table::CT_Tbl;
use zavora_docx_oxml::text::{CT_P, CT_R, RunContent};

use zavora_docx_oxml::core_properties::CoreProperties;

use crate::Length;
use crate::error::{Error, Result};
use crate::paragraph::{Paragraph, ParagraphRef};
use crate::style::{self, Style, StyleBuilder};
use crate::table::{Table, TableRef};

/// A single comment, with optional threading (parent) and resolved state.
#[derive(Debug, Clone)]
struct CommentData {
    id: u32,
    author: String,
    text: String,
    /// Stable paragraph id (w14:paraId) used by commentsExtended for threading.
    para_id: String,
    /// Parent comment id for replies (None = top-level).
    parent: Option<u32>,
    resolved: bool,
    /// Body paragraph index where this comment is anchored (for placing replies).
    anchor_para: Option<usize>,
}

/// A Word document (.docx file).
///
/// This is the main entry point for reading, creating, and modifying
/// DOCX documents.
pub struct Document {
    package: OpcPackage,
    document: CT_Document,
    styles: CT_Styles,
    numbering: Option<CT_Numbering>,
    core_properties: Option<CoreProperties>,
    footnotes: Option<zavora_docx_oxml::footnotes::CT_Footnotes>,
    endnotes: Option<zavora_docx_oxml::footnotes::CT_Footnotes>,
    comments: Vec<CommentData>,
    protection_type: Option<String>,
    /// Whether to force Word to recalculate fields (e.g. TOC PAGEREF) on open.
    update_fields: bool,
    /// Emit evenAndOddHeaders so verso/recto headers render distinctly.
    even_odd_headers: bool,
    /// Emit autoHyphenation so justified body text breaks long words.
    auto_hyphenation: bool,
    /// Part name for the main document
    doc_part_name: String,
    /// Cached count of image media parts (avoids rescanning parts on each embed).
    image_counter: usize,
    /// Typed document settings (new settings + round-trip of loaded settings.xml).
    settings: zavora_docx_oxml::settings::CT_Settings,
    /// Extended properties (docProps/app.xml).
    app_properties: Option<zavora_docx_oxml::app_properties::AppProperties>,
    /// Fonts to embed: (family name, raw TTF/OTF bytes).
    embedded_fonts: Vec<(String, Vec<u8>)>,
    /// Building blocks / Quick Parts (name, content text) for glossary/document.xml.
    building_blocks: Vec<(String, String)>,
    /// Custom XML data parts (raw XML strings) for customXml/itemN.xml.
    custom_xml: Vec<String>,
}

impl Document {
    /// Create a new, empty document with default page setup and styles.
    pub fn new() -> Self {
        let mut package = OpcPackage::new_docx();
        let document = CT_Document::new();
        let styles = CT_Styles::new_default();

        // Set up styles relationship
        package
            .get_or_create_part_rels("/word/document.xml")
            .add(rel_types::STYLES, "styles.xml");

        Document {
            package,
            document,
            styles,
            numbering: None,
            core_properties: None,
            footnotes: None,
            endnotes: None,
            comments: Vec::new(),
            protection_type: None,
            update_fields: false,
            even_odd_headers: false,
            auto_hyphenation: false,
            doc_part_name: "/word/document.xml".to_string(),
            image_counter: 0,
            settings: zavora_docx_oxml::settings::CT_Settings::default(),
            app_properties: None,
            embedded_fonts: Vec::new(),
            building_blocks: Vec::new(),
            custom_xml: Vec::new(),
        }
    }

    /// Open a document from a file path, within the default [`ReadLimits`].
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_with_limits(path, ReadLimits::default())
    }

    /// Open a document from a file path, within the given limits.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use zavora_docx::{Document, ReadLimits};
    ///
    /// let limits = ReadLimits {
    ///     max_total_size: 64 * 1024 * 1024,
    ///     ..ReadLimits::default()
    /// };
    /// let doc = Document::open_with_limits("upload.docx", limits).unwrap();
    /// # let _ = doc;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error::Opc`] carrying `OpcError::LimitExceeded` when the
    /// package passes `limits`, and the usual errors for unreadable files.
    pub fn open_with_limits<P: AsRef<Path>>(path: P, limits: ReadLimits) -> Result<Self> {
        let package = OpcPackage::open_with_limits(path, limits)?;
        Self::from_package(package)
    }

    /// Open a document from bytes, within the default [`ReadLimits`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::from_bytes_with_limits(bytes, ReadLimits::default())
    }

    /// Open a document from bytes, within the given limits.
    ///
    /// # Errors
    ///
    /// Returns an [`Error::Opc`] carrying `OpcError::LimitExceeded` when the
    /// package passes `limits`.
    pub fn from_bytes_with_limits(bytes: &[u8], limits: ReadLimits) -> Result<Self> {
        let cursor = std::io::Cursor::new(bytes);
        let package = OpcPackage::from_reader_with_limits(cursor, limits)?;
        Self::from_package(package)
    }

    fn from_package(package: OpcPackage) -> Result<Self> {
        let doc_part_name = package.main_document_part().ok_or(Error::NoDocumentPart)?;

        let doc_xml = package
            .get_part(&doc_part_name)
            .ok_or(Error::NoDocumentPart)?;
        let document = CT_Document::from_xml(doc_xml)?;

        // Try to load styles
        let styles = if let Some(rels) = package.get_part_rels(&doc_part_name) {
            if let Some(styles_rel) = rels.get_by_type(rel_types::STYLES) {
                let styles_part =
                    OpcPackage::resolve_rel_target(&doc_part_name, &styles_rel.target);
                if let Some(styles_xml) = package.get_part(&styles_part) {
                    CT_Styles::from_xml(styles_xml)?
                } else {
                    CT_Styles::new_default()
                }
            } else {
                CT_Styles::new_default()
            }
        } else {
            CT_Styles::new_default()
        };

        // Try to load numbering definitions
        let numbering = if let Some(rels) = package.get_part_rels(&doc_part_name) {
            if let Some(num_rel) = rels.get_by_type(rel_types::NUMBERING) {
                let num_part = OpcPackage::resolve_rel_target(&doc_part_name, &num_rel.target);
                if let Some(num_xml) = package.get_part(&num_part) {
                    Some(CT_Numbering::from_xml(num_xml)?)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        // Try to load core properties from docProps/core.xml
        let core_properties = package
            .get_part("/docProps/core.xml")
            .and_then(|xml| CoreProperties::from_xml(xml).ok());

        let image_counter = package
            .parts
            .keys()
            .filter(|k| k.starts_with("/word/media/image"))
            .count();

        // Try to load footnotes and endnotes
        let footnotes = if let Some(rels) = package.get_part_rels(&doc_part_name) {
            if let Some(rel) = rels.get_by_type(rel_types::FOOTNOTES) {
                let part = OpcPackage::resolve_rel_target(&doc_part_name, &rel.target);
                package
                    .get_part(&part)
                    .and_then(|xml| zavora_docx_oxml::footnotes::CT_Footnotes::from_xml(xml).ok())
            } else {
                None
            }
        } else {
            None
        };

        let endnotes = if let Some(rels) = package.get_part_rels(&doc_part_name) {
            if let Some(rel) = rels.get_by_type(rel_types::ENDNOTES) {
                let part = OpcPackage::resolve_rel_target(&doc_part_name, &rel.target);
                package
                    .get_part(&part)
                    .and_then(|xml| zavora_docx_oxml::footnotes::CT_Footnotes::from_xml(xml).ok())
            } else {
                None
            }
        } else {
            None
        };

        // Load settings.xml (typed; unknown children preserved) for round-trip.
        let settings = package
            .get_part("/word/settings.xml")
            .and_then(|xml| zavora_docx_oxml::settings::CT_Settings::from_xml(xml).ok())
            .unwrap_or_default();

        // Load extended properties (docProps/app.xml) for round-trip.
        let app_properties = package
            .get_part("/docProps/app.xml")
            .and_then(|xml| zavora_docx_oxml::app_properties::AppProperties::from_xml(xml).ok());

        Ok(Document {
            package,
            document,
            styles,
            numbering,
            core_properties,
            footnotes,
            endnotes,
            comments: Vec::new(),
            protection_type: settings.protection.clone(),
            update_fields: settings.update_fields,
            even_odd_headers: settings.even_odd_headers,
            auto_hyphenation: settings.auto_hyphenation,
            doc_part_name,
            image_counter,
            settings,
            app_properties,
            embedded_fonts: Vec::new(),
            building_blocks: Vec::new(),
            custom_xml: Vec::new(),
        })
    }

    /// Save the document to a file path.
    pub fn save<P: AsRef<Path>>(&mut self, path: P) -> Result<()> {
        self.flush_to_package()?;
        self.package.save(path)?;
        Ok(())
    }

    /// Save the document to a byte vector.
    pub fn to_bytes(&mut self) -> Result<Vec<u8>> {
        self.flush_to_package()?;
        let mut buf = std::io::Cursor::new(Vec::new());
        self.package.write_to(&mut buf)?;
        Ok(buf.into_inner())
    }

    /// Write the in-memory document/styles back into the OPC package parts.
    fn flush_to_package(&mut self) -> Result<()> {
        // Serialize document.xml
        let doc_xml = self.document.to_xml()?;
        self.package.set_part(&self.doc_part_name, doc_xml);

        // Serialize styles.xml
        let styles_xml = self.styles.to_xml()?;
        self.package.set_part("/word/styles.xml", styles_xml);

        // Emit a fontTable.xml part declaring common fonts (real Word docs always
        // ship one; some consumers expect it). Idempotent across saves.
        if self.package.get_part("/word/fontTable.xml").is_none() {
            let mut ft = String::from(concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<w:fonts xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
                r#"<w:font w:name="Calibri"><w:family w:val="swiss"/><w:pitch w:val="variable"/></w:font>"#,
                r#"<w:font w:name="Times New Roman"><w:family w:val="roman"/><w:pitch w:val="variable"/></w:font>"#,
                r#"<w:font w:name="Cambria"><w:family w:val="roman"/><w:pitch w:val="variable"/></w:font>"#,
                r#"<w:font w:name="Courier New"><w:family w:val="mod4"/><w:pitch w:val="fixed"/></w:font>"#,
            ));

            // Embedded fonts: obfuscated (.odttf) binary parts + embedRegular refs.
            let embedded = std::mem::take(&mut self.embedded_fonts);
            for (i, (name, data)) in embedded.iter().enumerate() {
                let guid = format!("00000000-0000-0000-0000-{:012X}", i + 1);
                let odttf = obfuscate_odttf(data, &guid);
                let part = format!("/word/fonts/font{}.odttf", i + 1);
                self.package.set_part(&part, odttf);
                let rel_id = self
                    .package
                    .get_or_create_part_rels("/word/fontTable.xml")
                    .add(
                        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/font",
                        &format!("fonts/font{}.odttf", i + 1),
                    );
                ft.push_str(&format!(
                    r#"<w:font w:name="{}"><w:embedRegular r:id="{}" w:fontKey="{{{}}}"/></w:font>"#,
                    xml_escape(name), rel_id, guid
                ));
            }
            self.package.content_types.add_default(
                "odttf",
                "application/vnd.openxmlformats-officedocument.obfuscatedFont",
            );

            ft.push_str("</w:fonts>");
            self.package
                .set_part("/word/fontTable.xml", ft.into_bytes());
            self.package.content_types.add_override(
                "/word/fontTable.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml",
            );
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add_if_absent(rel_types::FONT_TABLE, "fontTable.xml");
        }

        // Serialize numbering.xml if we have numbering definitions
        if let Some(ref numbering) = self.numbering {
            let numbering_xml = numbering.to_xml()?;
            self.package.set_part("/word/numbering.xml", numbering_xml);
        }

        // Serialize docProps/core.xml if we have metadata
        if let Some(ref props) = self.core_properties {
            let core_xml = props.to_xml()?;
            self.package.set_part("/docProps/core.xml", core_xml);
            self.package.content_types.add_override(
                "/docProps/core.xml",
                "application/vnd.openxmlformats-package.core-properties+xml",
            );
            self.package.package_rels.add_if_absent(
                "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
                "docProps/core.xml",
            );
        }

        // Serialize docProps/app.xml extended properties if present.
        if let Some(ref app) = self.app_properties
            && !app.is_empty()
        {
            let xml = app.to_xml()?;
            self.package.set_part("/docProps/app.xml", xml);
            self.package.content_types.add_override(
                "/docProps/app.xml",
                "application/vnd.openxmlformats-officedocument.extended-properties+xml",
            );
            self.package.package_rels.add_if_absent(
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties",
                "docProps/app.xml",
            );
        }

        // Serialize footnotes.xml if we have footnotes
        if let Some(ref footnotes) = self.footnotes {
            let xml = footnotes.to_xml_footnotes()?;
            self.package.set_part("/word/footnotes.xml", xml);
            self.package.content_types.add_override(
                "/word/footnotes.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml",
            );
        }

        // Serialize endnotes.xml if we have endnotes
        if let Some(ref endnotes) = self.endnotes {
            let xml = endnotes.to_xml_endnotes()?;
            self.package.set_part("/word/endnotes.xml", xml);
            self.package.content_types.add_override(
                "/word/endnotes.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml",
            );
        }

        // Serialize comments.xml if we have comments
        if !self.comments.is_empty() {
            // comments.xml — each comment paragraph carries a w14:paraId.
            let mut xml = String::from(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">"#,
            );
            for c in &self.comments {
                xml.push_str(&format!(
                    r#"<w:comment w:id="{}" w:author="{}" w:date="2026-01-01T00:00:00Z" w:initials=""><w:p w14:paraId="{}"><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:comment>"#,
                    c.id,
                    xml_escape(&c.author),
                    c.para_id,
                    xml_escape(&c.text),
                ));
            }
            xml.push_str("</w:comments>");
            self.package
                .set_part("/word/comments.xml", xml.into_bytes());
            self.package.content_types.add_override(
                "/word/comments.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml",
            );

            // commentsExtended.xml — threading (paraIdParent) and resolved (done).
            let mut ext = String::from(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">"#,
            );
            for c in &self.comments {
                let parent_attr = c
                    .parent
                    .and_then(|pid| self.comments.iter().find(|x| x.id == pid))
                    .map(|pc| format!(r#" w15:paraIdParent="{}""#, pc.para_id))
                    .unwrap_or_default();
                ext.push_str(&format!(
                    r#"<w15:commentEx w15:paraId="{}"{} w15:done="{}"/>"#,
                    c.para_id,
                    parent_attr,
                    if c.resolved { "1" } else { "0" },
                ));
            }
            ext.push_str("</w15:commentsEx>");
            self.package
                .set_part("/word/commentsExtended.xml", ext.into_bytes());
            self.package.content_types.add_override(
                "/word/commentsExtended.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml",
            );
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add_if_absent(
                    "http://schemas.microsoft.com/office/2011/relationships/commentsExtended",
                    "commentsExtended.xml",
                );

            // people.xml — unique comment authors (w15:person), referenced by
            // commentsExtended consumers for author identity.
            let mut authors: Vec<&str> = Vec::new();
            for c in &self.comments {
                if !authors.contains(&c.author.as_str()) {
                    authors.push(&c.author);
                }
            }
            let mut ppl = String::from(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w15:people xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">"#,
            );
            for a in &authors {
                ppl.push_str(&format!(
                    r#"<w15:person w15:author="{a}"><w15:presenceInfo w15:providerId="None" w15:userId="{a}"/></w15:person>"#,
                    a = xml_escape(a)
                ));
            }
            ppl.push_str("</w15:people>");
            self.package.set_part("/word/people.xml", ppl.into_bytes());
            self.package.content_types.add_override(
                "/word/people.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.people+xml",
            );
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add_if_absent(
                    "http://schemas.microsoft.com/office/2011/relationships/people",
                    "people.xml",
                );
        }

        // Serialize settings.xml via the typed model, merging the legacy bool
        // fields/protection that other methods still toggle.
        let mut settings = self.settings.clone();
        settings.update_fields |= self.update_fields;
        settings.even_odd_headers |= self.even_odd_headers;
        settings.auto_hyphenation |= self.auto_hyphenation;
        if settings.protection.is_none() {
            settings.protection = self.protection_type.clone();
        }
        if !settings.is_empty() {
            let xml = settings.to_bytes()?;
            self.package.set_part("/word/settings.xml", xml);
            self.package.content_types.add_override(
                "/word/settings.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml",
            );
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add_if_absent(
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings",
                    "settings.xml",
                );
        }

        // Glossary document (building blocks / Quick Parts).
        if !self.building_blocks.is_empty()
            && self
                .package
                .get_part("/word/glossary/document.xml")
                .is_none()
        {
            let mut g = String::from(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docParts>"#,
            );
            for (i, (name, content)) in self.building_blocks.iter().enumerate() {
                let guid = format!("00000000-0000-0000-0000-{:012X}", i + 1);
                g.push_str(&format!(
                    concat!(
                        r#"<w:docPart><w:docPartPr><w:name w:val="{name}"/>"#,
                        r#"<w:guid w:val="{{{guid}}}"/><w:category><w:name w:val="General"/>"#,
                        r#"<w:gallery w:val="placeholder"/></w:category></w:docPartPr>"#,
                        r#"<w:docPartBody><w:p><w:r><w:t xml:space="preserve">{content}</w:t></w:r></w:p></w:docPartBody></w:docPart>"#,
                    ),
                    name = xml_escape(name),
                    guid = guid,
                    content = xml_escape(content)
                ));
            }
            g.push_str("</w:docParts></w:glossaryDocument>");
            self.package
                .set_part("/word/glossary/document.xml", g.into_bytes());
            self.package.content_types.add_override(
                "/word/glossary/document.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml",
            );
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add_if_absent(
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument",
                    "glossary/document.xml",
                );
        }

        // Custom XML data parts (+ datastore itemProps for data binding).
        if !self.custom_xml.is_empty() && self.package.get_part("/customXml/item1.xml").is_none() {
            for (i, xml) in self.custom_xml.iter().enumerate() {
                let n = i + 1;
                let guid = format!("00000000-0000-0000-0000-{:012X}", n);
                self.package
                    .set_part(&format!("/customXml/item{n}.xml"), xml.as_bytes().to_vec());
                let props = format!(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><ds:datastoreItem ds:itemID="{{{guid}}}" xmlns:ds="http://schemas.openxmlformats.org/officeDocument/2006/customXml"><ds:schemaRefs/></ds:datastoreItem>"#
                );
                self.package
                    .set_part(&format!("/customXml/itemProps{n}.xml"), props.into_bytes());
                self.package.content_types.add_override(
                    &format!("/customXml/itemProps{n}.xml"),
                    "application/vnd.openxmlformats-officedocument.customXmlProperties+xml",
                );
                // itemN.xml -> itemPropsN.xml relationship.
                self.package
                    .get_or_create_part_rels(&format!("/customXml/item{n}.xml"))
                    .add_if_absent(
                        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps",
                        &format!("itemProps{n}.xml"),
                    );
                // document -> customXml/itemN.xml relationship.
                self.package
                    .get_or_create_part_rels(&self.doc_part_name)
                    .add_if_absent(
                        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml",
                        &format!("../customXml/item{n}.xml"),
                    );
            }
        }

        Ok(())
    }

    // ---- Paragraph access ----

    /// Get immutable references to all paragraphs.
    pub fn paragraphs(&self) -> Vec<ParagraphRef<'_>> {
        self.document
            .body
            .paragraphs()
            .map(|p| ParagraphRef { inner: p })
            .collect()
    }

    /// Add a paragraph with the given text and return a mutable reference.
    pub fn add_paragraph(&mut self, text: &str) -> Paragraph<'_> {
        let mut p = CT_P::new();
        if !text.is_empty() {
            p.add_run(text);
        }
        self.document.body.content.push(BodyContent::Paragraph(p));
        match self.document.body.content.last_mut().unwrap() {
            BodyContent::Paragraph(p) => Paragraph { inner: p },
            _ => unreachable!(),
        }
    }

    /// Append a content control (structured document tag). `placeholder` is the
    /// display text shown inside the control.
    pub fn add_content_control(
        &mut self,
        kind: zavora_docx_oxml::sdt::SdtKind,
        tag: &str,
        placeholder: Option<&str>,
    ) {
        let mut sdt = zavora_docx_oxml::sdt::CT_Sdt::new(kind, tag);
        sdt.text = placeholder.map(|s| s.to_string());
        if let Ok(bytes) = sdt.to_bytes() {
            self.document.body.content.push(BodyContent::RawXml(bytes));
        }
    }

    /// Append a block-level mathematical equation built from a
    /// [`MathNode`](zavora_docx_oxml::math::MathNode) tree.
    pub fn add_equation(&mut self, math: &zavora_docx_oxml::math::MathNode) {
        if let Ok(bytes) = math.to_omath_para_bytes() {
            // Math is paragraph content (EG_PContent): wrap the oMathPara in a
            // w:p, the way Word writes block equations. A bare oMathPara under
            // w:body is schema-invalid and Word rejects the whole file.
            let mut p = b"<w:p>".to_vec();
            p.extend_from_slice(&bytes);
            p.extend_from_slice(b"</w:p>");
            self.document.body.content.push(BodyContent::RawXml(p));
        }
    }

    /// Append a block-level equation parsed from a LaTeX-subset string
    /// (e.g. `\frac{a}{b}^2`, `\sum_{i=1}^{n} i`, `\sqrt{x}`).
    pub fn add_equation_latex(&mut self, latex: &str) {
        let math = zavora_docx_oxml::math::from_latex(latex);
        self.add_equation(&math);
    }

    /// Append a rectangular text box containing `lines`, sized in inches.
    pub fn add_text_box(&mut self, width: Length, height: Length, lines: Vec<String>) {
        let shape = zavora_docx_oxml::shapes::Shape::text_box(
            zavora_docx_oxml::units::Emu(width.to_emu()),
            zavora_docx_oxml::units::Emu(height.to_emu()),
            lines,
        );
        self.push_shape(shape);
    }

    /// Append a preset shape (e.g. "rect", "ellipse", "roundRect", "rightArrow"),
    /// sized in inches, with an optional solid fill color (hex).
    pub fn add_shape(&mut self, width: Length, height: Length, geom: &str, fill: Option<&str>) {
        let mut shape = zavora_docx_oxml::shapes::Shape::preset(
            zavora_docx_oxml::units::Emu(width.to_emu()),
            zavora_docx_oxml::units::Emu(height.to_emu()),
            geom,
        );
        shape.fill = fill.map(|s| s.to_string());
        self.push_shape(shape);
    }

    /// Wrap a shape's drawing run in a paragraph and push it into the body.
    fn push_shape(&mut self, shape: zavora_docx_oxml::shapes::Shape) {
        if let Ok(run) = shape.to_run_bytes() {
            let mut p = b"<w:p>".to_vec();
            p.extend_from_slice(&run);
            p.extend_from_slice(b"</w:p>");
            self.document.body.content.push(BodyContent::RawXml(p));
        }
    }

    /// Append a chart (bar/column/line/pie/area). Creates a chart part, wires
    /// the content-type and relationship, and inserts the referencing drawing.
    pub fn add_chart(
        &mut self,
        chart: &zavora_docx_oxml::chart::Chart,
        width: Length,
        height: Length,
    ) {
        use zavora_docx_opc::relationship::rel_types;
        let part_xml = match chart.to_part_bytes() {
            Ok(b) => b,
            Err(_) => return,
        };
        // Unique chart part name.
        let n = self
            .package
            .parts
            .keys()
            .filter(|k| k.starts_with("/word/charts/chart"))
            .count()
            + 1;
        let part_name = format!("/word/charts/chart{n}.xml");
        self.package.set_part(&part_name, part_xml);
        self.package.content_types.add_override(
            &part_name,
            "application/vnd.openxmlformats-officedocument.drawingml.chart+xml",
        );
        // Relationship from the document part to the chart part.
        let rel_target = format!("charts/chart{n}.xml");
        let rel_id = self
            .package
            .get_or_create_part_rels(&self.doc_part_name)
            .add(rel_types::CHART, &rel_target);
        if let Ok(run) = chart.to_run_bytes(
            &rel_id,
            zavora_docx_oxml::units::Emu(width.to_emu()),
            zavora_docx_oxml::units::Emu(height.to_emu()),
        ) {
            let mut p = b"<w:p>".to_vec();
            p.extend_from_slice(&run);
            p.extend_from_slice(b"</w:p>");
            self.document.body.content.push(BodyContent::RawXml(p));
        }
    }

    /// Get the number of paragraphs.
    pub fn paragraph_count(&self) -> usize {
        self.document.body.paragraphs().count()
    }

    /// The paragraph at body content `index`, counting paragraphs and tables
    /// alike, or `None` when the content there is not a paragraph or the index
    /// is past the end.
    ///
    /// # Example
    ///
    /// ```
    /// use zavora_docx::Document;
    ///
    /// let mut doc = Document::new();
    /// doc.add_table(1, 1);
    /// doc.add_paragraph("after the table");
    /// assert!(doc.paragraph_at(0).is_none());
    /// assert_eq!(doc.paragraph_at(1).unwrap().text(), "after the table");
    /// ```
    pub fn paragraph_at(&self, index: usize) -> Option<ParagraphRef<'_>> {
        match self.document.body.content.get(index)? {
            BodyContent::Paragraph(p) => Some(ParagraphRef { inner: p }),
            _ => None,
        }
    }

    /// Get a mutable reference to a paragraph by index (among paragraphs only).
    pub fn paragraph_mut(&mut self, index: usize) -> Option<Paragraph<'_>> {
        self.document
            .body
            .paragraphs_mut()
            .nth(index)
            .map(|p| Paragraph { inner: p })
    }

    // ---- Table access ----

    /// Get immutable references to all tables.
    pub fn tables(&self) -> Vec<TableRef<'_>> {
        self.document
            .body
            .tables()
            .map(|t| TableRef { inner: t })
            .collect()
    }

    /// Get a mutable reference to the nth table in the document.
    pub fn table_mut(&mut self, index: usize) -> Option<Table<'_>> {
        self.document
            .body
            .tables_mut()
            .nth(index)
            .map(|t| Table { inner: t })
    }

    /// Add a table with the specified number of rows and columns.
    /// Returns a mutable reference for further configuration.
    pub fn add_table(&mut self, rows: usize, cols: usize) -> Table<'_> {
        use zavora_docx_oxml::table::{
            CT_Row, CT_TblGrid, CT_TblGridCol, CT_TblPr, CT_TblWidth, CT_Tc,
        };
        use zavora_docx_oxml::units::Twips;

        // Default column width: divide 9360tw (6.5" printable at 1" margins) evenly.
        // A zero-column table gets no grid columns rather than a division by zero.
        let col_width = Twips(9360 / cols.clamp(1, 9360) as i32);

        let grid = CT_TblGrid {
            columns: (0..cols)
                .map(|_| CT_TblGridCol { width: col_width })
                .collect(),
        };

        let mut tbl = CT_Tbl::new();
        tbl.properties = Some(CT_TblPr {
            width: Some(CT_TblWidth::dxa(col_width.0.saturating_mul(cols as i32))),
            ..Default::default()
        });
        tbl.grid = Some(grid);

        for _ in 0..rows {
            let mut row = CT_Row::new();
            for _ in 0..cols {
                row.cells.push(CT_Tc::new());
            }
            tbl.rows.push(row);
        }

        self.document.body.content.push(BodyContent::Table(tbl));
        match self.document.body.content.last_mut().unwrap() {
            BodyContent::Table(t) => Table { inner: t },
            _ => unreachable!(),
        }
    }

    /// Get the number of tables.
    pub fn table_count(&self) -> usize {
        self.document.body.tables().count()
    }

    // ---- Content insertion ----

    /// Get the number of body content elements (paragraphs + tables).
    pub fn content_count(&self) -> usize {
        self.document.body.content_count()
    }

    /// Insert a paragraph at the given body index.
    ///
    /// Returns a mutable `Paragraph` for further configuration. An index past
    /// the end appends, as [`Self::insert_toc`] and
    /// [`Self::add_page_background_at`] do.
    pub fn insert_paragraph(&mut self, index: usize, text: &str) -> Paragraph<'_> {
        let mut p = CT_P::new();
        if !text.is_empty() {
            p.add_run(text);
        }
        let index = index.min(self.document.body.content.len());
        self.document.body.insert_paragraph(index, p);
        match &mut self.document.body.content[index] {
            BodyContent::Paragraph(p) => Paragraph { inner: p },
            _ => unreachable!(),
        }
    }

    /// Insert a table at the given body index.
    ///
    /// Returns a mutable `Table` for further configuration. An index past the
    /// end appends.
    pub fn insert_table(&mut self, index: usize, rows: usize, cols: usize) -> Table<'_> {
        use zavora_docx_oxml::table::{
            CT_Row, CT_TblGrid, CT_TblGridCol, CT_TblPr, CT_TblWidth, CT_Tc,
        };
        use zavora_docx_oxml::units::Twips;

        let col_width = Twips(9360 / cols.clamp(1, 9360) as i32);
        let grid = CT_TblGrid {
            columns: (0..cols)
                .map(|_| CT_TblGridCol { width: col_width })
                .collect(),
        };

        let mut tbl = CT_Tbl::new();
        tbl.properties = Some(CT_TblPr {
            width: Some(CT_TblWidth::dxa(col_width.0.saturating_mul(cols as i32))),
            ..Default::default()
        });
        tbl.grid = Some(grid);

        for _ in 0..rows {
            let mut row = CT_Row::new();
            for _ in 0..cols {
                row.cells.push(CT_Tc::new());
            }
            tbl.rows.push(row);
        }

        let index = index.min(self.document.body.content.len());
        self.document.body.insert_table(index, tbl);
        match &mut self.document.body.content[index] {
            BodyContent::Table(t) => Table { inner: t },
            _ => unreachable!(),
        }
    }

    /// Find the body content index of the first paragraph containing the given text.
    pub fn find_content_index(&self, text: &str) -> Option<usize> {
        self.document.body.find_paragraph_index(text)
    }

    /// Replace the words of the paragraph at `index` in the body's content, keeping everything
    /// about it that is not words.
    ///
    /// The obvious way — remove the content and insert a plain paragraph — is what the capability
    /// server did, and it turned a heading into body text: the new words arrived and the style,
    /// the numbering and the run formatting went with the old ones. Editing the text of a heading
    /// should leave a heading.
    ///
    /// The first run's formatting is kept and carries the new text; any further runs go, because
    /// the caller has replaced the whole paragraph's words and there is nothing left for them to
    /// format. Returns false when `index` is not a paragraph — a table is not a paragraph, and
    /// replacing one with text would delete it.
    pub fn set_paragraph_text(&mut self, index: usize, text: &str) -> bool {
        use zavora_docx_oxml::document::BodyContent;

        let Some(content) = self.document.body.content.get_mut(index) else {
            return false;
        };
        let BodyContent::Paragraph(paragraph) = content else {
            return false;
        };

        // Keep the first run whole and give it the new words, so bold body text stays bold and a
        // heading stays a heading.
        use zavora_docx_oxml::text::{CT_R, CT_Text, RunContent};

        if let Some(first) = paragraph.runs.first_mut() {
            first.content = vec![RunContent::Text(CT_Text::new(text))];
            paragraph.runs.truncate(1);
        } else {
            paragraph.runs.push(CT_R::new(text));
        }
        true
    }

    /// Remove the content at the given body index.
    ///
    /// Returns `true` if an element was removed, `false` if the index was out of bounds.
    pub fn remove_content(&mut self, index: usize) -> bool {
        self.document.body.remove(index).is_some()
    }

    // ---- Image support ----

    /// Add an inline image to the document.
    ///
    /// Embeds the image data (PNG, JPEG, etc.) into the package and adds a
    /// paragraph containing the image. Returns a mutable reference to the
    /// paragraph for further configuration.
    ///
    /// `width` and `height` specify the display size.
    pub fn add_picture(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
    ) -> Paragraph<'_> {
        let rel_id = self.embed_image(image_data, image_filename);

        let inline = CT_Inline::new(&rel_id, width.to_emu(), height.to_emu());

        let drawing = CT_Drawing::inline(inline);
        let run = CT_R {
            properties: None,
            content: vec![RunContent::Drawing(drawing)],
            extra_xml: Vec::new(),
        };

        let mut p = CT_P::new();
        p.runs.push(run);
        self.document.body.content.push(BodyContent::Paragraph(p));
        match self.document.body.content.last_mut().unwrap() {
            BodyContent::Paragraph(p) => Paragraph { inner: p },
            _ => unreachable!(),
        }
    }

    /// Add an inline picture with extra features (rotation, crop, border,
    /// shadow, flips, alt-text title) via
    /// [`PicProps`](zavora_docx_oxml::drawing::PicProps).
    pub fn add_picture_with(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
        props: zavora_docx_oxml::drawing::PicProps,
    ) -> Paragraph<'_> {
        let rel_id = self.embed_image(image_data, image_filename);
        let mut inline = CT_Inline::new(&rel_id, width.to_emu(), height.to_emu());
        inline.props = props;
        let drawing = CT_Drawing::inline(inline);
        let run = CT_R {
            properties: None,
            content: vec![RunContent::Drawing(drawing)],
            extra_xml: Vec::new(),
        };
        let mut p = CT_P::new();
        p.runs.push(run);
        self.document.body.content.push(BodyContent::Paragraph(p));
        match self.document.body.content.last_mut().unwrap() {
            BodyContent::Paragraph(p) => Paragraph { inner: p },
            _ => unreachable!(),
        }
    }

    /// Add a full-page background image behind text.
    ///
    /// The image is placed at position (0,0) relative to the page with
    /// dimensions matching the page size from section properties.
    /// It is inserted at the beginning of the document body so it renders
    /// behind all other content.
    pub fn add_background_image(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
    ) -> Paragraph<'_> {
        let rel_id = self.embed_image(image_data, image_filename);

        // Get page dimensions from section properties (default US Letter)
        let sect = self
            .document
            .body
            .sect_pr
            .as_ref()
            .cloned()
            .unwrap_or_else(CT_SectPr::default_letter);
        let page_width_emu = sect
            .page_width
            .unwrap_or(zavora_docx_oxml::units::Twips(12240))
            .to_emu()
            .0;
        let page_height_emu = sect
            .page_height
            .unwrap_or(zavora_docx_oxml::units::Twips(15840))
            .to_emu()
            .0;

        let anchor = CT_Anchor::background(&rel_id, page_width_emu, page_height_emu);
        let drawing = CT_Drawing::anchor(anchor);
        let run = CT_R {
            properties: None,
            content: vec![RunContent::Drawing(drawing)],
            extra_xml: Vec::new(),
        };

        let mut p = CT_P::new();
        p.runs.push(run);
        self.document.body.insert_paragraph(0, p);
        match &mut self.document.body.content[0] {
            BodyContent::Paragraph(p) => Paragraph { inner: p },
            _ => unreachable!(),
        }
    }

    /// Add an anchored (floating) image to the document.
    ///
    /// If `behind_text` is true, the image renders behind text content.
    /// The image is inserted at the beginning of the document body.
    pub fn add_anchored_image(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
        behind_text: bool,
    ) -> Paragraph<'_> {
        let rel_id = self.embed_image(image_data, image_filename);

        let mut anchor = CT_Anchor::background(&rel_id, width.to_emu(), height.to_emu());
        anchor.behind_doc = behind_text;

        let drawing = CT_Drawing::anchor(anchor);
        let run = CT_R {
            properties: None,
            content: vec![RunContent::Drawing(drawing)],
            extra_xml: Vec::new(),
        };

        let mut p = CT_P::new();
        p.runs.push(run);
        self.document.body.insert_paragraph(0, p);
        match &mut self.document.body.content[0] {
            BodyContent::Paragraph(p) => Paragraph { inner: p },
            _ => unreachable!(),
        }
    }

    /// Add a full-page (full-bleed) background image anchored to the page that
    /// the paragraph at `index` falls on. Unlike [`Self::add_background_image`] (which
    /// only covers page 1), this lets each page/spread have its own background —
    /// essential for children's books and illustrated interiors. Place a
    /// `page_break_before` paragraph at `index` so the image anchors to that page.
    pub fn add_page_background_at(
        &mut self,
        index: usize,
        image_data: &[u8],
        image_filename: &str,
    ) -> usize {
        let rel_id = self.embed_image(image_data, image_filename);
        let sect = self
            .document
            .body
            .sect_pr
            .as_ref()
            .cloned()
            .unwrap_or_else(CT_SectPr::default_letter);
        let pw = sect
            .page_width
            .unwrap_or(zavora_docx_oxml::units::Twips(12240))
            .to_emu()
            .0;
        let ph = sect
            .page_height
            .unwrap_or(zavora_docx_oxml::units::Twips(15840))
            .to_emu()
            .0;

        let anchor = CT_Anchor::background(&rel_id, pw, ph);
        let drawing = CT_Drawing::anchor(anchor);
        let mut p = CT_P::new();
        p.runs.push(CT_R {
            properties: None,
            content: vec![RunContent::Drawing(drawing)],
            extra_xml: Vec::new(),
        });
        let at = index.min(self.document.body.content.len());
        self.document.body.insert_paragraph(at, p);
        at
    }

    /// Return the next unique image number and bump the counter.
    fn next_image_number(&mut self) -> usize {
        self.image_counter += 1;
        self.image_counter
    }

    /// Embed an image into the OPC package and return the relationship ID.
    ///
    /// Public so callers can pre-embed an image and then pass the returned
    /// `rel_id` to [`crate::Cell::add_picture`] for inline cell images.
    pub fn embed_image(&mut self, image_data: &[u8], filename: &str) -> String {
        use zavora_docx_opc::relationship::rel_types;

        // Determine content type from extension
        let ext = filename.rsplit('.').next().unwrap_or("png").to_lowercase();
        let content_type = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "bmp" => "image/bmp",
            "tiff" | "tif" => "image/tiff",
            "svg" => "image/svg+xml",
            _ => "image/png",
        };

        // Generate a unique part name using cached counter
        let image_num = self.next_image_number();
        let part_name = format!("/word/media/image{image_num}.{ext}");

        // Store the image data
        self.package.set_part(&part_name, image_data.to_vec());

        // Add content type override
        self.package.content_types.add_default(&ext, content_type);

        // Add relationship
        let rel_target = format!("media/image{image_num}.{ext}");
        let rels = self.package.get_or_create_part_rels(&self.doc_part_name);
        rels.add(rel_types::IMAGE, &rel_target)
    }

    // ---- Header/Footer ----

    /// Set the default header text.
    ///
    /// Creates a header part with the given text and references it from
    /// the section properties.
    pub fn set_header(&mut self, text: &str) {
        self.set_header_footer_part(text, true, HdrFtrType::Default);
    }

    /// Enable automatic hyphenation — breaks long words across lines, reducing
    /// the large inter-word gaps that justified body text otherwise produces.
    pub fn set_auto_hyphenation(&mut self, val: bool) {
        self.auto_hyphenation = val;
    }

    /// Set the default tab stop width (the spacing of automatic tabs).
    pub fn set_default_tab_stop(&mut self, width: Length) {
        self.settings.default_tab_stop = Some(zavora_docx_oxml::units::Twips(width.to_twips()));
    }

    /// Enable mirror margins (inside/outside margins for double-sided printing).
    pub fn set_mirror_margins(&mut self, val: bool) {
        self.settings.mirror_margins = val;
    }

    /// Enable the track-changes (revisions) flag.
    pub fn set_track_changes(&mut self, val: bool) {
        self.settings.track_changes = val;
    }

    /// List all tracked changes (revisions) across body and table paragraphs.
    /// Returns (id, author, is_insertion) per change, in document order.
    pub fn tracked_changes(&self) -> Vec<(String, String, bool)> {
        let mut out = Vec::new();
        for p in self.document.body.paragraphs() {
            out.extend(p.tracked_changes());
        }
        for t in self.document.body.tables() {
            for row in &t.rows {
                for cell in &row.cells {
                    for p in cell.paragraphs() {
                        out.extend(p.tracked_changes());
                    }
                }
            }
        }
        out
    }

    /// Accept tracked changes: insertions become permanent, deletions are removed.
    /// `id = None` resolves all changes. Returns the count resolved.
    pub fn accept_tracked_changes(&mut self, id: Option<&str>) -> usize {
        self.resolve_all(id, true)
    }

    /// Reject tracked changes: insertions are removed, deletions are restored.
    /// `id = None` resolves all changes. Returns the count resolved.
    pub fn reject_tracked_changes(&mut self, id: Option<&str>) -> usize {
        self.resolve_all(id, false)
    }

    fn resolve_all(&mut self, id: Option<&str>, accept: bool) -> usize {
        let mut n = 0;
        for p in self.document.body.paragraphs_mut() {
            n += p.resolve_tracked_changes(id, accept);
        }
        for t in self.document.body.tables_mut() {
            for row in &mut t.rows {
                for cell in &mut row.cells {
                    for p in cell.paragraphs_mut() {
                        n += p.resolve_tracked_changes(id, accept);
                    }
                }
            }
        }
        n
    }

    /// Set the document open zoom level as a percentage.
    pub fn set_zoom(&mut self, percent: u32) {
        self.settings.zoom_percent = Some(percent);
    }

    /// Force Word to recalculate fields (TOC, PAGEREF) when the document opens.
    pub fn set_update_fields(&mut self) {
        self.update_fields = true;
    }

    /// Set the default proofing/theme language (e.g. "en-US", "fr-FR").
    pub fn set_document_language(&mut self, lang: &str) {
        self.settings.theme_font_lang = Some(zavora_docx_oxml::settings::ThemeFontLang {
            val: Some(lang.to_string()),
            ..Default::default()
        });
    }

    /// Set a professionally-styled running header: centered, italic, small-caps,
    /// with a touch of letter spacing — the look used in published fiction.
    /// When `verso` differs from `recto`, configures distinct even/odd-page
    /// headers (author on the left page, title on the right).
    pub fn set_running_header(&mut self, verso: &str, recto: &str) {
        use zavora_docx_opc::relationship::rel_types;
        use zavora_docx_oxml::text::CT_R;

        let build = |text: &str| -> Vec<u8> {
            let mut hf = CT_HdrFtr::new();
            let mut p = CT_P::new();
            p.properties = Some(CT_PPr {
                jc: Some(zavora_docx_oxml::shared::ST_Jc::Center),
                ..Default::default()
            });
            let mut r = CT_R::new(text);
            r.properties = Some(CT_RPr {
                italic: Some(true),
                italic_cs: Some(true),
                small_caps: Some(true),
                spacing: Some(zavora_docx_oxml::units::Twips(10)),
                ..Default::default()
            });
            p.runs.push(r);
            hf.paragraphs.push(p);
            hf.to_xml_header().expect("header serialization failed")
        };

        let mut add = |text: &str, ty: HdrFtrType, suffix: &str| {
            let part = format!("/word/header{suffix}1.xml");
            self.package.set_part(&part, build(text));
            self.package.content_types.add_override(
                &part,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml",
            );
            let rel_id = self
                .package
                .get_or_create_part_rels(&self.doc_part_name)
                .add(rel_types::HEADER, &format!("header{suffix}1.xml"));
            let sect = self.section_properties_mut();
            sect.header_refs.retain(|h| h.hdr_ftr_type != ty);
            sect.header_refs.push(HdrFtrRef {
                hdr_ftr_type: ty,
                rel_id,
            });
        };

        if verso == recto {
            add(recto, HdrFtrType::Default, "");
        } else {
            // Odd (recto) = default page header; even (verso) = Even header.
            add(recto, HdrFtrType::Default, "");
            add(verso, HdrFtrType::Even, "Even");
            self.even_odd_headers = true;
        }
    }

    /// Set the default footer text.
    pub fn set_footer(&mut self, text: &str) {
        self.set_header_footer_part(text, false, HdrFtrType::Default);
    }

    /// Set a footer with a centered page number field.
    pub fn set_footer_page_number(&mut self) {
        use zavora_docx_opc::relationship::rel_types;
        use zavora_docx_oxml::text::{CT_R, FieldType, RunContent};

        let mut hdr_ftr = CT_HdrFtr::new();
        let mut p = CT_P::new();

        // Center alignment
        let ppr = CT_PPr {
            jc: Some(zavora_docx_oxml::shared::ST_Jc::Center),
            ..Default::default()
        };
        p.properties = Some(ppr);

        // Add a run with PAGE field
        let mut run = CT_R::new("");
        run.content = vec![RunContent::Field {
            field_type: FieldType::Page,
        }];
        p.runs.push(run);

        hdr_ftr.paragraphs.push(p);

        let part_name = "/word/footer1.xml";
        let xml = hdr_ftr
            .to_xml_footer()
            .expect("footer serialization failed");

        self.package.set_part(part_name, xml);
        self.package.content_types.add_override(
            part_name,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml",
        );

        let rel_target = "footer1.xml";
        let rels = self.package.get_or_create_part_rels(&self.doc_part_name);
        let rel_id = rels.add(rel_types::FOOTER, rel_target);

        let sect = self.section_properties_mut();
        sect.footer_refs
            .retain(|r| r.hdr_ftr_type != HdrFtrType::Default);
        sect.footer_refs.push(HdrFtrRef {
            hdr_ftr_type: HdrFtrType::Default,
            rel_id,
        });
    }

    /// Set the first-page header text.
    pub fn set_first_page_header(&mut self, text: &str) {
        self.set_different_first_page(true);
        self.set_header_footer_part(text, true, HdrFtrType::First);
    }

    /// Set the first-page footer text.
    pub fn set_first_page_footer(&mut self, text: &str) {
        self.set_different_first_page(true);
        self.set_header_footer_part(text, false, HdrFtrType::First);
    }

    fn set_header_footer_part(&mut self, text: &str, is_header: bool, hdr_type: HdrFtrType) {
        use zavora_docx_opc::relationship::rel_types;

        let mut hdr_ftr = CT_HdrFtr::new();
        let mut p = CT_P::new();
        if !text.is_empty() {
            p.add_run(text);
        }
        hdr_ftr.paragraphs.push(p);

        // Determine part name based on type
        let type_suffix = match hdr_type {
            HdrFtrType::Default => "",
            HdrFtrType::First => "First",
            HdrFtrType::Even => "Even",
        };
        let (part_name, rel_type, content_type) = if is_header {
            (
                format!("/word/header{type_suffix}1.xml"),
                rel_types::HEADER,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml",
            )
        } else {
            (
                format!("/word/footer{type_suffix}1.xml"),
                rel_types::FOOTER,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml",
            )
        };

        // Serialize the header/footer
        let xml = if is_header {
            hdr_ftr
                .to_xml_header()
                .expect("header serialization failed")
        } else {
            hdr_ftr
                .to_xml_footer()
                .expect("footer serialization failed")
        };

        self.package.set_part(&part_name, xml);
        self.package
            .content_types
            .add_override(&part_name, content_type);

        // Add relationship
        let rel_target = part_name.trim_start_matches("/word/");
        let rels = self.package.get_or_create_part_rels(&self.doc_part_name);
        let rel_id = rels.add(rel_type, rel_target);

        // Add reference in section properties
        let sect = self.section_properties_mut();
        let refs = if is_header {
            &mut sect.header_refs
        } else {
            &mut sect.footer_refs
        };

        // Remove existing ref of same type
        refs.retain(|r| r.hdr_ftr_type != hdr_type);
        refs.push(HdrFtrRef {
            hdr_ftr_type: hdr_type,
            rel_id,
        });
    }

    /// Get the default header text, if set.
    pub fn header_text(&self) -> Option<String> {
        self.get_header_footer_text(true, HdrFtrType::Default)
    }

    /// Get the default footer text, if set.
    pub fn footer_text(&self) -> Option<String> {
        self.get_header_footer_text(false, HdrFtrType::Default)
    }

    /// Set the default header to an inline image.
    ///
    /// Creates a header part with an image paragraph. The image is embedded
    /// in the header part's relationships.
    pub fn set_header_image(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
    ) {
        self.set_header_footer_image_part(
            image_data,
            image_filename,
            width,
            height,
            true,
            HdrFtrType::Default,
        );
    }

    /// Set the default footer to an inline image.
    pub fn set_footer_image(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
    ) {
        self.set_header_footer_image_part(
            image_data,
            image_filename,
            width,
            height,
            false,
            HdrFtrType::Default,
        );
    }

    /// Set a header from raw XML bytes with associated images.
    ///
    /// This is useful for copying complex headers from template documents
    /// that contain grouped shapes, VML, or other elements not easily
    /// recreated through the high-level API.
    ///
    /// Each entry in `images` is `(rel_id, image_data, image_filename)`:
    /// - `rel_id`: the relationship ID referenced in the header XML (e.g. "rId1")
    /// - `image_data`: the raw image bytes
    /// - `image_filename`: used to derive the part name and content type (e.g. "image5.png")
    pub fn set_raw_header_with_images(
        &mut self,
        header_xml: Vec<u8>,
        images: &[(&str, &[u8], &str)],
        hdr_type: HdrFtrType,
    ) {
        self.set_raw_hdr_ftr_with_images(header_xml, images, true, hdr_type);
    }

    /// Set a footer from raw XML bytes with associated images.
    pub fn set_raw_footer_with_images(
        &mut self,
        footer_xml: Vec<u8>,
        images: &[(&str, &[u8], &str)],
        hdr_type: HdrFtrType,
    ) {
        self.set_raw_hdr_ftr_with_images(footer_xml, images, false, hdr_type);
    }

    fn set_raw_hdr_ftr_with_images(
        &mut self,
        xml: Vec<u8>,
        images: &[(&str, &[u8], &str)],
        is_header: bool,
        hdr_type: HdrFtrType,
    ) {
        use zavora_docx_opc::relationship::rel_types;

        let type_suffix = match hdr_type {
            HdrFtrType::Default => "",
            HdrFtrType::First => "First",
            HdrFtrType::Even => "Even",
        };
        let (part_name, rel_type, content_type) = if is_header {
            (
                format!("/word/header{type_suffix}1.xml"),
                rel_types::HEADER,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml",
            )
        } else {
            (
                format!("/word/footer{type_suffix}1.xml"),
                rel_types::FOOTER,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml",
            )
        };

        // Store the raw header/footer XML
        self.package.set_part(&part_name, xml);
        self.package
            .content_types
            .add_override(&part_name, content_type);

        // Store each image and create relationships with the specified rel_ids
        for &(rel_id, image_data, image_filename) in images {
            let ext = image_filename
                .rsplit('.')
                .next()
                .unwrap_or("png")
                .to_lowercase();
            let img_content_type = match ext.as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                _ => "image/png",
            };

            let image_num = self.next_image_number();
            let img_part_name = format!("/word/media/image{image_num}.{ext}");
            self.package.set_part(&img_part_name, image_data.to_vec());
            self.package
                .content_types
                .add_default(&ext, img_content_type);

            // Create relationship in the header/footer part's rels with the EXACT rel_id
            let img_rel_target = format!("media/image{image_num}.{ext}");
            let hdr_rels = self.package.get_or_create_part_rels(&part_name);
            hdr_rels.add_with_id(rel_id, rel_types::IMAGE, &img_rel_target);
        }

        // Add relationship from document to header/footer
        let rel_target = part_name.trim_start_matches("/word/");
        let rels = self.package.get_or_create_part_rels(&self.doc_part_name);
        let rel_id = rels.add(rel_type, rel_target);

        // Add reference in section properties
        let sect = self.section_properties_mut();
        let refs = if is_header {
            &mut sect.header_refs
        } else {
            &mut sect.footer_refs
        };

        refs.retain(|r| r.hdr_ftr_type != hdr_type);
        refs.push(HdrFtrRef {
            hdr_ftr_type: hdr_type,
            rel_id,
        });
    }

    /// Set the default header to an inline image with a colored background.
    ///
    /// Creates a header part where the paragraph has shading fill set to
    /// `bg_color` (hex string, e.g. "000000" for black) and contains the
    /// inline image.
    pub fn set_header_image_with_background(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
        bg_color: &str,
    ) {
        self.set_header_footer_image_bg_part(
            image_data,
            image_filename,
            width,
            height,
            Some(bg_color),
            true,
            HdrFtrType::Default,
        );
    }

    /// Set the first-page header to an inline image.
    pub fn set_first_page_header_image(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
    ) {
        self.set_different_first_page(true);
        self.set_header_footer_image_part(
            image_data,
            image_filename,
            width,
            height,
            true,
            HdrFtrType::First,
        );
    }

    fn set_header_footer_image_part(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
        is_header: bool,
        hdr_type: HdrFtrType,
    ) {
        use zavora_docx_opc::relationship::rel_types;

        // Determine part name based on type
        let type_suffix = match hdr_type {
            HdrFtrType::Default => "",
            HdrFtrType::First => "First",
            HdrFtrType::Even => "Even",
        };
        let (part_name, rel_type, content_type) = if is_header {
            (
                format!("/word/header{type_suffix}1.xml"),
                rel_types::HEADER,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml",
            )
        } else {
            (
                format!("/word/footer{type_suffix}1.xml"),
                rel_types::FOOTER,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml",
            )
        };

        // Embed the image in the package
        let ext = image_filename
            .rsplit('.')
            .next()
            .unwrap_or("png")
            .to_lowercase();
        let img_content_type = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            _ => "image/png",
        };

        // Generate unique image name using cached counter
        let image_num = self.next_image_number();
        let img_part_name = format!("/word/media/image{image_num}.{ext}");
        self.package.set_part(&img_part_name, image_data.to_vec());
        self.package
            .content_types
            .add_default(&ext, img_content_type);

        // Create image relationship in the HEADER/FOOTER part's rels
        let img_rel_target = format!("media/image{image_num}.{ext}");
        let hdr_rels = self.package.get_or_create_part_rels(&part_name);
        let img_rel_id = hdr_rels.add(rel_types::IMAGE, &img_rel_target);

        // Build header/footer with image paragraph
        let inline = CT_Inline::new(&img_rel_id, width.to_emu(), height.to_emu());
        let drawing = CT_Drawing::inline(inline);
        let run = CT_R {
            properties: None,
            content: vec![RunContent::Drawing(drawing)],
            extra_xml: Vec::new(),
        };

        let mut hdr_ftr = CT_HdrFtr::new();
        let mut p = CT_P::new();
        p.runs.push(run);
        hdr_ftr.paragraphs.push(p);

        // Serialize
        let xml = if is_header {
            hdr_ftr
                .to_xml_header()
                .expect("header serialization failed")
        } else {
            hdr_ftr
                .to_xml_footer()
                .expect("footer serialization failed")
        };

        self.package.set_part(&part_name, xml);
        self.package
            .content_types
            .add_override(&part_name, content_type);

        // Add relationship from document to header/footer
        let rel_target = part_name.trim_start_matches("/word/");
        let rels = self.package.get_or_create_part_rels(&self.doc_part_name);
        let rel_id = rels.add(rel_type, rel_target);

        // Add reference in section properties
        let sect = self.section_properties_mut();
        let refs = if is_header {
            &mut sect.header_refs
        } else {
            &mut sect.footer_refs
        };

        refs.retain(|r| r.hdr_ftr_type != hdr_type);
        refs.push(HdrFtrRef {
            hdr_ftr_type: hdr_type,
            rel_id,
        });
    }

    fn set_header_footer_image_bg_part(
        &mut self,
        image_data: &[u8],
        image_filename: &str,
        width: Length,
        height: Length,
        bg_color: Option<&str>,
        is_header: bool,
        hdr_type: HdrFtrType,
    ) {
        use zavora_docx_opc::relationship::rel_types;
        use zavora_docx_oxml::properties::CT_Shd;

        // Determine part name based on type
        let type_suffix = match hdr_type {
            HdrFtrType::Default => "",
            HdrFtrType::First => "First",
            HdrFtrType::Even => "Even",
        };
        let (part_name, rel_type, content_type) = if is_header {
            (
                format!("/word/header{type_suffix}1.xml"),
                rel_types::HEADER,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml",
            )
        } else {
            (
                format!("/word/footer{type_suffix}1.xml"),
                rel_types::FOOTER,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml",
            )
        };

        // Embed the image in the package
        let ext = image_filename
            .rsplit('.')
            .next()
            .unwrap_or("png")
            .to_lowercase();
        let img_content_type = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            _ => "image/png",
        };

        let image_num = self.next_image_number();
        let img_part_name = format!("/word/media/image{image_num}.{ext}");
        self.package.set_part(&img_part_name, image_data.to_vec());
        self.package
            .content_types
            .add_default(&ext, img_content_type);

        // Create image relationship in the HEADER/FOOTER part's rels
        let img_rel_target = format!("media/image{image_num}.{ext}");
        let hdr_rels = self.package.get_or_create_part_rels(&part_name);
        let img_rel_id = hdr_rels.add(rel_types::IMAGE, &img_rel_target);

        // Build header/footer with image paragraph
        let inline = CT_Inline::new(&img_rel_id, width.to_emu(), height.to_emu());
        let drawing = CT_Drawing::inline(inline);
        let run = CT_R {
            properties: None,
            content: vec![RunContent::Drawing(drawing)],
            extra_xml: Vec::new(),
        };

        let mut hdr_ftr = CT_HdrFtr::new();
        let mut p = CT_P::new();
        p.runs.push(run);

        // Add background shading if requested
        if let Some(color) = bg_color {
            let ppr = CT_PPr {
                shading: Some(CT_Shd {
                    val: "clear".to_string(),
                    color: Some("auto".to_string()),
                    fill: Some(color.to_string()),
                }),
                ..Default::default()
            };
            p.properties = Some(ppr);
        }

        hdr_ftr.paragraphs.push(p);

        // Serialize
        let xml = if is_header {
            hdr_ftr
                .to_xml_header()
                .expect("header serialization failed")
        } else {
            hdr_ftr
                .to_xml_footer()
                .expect("footer serialization failed")
        };

        self.package.set_part(&part_name, xml);
        self.package
            .content_types
            .add_override(&part_name, content_type);

        // Add relationship from document to header/footer
        let rel_target = part_name.trim_start_matches("/word/");
        let rels = self.package.get_or_create_part_rels(&self.doc_part_name);
        let rel_id = rels.add(rel_type, rel_target);

        // Add reference in section properties
        let sect = self.section_properties_mut();
        let refs = if is_header {
            &mut sect.header_refs
        } else {
            &mut sect.footer_refs
        };

        refs.retain(|r| r.hdr_ftr_type != hdr_type);
        refs.push(HdrFtrRef {
            hdr_ftr_type: hdr_type,
            rel_id,
        });
    }

    fn get_header_footer_text(&self, is_header: bool, hdr_type: HdrFtrType) -> Option<String> {
        let sect = self.document.body.sect_pr.as_ref()?;
        let refs = if is_header {
            &sect.header_refs
        } else {
            &sect.footer_refs
        };
        let hdr_ref = refs.iter().find(|r| r.hdr_ftr_type == hdr_type)?;

        // Resolve the part
        let rels = self.package.get_part_rels(&self.doc_part_name)?;
        let rel = rels.get_by_id(&hdr_ref.rel_id)?;
        let part_name = OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
        let xml = self.package.get_part(&part_name)?;
        let hdr_ftr = CT_HdrFtr::from_xml(xml).ok()?;
        Some(hdr_ftr.text())
    }

    // ---- Numbering/Lists ----

    /// Ensure a numbering part exists, creating it and its relationship if needed.
    fn ensure_numbering(&mut self) -> &mut CT_Numbering {
        if self.numbering.is_none() {
            self.numbering = Some(CT_Numbering::new());

            // Set up numbering relationship and content type
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add(rel_types::NUMBERING, "numbering.xml");
            self.package.content_types.add_override(
                "/word/numbering.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml",
            );
        }
        self.numbering.as_mut().unwrap()
    }

    /// Add a bullet list item at the given indentation level (0-based).
    ///
    /// If no bullet list definition exists yet, one is created automatically.
    /// Returns a mutable `Paragraph` for further configuration.
    pub fn add_bullet_list_item(&mut self, text: &str, level: u32) -> Paragraph<'_> {
        // Find or create a bullet list numId
        let num_id = {
            let numbering = self.ensure_numbering();
            // Look for an existing bullet list
            let existing = numbering.nums.iter().find(|n| {
                numbering
                    .get_abstract_num_for(n.num_id)
                    .map(|a| {
                        a.levels.first().and_then(|l| l.num_fmt)
                            == Some(zavora_docx_oxml::numbering::ST_NumberFormat::Bullet)
                    })
                    .unwrap_or(false)
            });
            if let Some(existing) = existing {
                existing.num_id
            } else {
                numbering.add_bullet_list()
            }
        };

        let mut p = CT_P::new();
        if !text.is_empty() {
            p.add_run(text);
        }
        let ppr = CT_PPr {
            num_id: Some(num_id),
            num_ilvl: Some(level),
            ..Default::default()
        };
        p.properties = Some(ppr);

        self.document.body.content.push(BodyContent::Paragraph(p));
        match self.document.body.content.last_mut().unwrap() {
            BodyContent::Paragraph(p) => Paragraph { inner: p },
            _ => unreachable!(),
        }
    }

    /// Add a numbered list item at the given indentation level (0-based).
    ///
    /// If no numbered list definition exists yet, one is created automatically.
    /// Returns a mutable `Paragraph` for further configuration.
    pub fn add_numbered_list_item(&mut self, text: &str, level: u32) -> Paragraph<'_> {
        // Find or create a numbered list numId
        let num_id = {
            let numbering = self.ensure_numbering();
            // Look for an existing numbered list
            let existing = numbering.nums.iter().find(|n| {
                numbering
                    .get_abstract_num_for(n.num_id)
                    .map(|a| {
                        a.levels.first().and_then(|l| l.num_fmt)
                            == Some(zavora_docx_oxml::numbering::ST_NumberFormat::Decimal)
                    })
                    .unwrap_or(false)
            });
            if let Some(existing) = existing {
                existing.num_id
            } else {
                numbering.add_numbered_list()
            }
        };

        let mut p = CT_P::new();
        if !text.is_empty() {
            p.add_run(text);
        }
        let ppr = CT_PPr {
            num_id: Some(num_id),
            num_ilvl: Some(level),
            ..Default::default()
        };
        p.properties = Some(ppr);

        self.document.body.content.push(BodyContent::Paragraph(p));
        match self.document.body.content.last_mut().unwrap() {
            BodyContent::Paragraph(p) => Paragraph { inner: p },
            _ => unreachable!(),
        }
    }

    /// Add a list item with custom numbering format.
    /// `format`: "decimal", "upperRoman", "lowerRoman", "upperLetter", "lowerLetter", "bullet".
    /// `bullet_char`: custom bullet character (only used when format is "bullet"), e.g. "→", "★", "◆".
    pub fn add_custom_list_item(
        &mut self,
        text: &str,
        level: u32,
        format: &str,
        bullet_char: Option<&str>,
    ) -> Paragraph<'_> {
        use zavora_docx_oxml::numbering::ST_NumberFormat;
        let fmt = match format {
            "upperRoman" => ST_NumberFormat::UpperRoman,
            "lowerRoman" => ST_NumberFormat::LowerRoman,
            "upperLetter" => ST_NumberFormat::UpperLetter,
            "lowerLetter" => ST_NumberFormat::LowerLetter,
            "bullet" => ST_NumberFormat::Bullet,
            _ => ST_NumberFormat::Decimal,
        };
        let num_id = {
            let numbering = self.ensure_numbering();
            let abs_id = numbering.next_abstract_num_id();
            let mut abs = zavora_docx_oxml::numbering::CT_AbstractNum::new(abs_id);
            let mut lvl = zavora_docx_oxml::numbering::CT_Lvl::new(0);
            lvl.num_fmt = Some(fmt);
            lvl.start = Some(1);
            lvl.lvl_text = if let Some(ch) = bullet_char {
                Some(ch.to_string())
            } else {
                match fmt {
                    ST_NumberFormat::Bullet => Some("\u{2022}".to_string()),
                    _ => Some("%1.".to_string()),
                }
            };
            abs.levels.push(lvl);
            numbering.abstract_nums.push(abs);
            let nid = numbering.next_num_id();
            numbering.nums.push(zavora_docx_oxml::numbering::CT_Num {
                num_id: nid,
                abstract_num_id: abs_id,
                extra_xml: Vec::new(),
            });
            nid
        };

        let mut p = zavora_docx_oxml::text::CT_P::new();
        if !text.is_empty() {
            p.add_run(text);
        }
        p.properties = Some(zavora_docx_oxml::properties::CT_PPr {
            num_id: Some(num_id),
            num_ilvl: Some(level),
            ..Default::default()
        });
        self.document
            .body
            .content
            .push(zavora_docx_oxml::document::BodyContent::Paragraph(p));
        match self.document.body.content.last_mut().unwrap() {
            zavora_docx_oxml::document::BodyContent::Paragraph(p) => {
                crate::paragraph::Paragraph { inner: p }
            }
            _ => unreachable!(),
        }
    }

    // ---- Style access ----

    /// Get all styles.
    pub fn styles(&self) -> Vec<Style<'_>> {
        self.styles
            .styles
            .iter()
            .map(|s| Style { inner: s })
            .collect()
    }

    /// Find a style by its ID.
    pub fn style(&self, style_id: &str) -> Option<Style<'_>> {
        self.styles.get_by_id(style_id).map(|s| Style { inner: s })
    }

    /// Find a style by its display name (case-sensitive) — mirrors python-docx
    /// `document.styles['Heading 1']`, which looks up by name.
    pub fn style_by_name(&self, name: &str) -> Option<Style<'_>> {
        self.styles
            .styles
            .iter()
            .find(|s| s.name.as_deref() == Some(name))
            .map(|s| Style { inner: s })
    }

    /// All styles of a given type (paragraph, character, table, numbering).
    pub fn styles_of_type(&self, ty: StyleType) -> Vec<Style<'_>> {
        self.styles
            .styles
            .iter()
            .filter(|s| s.style_type == ty)
            .map(|s| Style { inner: s })
            .collect()
    }

    /// The number of defined styles.
    pub fn style_count(&self) -> usize {
        self.styles.styles.len()
    }

    /// The default style for a given type, if one is marked default.
    pub fn default_style(&self, ty: StyleType) -> Option<Style<'_>> {
        self.styles
            .styles
            .iter()
            .find(|s| s.is_default && s.style_type == ty)
            .map(|s| Style { inner: s })
    }

    /// Resolve a style's inheritance chain via `basedOn`, from the style itself
    /// up to its root ancestor. Cycle-safe. Mirrors python-docx style.base_style
    /// traversal, returned as a ready-to-walk list (most-derived first).
    pub fn style_base_chain(&self, style_id: &str) -> Vec<Style<'_>> {
        let mut chain = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = Some(style_id.to_string());
        while let Some(id) = current {
            if !seen.insert(id.clone()) {
                break; // cycle guard
            }
            match self.styles.get_by_id(&id) {
                Some(s) => {
                    chain.push(Style { inner: s });
                    current = s.based_on.clone();
                }
                None => break,
            }
        }
        chain
    }

    // ---- Style manipulation ----

    /// Add a custom style to the document. If a style with the same id already
    /// exists (e.g. a shipped default like `Normal` or `Heading1`), it is
    /// replaced — letting each document override the look of any named style.
    pub fn add_style(&mut self, builder: StyleBuilder) {
        let style = builder.build();
        if let Some(existing) = self
            .styles
            .styles
            .iter_mut()
            .find(|s| s.style_id == style.style_id)
        {
            *existing = style;
        } else {
            self.styles.styles.push(style);
        }
    }

    /// Resolve the effective paragraph properties for a given style ID,
    /// walking the full inheritance chain (docDefaults → basedOn → ...).
    pub fn resolve_paragraph_properties(&self, style_id: Option<&str>) -> CT_PPr {
        style::resolve_paragraph_properties(style_id, &self.styles)
    }

    /// Resolve the effective run properties for the given paragraph and character styles,
    /// walking the full inheritance chain.
    pub fn resolve_run_properties(
        &self,
        para_style_id: Option<&str>,
        run_style_id: Option<&str>,
    ) -> CT_RPr {
        style::resolve_run_properties(para_style_id, run_style_id, &self.styles)
    }

    // ---- Section/Page setup ----

    /// Get the section properties (page size, margins).
    pub fn section_properties(&self) -> Option<&CT_SectPr> {
        self.document.body.sect_pr.as_ref()
    }

    /// All sections in document order — mirrors python-docx `doc.sections`.
    ///
    /// Non-final sections store their `sectPr` inside the last paragraph of the
    /// section (`pPr/sectPr`); the final section's `sectPr` lives on the body.
    /// This returns the paragraph-embedded ones first, then the body section.
    pub fn sections(&self) -> Vec<&CT_SectPr> {
        let mut out: Vec<&CT_SectPr> = self
            .document
            .body
            .paragraphs()
            .filter_map(|p| p.properties.as_ref().and_then(|ppr| ppr.sect_pr.as_ref()))
            .collect();
        if let Some(body) = self.document.body.sect_pr.as_ref() {
            out.push(body);
        }
        out
    }

    /// Number of sections in the document.
    pub fn section_count(&self) -> usize {
        self.sections().len()
    }

    /// Get a mutable reference to section properties, creating defaults if needed.
    pub fn section_properties_mut(&mut self) -> &mut CT_SectPr {
        self.document
            .body
            .sect_pr
            .get_or_insert_with(CT_SectPr::default_letter)
    }

    /// Set page size.
    pub fn set_page_size(&mut self, width: Length, height: Length) {
        let sect = self.section_properties_mut();
        sect.page_width = Some(width.as_twips());
        sect.page_height = Some(height.as_twips());
    }

    /// Set page orientation to landscape (swaps width and height if needed).
    pub fn set_landscape(&mut self) {
        let sect = self.section_properties_mut();
        sect.orientation = Some(ST_PageOrientation::Landscape);
        // Swap width/height if portrait dimensions
        if let (Some(w), Some(h)) = (sect.page_width, sect.page_height)
            && w.0 < h.0
        {
            sect.page_width = Some(h);
            sect.page_height = Some(w);
        }
    }

    /// Set page orientation to portrait (swaps width and height if needed).
    pub fn set_portrait(&mut self) {
        let sect = self.section_properties_mut();
        sect.orientation = Some(ST_PageOrientation::Portrait);
        // Swap width/height if landscape dimensions
        if let (Some(w), Some(h)) = (sect.page_width, sect.page_height)
            && w.0 > h.0
        {
            sect.page_width = Some(h);
            sect.page_height = Some(w);
        }
    }

    /// Set all page margins.
    pub fn set_margins(&mut self, top: Length, right: Length, bottom: Length, left: Length) {
        let sect = self.section_properties_mut();
        sect.margin_top = Some(top.as_twips());
        sect.margin_right = Some(right.as_twips());
        sect.margin_bottom = Some(bottom.as_twips());
        sect.margin_left = Some(left.as_twips());
    }

    /// Set equal-width column layout.
    pub fn set_columns(&mut self, num: u32, spacing: Length) {
        let sect = self.section_properties_mut();
        sect.columns = Some(CT_Columns {
            num: Some(num),
            space: Some(spacing.as_twips()),
            equal_width: Some(true),
            sep: None,
            columns: Vec::new(),
        });
    }

    /// Set header and footer distances from page edges.
    pub fn set_header_footer_distance(&mut self, header: Length, footer: Length) {
        let sect = self.section_properties_mut();
        sect.header_distance = Some(header.as_twips());
        sect.footer_distance = Some(footer.as_twips());
    }

    /// Set the gutter margin.
    pub fn set_gutter(&mut self, gutter: Length) {
        self.section_properties_mut().gutter = Some(gutter.as_twips());
    }

    /// Enable or disable different first page header/footer.
    pub fn set_different_first_page(&mut self, val: bool) {
        self.section_properties_mut().title_pg = Some(val);
    }

    // ---- Metadata access ----

    /// Get the document title.
    pub fn title(&self) -> Option<&str> {
        self.core_properties.as_ref()?.title.as_deref()
    }

    /// Set the document title.
    pub fn set_title(&mut self, title: &str) {
        self.ensure_core_properties().title = Some(title.to_string());
    }

    /// Get the document author/creator.
    pub fn author(&self) -> Option<&str> {
        self.core_properties.as_ref()?.creator.as_deref()
    }

    /// Set the document author/creator.
    pub fn set_author(&mut self, author: &str) {
        self.ensure_core_properties().creator = Some(author.to_string());
    }

    /// Get the document subject.
    pub fn subject(&self) -> Option<&str> {
        self.core_properties.as_ref()?.subject.as_deref()
    }

    /// Set the document subject.
    pub fn set_subject(&mut self, subject: &str) {
        self.ensure_core_properties().subject = Some(subject.to_string());
    }

    /// Get the document keywords.
    pub fn keywords(&self) -> Option<&str> {
        self.core_properties.as_ref()?.keywords.as_deref()
    }

    /// Set the document keywords.
    pub fn set_keywords(&mut self, keywords: &str) {
        self.ensure_core_properties().keywords = Some(keywords.to_string());
    }

    /// Set the document category (`cp:category`).
    pub fn set_category(&mut self, v: &str) {
        self.ensure_core_properties().category = Some(v.to_string());
    }

    /// Set the content status (`cp:contentStatus`, e.g. "Draft", "Final").
    pub fn set_content_status(&mut self, v: &str) {
        self.ensure_core_properties().content_status = Some(v.to_string());
    }

    /// Set the document identifier (`dc:identifier`).
    pub fn set_identifier(&mut self, v: &str) {
        self.ensure_core_properties().identifier = Some(v.to_string());
    }

    /// Set the document language (`dc:language`, e.g. "en-US").
    pub fn set_language(&mut self, v: &str) {
        self.ensure_core_properties().language = Some(v.to_string());
    }

    /// Set the revision number (`cp:revision`).
    pub fn set_revision(&mut self, v: &str) {
        self.ensure_core_properties().revision = Some(v.to_string());
    }

    /// Set the version (`cp:version`).
    pub fn set_version(&mut self, v: &str) {
        self.ensure_core_properties().version = Some(v.to_string());
    }

    /// Set the date last printed (`cp:lastPrinted`, W3CDTF, e.g. "2025-01-15T10:30:00Z").
    pub fn set_last_printed(&mut self, v: &str) {
        self.ensure_core_properties().last_printed = Some(v.to_string());
    }

    fn ensure_core_properties(&mut self) -> &mut CoreProperties {
        self.core_properties
            .get_or_insert_with(CoreProperties::default)
    }

    fn ensure_app_properties(&mut self) -> &mut zavora_docx_oxml::app_properties::AppProperties {
        self.app_properties.get_or_insert_with(Default::default)
    }

    /// Set the authoring application name (docProps/app.xml).
    pub fn set_application(&mut self, app: &str) {
        self.ensure_app_properties().application = Some(app.to_string());
    }

    /// Set the company name (docProps/app.xml).
    pub fn set_company(&mut self, company: &str) {
        self.ensure_app_properties().company = Some(company.to_string());
    }

    /// Embed a font in the document so it travels with the file. `data` is the
    /// raw TTF/OTF bytes; `family` is the font name as referenced in styles.
    /// Stored obfuscated (.odttf) per the OOXML embedded-font scheme.
    pub fn embed_font(&mut self, family: &str, data: &[u8]) {
        self.embedded_fonts
            .push((family.to_string(), data.to_vec()));
    }

    /// Add a reusable building block (Quick Part) by name with plain-text
    /// content, stored in the glossary document.
    pub fn add_building_block(&mut self, name: &str, content: &str) {
        self.building_blocks
            .push((name.to_string(), content.to_string()));
    }

    /// Attach a custom XML data part (arbitrary XML) to the document, with a
    /// datastore itemProps part so consumers can data-bind to it.
    pub fn add_custom_xml(&mut self, xml: &str) {
        self.custom_xml.push(xml.to_string());
    }

    // ---- Footnotes & Endnotes ----

    /// Create a hyperlink relationship for an external URL. Returns the relationship ID.
    /// Use the returned ID with `paragraph.add_hyperlink_run(text, Some(&rel_id), None)`.
    pub fn add_hyperlink_rel(&mut self, url: &str) -> String {
        self.package
            .get_or_create_part_rels(&self.doc_part_name)
            .add_external(zavora_docx_opc::relationship::rel_types::HYPERLINK, url)
    }

    /// Add a comment to the document. Returns the comment ID.
    /// Use the ID with `paragraph.comment_start(id)` and `paragraph.comment_end(id)` to mark the commented range.
    pub fn add_comment(&mut self, id: u32, author: &str, text: &str) {
        self.push_comment(id, author, text, None, false);
    }

    /// Add a threaded reply to an existing comment.
    pub fn add_comment_reply(&mut self, id: u32, parent_id: u32, author: &str, text: &str) {
        self.push_comment(id, author, text, Some(parent_id), false);
        // A reply must also be anchored in the body (Word hides comments with
        // no commentReference). Place its reference at the parent's anchor.
        if let Some(anchor) = self
            .comments
            .iter()
            .find(|c| c.id == parent_id)
            .and_then(|c| c.anchor_para)
        {
            if let Some(mut para) = self.paragraph_mut(anchor) {
                para.comment_reference(id);
            }
            if let Some(c) = self.comments.iter_mut().find(|c| c.id == id) {
                c.anchor_para = Some(anchor);
            }
        }
    }

    /// Record the body paragraph where a comment id is anchored, so replies can
    /// be placed at the same location.
    pub fn set_comment_anchor(&mut self, id: u32, para_index: usize) {
        if let Some(c) = self.comments.iter_mut().find(|c| c.id == id) {
            c.anchor_para = Some(para_index);
        }
    }

    /// Mark a comment (by id) as resolved/done.
    pub fn resolve_comment(&mut self, id: u32) {
        if let Some(c) = self.comments.iter_mut().find(|c| c.id == id) {
            c.resolved = true;
        }
    }

    fn push_comment(
        &mut self,
        id: u32,
        author: &str,
        text: &str,
        parent: Option<u32>,
        resolved: bool,
    ) {
        if self.comments.is_empty() {
            // Register the comments relationship once.
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add_if_absent(
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments",
                    "comments.xml",
                );
        }
        // Stable, unique paraId (8 hex digits) derived from the comment id.
        let para_id = format!("{:08X}", 0x1000_0000u32.wrapping_add(id));
        self.comments.push(CommentData {
            id,
            author: author.to_string(),
            text: text.to_string(),
            para_id,
            parent,
            resolved,
            anchor_para: None,
        });
    }

    /// Set a diagonal text watermark (e.g. "DRAFT", "CONFIDENTIAL") on every page.
    pub fn set_text_watermark(&mut self, text: &str, color: &str, rotation: Option<i32>) {
        let rot = rotation.unwrap_or(-45);
        let mut xml = String::new();
        xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>");
        xml.push_str("<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:v=\"urn:schemas-microsoft-com:vml\" xmlns:o=\"urn:schemas-microsoft-com:office:office\" xmlns:w10=\"urn:schemas-microsoft-com:office:word\">");
        xml.push_str("<w:p><w:r><w:pict>");
        xml.push_str("<v:shapetype id=\"_x0000_t136\" coordsize=\"21600,21600\" o:spt=\"136\" path=\"m,l21600,r,21600l21600,21600e\"/>");
        xml.push_str("<v:shape id=\"PowerPlusWaterMarkObject\" type=\"#_x0000_t136\" style=\"position:absolute;margin-left:0;margin-top:0;width:527.85pt;height:131.95pt;rotation:");
        xml.push_str(&rot.to_string());
        xml.push_str(";z-index:-251658752;mso-position-horizontal:center;mso-position-horizontal-relative:margin;mso-position-vertical:center;mso-position-vertical-relative:margin\" o:allowincell=\"f\" fillcolor=\"#");
        xml.push_str(color);
        xml.push_str("\" stroked=\"f\"><v:fill opacity=\".5\"/><v:textpath style=\"font-family:&quot;Calibri&quot;;font-size:1pt\" string=\"");
        xml.push_str(text);
        xml.push_str("\"/><w10:wrap anchorx=\"margin\" anchory=\"margin\"/></v:shape>");
        xml.push_str("</w:pict></w:r></w:p></w:hdr>");

        let rel_id = self
            .package
            .get_or_create_part_rels(&self.doc_part_name)
            .add(
                zavora_docx_opc::relationship::rel_types::HEADER,
                "header_watermark.xml",
            );
        self.package
            .set_part("/word/header_watermark.xml", xml.into_bytes());
        self.package.content_types.add_override(
            "/word/header_watermark.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml",
        );

        let sect_pr = self.section_properties_mut();
        use zavora_docx_oxml::header_footer::{HdrFtrRef, HdrFtrType};
        sect_pr
            .header_refs
            .retain(|h| h.hdr_ftr_type != HdrFtrType::Default);
        sect_pr.header_refs.push(HdrFtrRef {
            hdr_ftr_type: HdrFtrType::Default,
            rel_id,
        });
    }

    /// Add a footnote with the given text. Returns the footnote ID.
    /// Use the returned ID with `Run::footnote_ref(id)` to insert the reference in body text.
    pub fn add_footnote(&mut self, text: &str) -> i32 {
        let footnotes = self.footnotes.get_or_insert_with(|| {
            // Ensure relationship exists
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add(
                    zavora_docx_opc::relationship::rel_types::FOOTNOTES,
                    "footnotes.xml",
                );
            zavora_docx_oxml::footnotes::CT_Footnotes::new()
        });
        let id = footnotes.footnotes.iter().map(|f| f.id).max().unwrap_or(0) + 1;
        let mut para = zavora_docx_oxml::text::CT_P::new();
        para.add_run(text);
        footnotes
            .footnotes
            .push(zavora_docx_oxml::footnotes::CT_Footnote {
                id,
                paragraphs: vec![para],
            });
        id
    }

    /// Add an endnote with the given text. Returns the endnote ID.
    pub fn add_endnote(&mut self, text: &str) -> i32 {
        let endnotes = self.endnotes.get_or_insert_with(|| {
            self.package
                .get_or_create_part_rels(&self.doc_part_name)
                .add(
                    zavora_docx_opc::relationship::rel_types::ENDNOTES,
                    "endnotes.xml",
                );
            zavora_docx_oxml::footnotes::CT_Footnotes::new()
        });
        let id = endnotes.footnotes.iter().map(|f| f.id).max().unwrap_or(0) + 1;
        let mut para = zavora_docx_oxml::text::CT_P::new();
        para.add_run(text);
        endnotes
            .footnotes
            .push(zavora_docx_oxml::footnotes::CT_Footnote {
                id,
                paragraphs: vec![para],
            });
        id
    }

    /// Get all footnotes as (id, text) pairs.
    pub fn footnotes_list(&self) -> Vec<(i32, String)> {
        self.footnotes
            .as_ref()
            .map(|fns| {
                fns.footnotes
                    .iter()
                    .map(|f| {
                        let text = f
                            .paragraphs
                            .iter()
                            .map(|p| p.text())
                            .collect::<Vec<_>>()
                            .join("\n");
                        (f.id, text)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Get all endnotes as (id, text) pairs.
    pub fn endnotes_list(&self) -> Vec<(i32, String)> {
        self.endnotes
            .as_ref()
            .map(|ens| {
                ens.footnotes
                    .iter()
                    .map(|f| {
                        let text = f
                            .paragraphs
                            .iter()
                            .map(|p| p.text())
                            .collect::<Vec<_>>()
                            .join("\n");
                        (f.id, text)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Protect the document as read-only.
    pub fn protect_readonly(&mut self) {
        self.set_protection("readOnly");
    }

    /// Protect the document so only form fields are editable.
    pub fn protect_forms_only(&mut self) {
        self.set_protection("forms");
    }

    /// Protect the document so only comments can be added.
    pub fn protect_comments_only(&mut self) {
        self.set_protection("comments");
    }

    /// Protect the document so only tracked changes are allowed.
    pub fn protect_tracked_changes_only(&mut self) {
        self.set_protection("trackedChanges");
    }

    /// Remove document protection.
    pub fn unprotect(&mut self) {
        self.protection_type = None;
    }

    fn set_protection(&mut self, edit_type: &str) {
        self.protection_type = Some(edit_type.to_string());
    }

    /// Enable line numbering in the document.
    /// `count_by` = show every Nth number (1 = every line, 5 = every 5th).
    /// `restart` = "continuous", "newPage", or "newSection".
    pub fn set_line_numbering(&mut self, count_by: u32, restart: &str) {
        let xml = format!(
            r#"<w:lnNumType w:countBy="{}" w:restart="{}" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#,
            count_by, restart
        );
        self.section_properties_mut()
            .extra_xml
            .push(xml.into_bytes());
    }

    /// Set the document theme colors and fonts. Creates/replaces word/theme/theme1.xml.
    pub fn set_theme(&mut self, colors: &[(&str, &str)], major_font: &str, minor_font: &str) {
        let mut color_xml = String::new();
        for (name, hex) in colors {
            color_xml.push_str(&format!(
                r#"<a:{} lastClr="{}"><a:srgbClr val="{}"/></a:{}>"#,
                name, hex, hex, name
            ));
        }
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Custom Theme"><a:themeElements><a:clrScheme name="Custom">{}</a:clrScheme><a:fontScheme name="Custom"><a:majorFont><a:latin typeface="{}"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="{}"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Custom"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#,
            color_xml, major_font, minor_font
        );
        self.package
            .set_part("/word/theme/theme1.xml", xml.into_bytes());
        self.package.content_types.add_override(
            "/word/theme/theme1.xml",
            "application/vnd.openxmlformats-officedocument.theme+xml",
        );
        self.package
            .get_or_create_part_rels(&self.doc_part_name)
            .add(
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme",
                "theme/theme1.xml",
            );
    }

    // ---- Document Merging ----

    /// Append the content of another document to this document.
    ///
    /// Copies all body content (paragraphs and tables) from the other document.
    /// Handles style deduplication and numbering remapping.
    pub fn append(&mut self, other: &Document) {
        self.merge_styles(other);

        let start_idx = self.document.body.content.len();
        for content in &other.document.body.content {
            self.document.body.content.push(content.clone());
        }

        self.remap_merged_numbering(other, start_idx);
    }

    /// Append the content of another document with a section break.
    pub fn append_with_break(&mut self, other: &Document, break_type: crate::SectionBreak) {
        // Insert a section break paragraph before the merged content
        let mut p = CT_P::new();
        let sect_pr = match break_type {
            crate::SectionBreak::NextPage => CT_SectPr::default_letter(),
            crate::SectionBreak::Continuous => {
                let mut sp = CT_SectPr::default_letter();
                sp.section_type = Some(ST_SectionType::Continuous);
                sp
            }
            crate::SectionBreak::EvenPage => {
                let mut sp = CT_SectPr::default_letter();
                sp.section_type = Some(ST_SectionType::EvenPage);
                sp
            }
            crate::SectionBreak::OddPage => {
                let mut sp = CT_SectPr::default_letter();
                sp.section_type = Some(ST_SectionType::OddPage);
                sp
            }
        };
        p.properties = Some(CT_PPr {
            sect_pr: Some(sect_pr),
            ..Default::default()
        });
        self.document.body.content.push(BodyContent::Paragraph(p));

        self.append(other);
    }

    /// Insert the content of another document at a specified body index.
    pub fn insert_document(&mut self, index: usize, other: &Document) {
        self.merge_styles(other);

        let insert_at = index.min(self.document.body.content.len());
        for (i, content) in other.document.body.content.iter().enumerate() {
            self.document
                .body
                .content
                .insert(insert_at + i, content.clone());
        }

        self.remap_merged_numbering(other, insert_at);
    }

    /// Merge styles from another document, avoiding duplicates.
    fn merge_styles(&mut self, other: &Document) {
        for style in &other.styles.styles {
            if self.styles.get_by_id(&style.style_id).is_none() {
                self.styles.styles.push(style.clone());
            }
        }
    }

    /// Merge numbering from another document and remap IDs in the merged content.
    /// `start_idx` is the index where the other document's content starts in self.
    fn remap_merged_numbering(&mut self, other: &Document, start_idx: usize) {
        let Some(other_numbering) = &other.numbering else {
            return;
        };

        let numbering =
            self.numbering
                .get_or_insert_with(|| zavora_docx_oxml::numbering::CT_Numbering {
                    abstract_nums: Vec::new(),
                    nums: Vec::new(),
                    extra_xml: Vec::new(),
                });

        // Find max existing IDs to avoid collision
        let max_abstract_id = numbering
            .abstract_nums
            .iter()
            .map(|a| a.abstract_num_id)
            .max()
            .unwrap_or(0);
        let max_num_id = numbering.nums.iter().map(|n| n.num_id).max().unwrap_or(0);

        let abstract_offset = max_abstract_id + 1;
        let num_offset = max_num_id + 1;

        // Copy abstract nums with remapped IDs
        for abs_num in &other_numbering.abstract_nums {
            let mut new_abs = abs_num.clone();
            new_abs.abstract_num_id += abstract_offset;
            numbering.abstract_nums.push(new_abs);
        }

        // Copy num instances with remapped IDs
        for num in &other_numbering.nums {
            let mut new_num = num.clone();
            new_num.num_id += num_offset;
            new_num.abstract_num_id += abstract_offset;
            numbering.nums.push(new_num);
        }

        // Remap numId references in the merged content
        let incoming_count = other.document.body.content.len();
        for content in self.document.body.content[start_idx..start_idx + incoming_count].iter_mut()
        {
            Self::remap_num_ids(content, num_offset);
        }
    }

    /// Remap numId references in body content by adding an offset.
    fn remap_num_ids(content: &mut BodyContent, offset: u32) {
        match content {
            BodyContent::Paragraph(p) => {
                Self::remap_paragraph_num_id(p, offset);
            }
            BodyContent::Table(tbl) => {
                Self::remap_table_num_ids(tbl, offset);
            }
            BodyContent::RawXml(_) => {}
        }
    }

    fn remap_paragraph_num_id(p: &mut CT_P, offset: u32) {
        if let Some(ppr) = &mut p.properties
            && let Some(num_id) = &mut ppr.num_id
            && *num_id > 0
        {
            *num_id += offset;
        }
    }

    fn remap_table_num_ids(tbl: &mut CT_Tbl, offset: u32) {
        for row in &mut tbl.rows {
            for cell in &mut row.cells {
                for cc in &mut cell.content {
                    match cc {
                        zavora_docx_oxml::table::CellContent::Paragraph(p) => {
                            Self::remap_paragraph_num_id(p, offset);
                        }
                        zavora_docx_oxml::table::CellContent::Table(nested) => {
                            Self::remap_table_num_ids(nested, offset);
                        }
                        zavora_docx_oxml::table::CellContent::RawXml(_) => {}
                    }
                }
            }
        }
    }

    // ---- Table of Contents ----

    /// Insert a Table of Contents at the given body content index.
    ///
    /// Scans the document for heading paragraphs (Heading1..HeadingN where N <= max_level),
    /// inserts bookmark markers at each heading, and generates TOC entry paragraphs
    /// with internal hyperlinks and dot-leader tab stops.
    ///
    /// # Arguments
    /// * `index` - Body content index at which to insert the TOC
    /// * `max_level` - Maximum heading level to include (1-9, typically 3)
    pub fn insert_toc(&mut self, index: usize, max_level: u32) -> usize {
        use zavora_docx_oxml::borders::{CT_TabStop, CT_Tabs};
        use zavora_docx_oxml::shared::{ST_TabJc, ST_TabLeader};
        use zavora_docx_oxml::units::Twips;

        let max_level = max_level.clamp(1, 9);

        // Step 1: Collect heading info from the document body
        struct HeadingInfo {
            content_index: usize,
            level: u32,
            text: String,
            bookmark_name: String,
        }

        let mut headings = Vec::new();
        let mut toc_counter = 0u32;

        for (idx, content) in self.document.body.content.iter().enumerate() {
            if let BodyContent::Paragraph(p) = content
                && let Some(level) = Self::detect_heading_level_for_toc(p)
                && level <= max_level
            {
                let text = p.text();
                if !text.trim().is_empty() {
                    toc_counter += 1;
                    headings.push(HeadingInfo {
                        content_index: idx,
                        level,
                        text,
                        bookmark_name: format!("_Toc{toc_counter}"),
                    });
                }
            }
        }

        // Step 2: Insert bookmark markers at each heading paragraph (as raw XML in extra_xml)
        // We insert bookmarkStart/bookmarkEnd as extra_xml at position 0 in the paragraph.
        // Adjust for insertions that shift indices.
        if headings.is_empty() {
            return 0;
        }
        let mut bookmark_id = 100; // Start at a high ID to avoid collision
        for heading in &headings {
            if let Some(BodyContent::Paragraph(p)) =
                self.document.body.content.get_mut(heading.content_index)
            {
                let bm_start = format!(
                    "<w:bookmarkStart w:id=\"{bookmark_id}\" w:name=\"{}\"/>",
                    heading.bookmark_name
                );
                let bm_end = format!("<w:bookmarkEnd w:id=\"{bookmark_id}\"/>");
                // Insert at position 0 (before runs)
                p.extra_xml.push((0, bm_start.into_bytes()));
                // Insert at end (after runs)
                p.extra_xml.push((p.runs.len(), bm_end.into_bytes()));
                bookmark_id += 1;
            }
        }

        // Step 3: Build TOC entry paragraphs
        // Right tab stop = text width (page width - left/right margins), so the
        // dot leader and page number land at the right margin, not off-page.
        let text_width = {
            let s = self.document.body.sect_pr.as_ref();
            let pw = s.and_then(|s| s.page_width).map(|t| t.0).unwrap_or(12240);
            let ml = s.and_then(|s| s.margin_left).map(|t| t.0).unwrap_or(1440);
            let mr = s.and_then(|s| s.margin_right).map(|t| t.0).unwrap_or(1440);
            let g = s.and_then(|s| s.gutter).map(|t| t.0).unwrap_or(0);
            (pw - ml - mr - g).max(720)
        };
        let right_tab = CT_Tabs {
            tabs: vec![CT_TabStop {
                val: ST_TabJc::Right,
                pos: Twips(text_width),
                leader: Some(ST_TabLeader::Dot),
            }],
        };

        let mut toc_paragraphs: Vec<CT_P> = Vec::new();

        // TOC title
        let mut title_p = CT_P::new();
        let mut title_r = CT_R::new("Contents");
        title_r.properties = Some(CT_RPr {
            bold: Some(true),
            ..Default::default()
        });
        title_p.runs.push(title_r);
        title_p.properties = Some(CT_PPr {
            style_id: Some("Title".to_string()),
            jc: Some(zavora_docx_oxml::shared::ST_Jc::Center),
            space_after: Some(Twips(240)),
            ..Default::default()
        });
        toc_paragraphs.push(title_p);

        let esc = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let last = headings.len().saturating_sub(1);
        for (i, heading) in headings.iter().enumerate() {
            let mut p = CT_P::new();

            // Indentation based on heading level (each level indented 360 twips = 0.25")
            let indent = Twips(360 * (heading.level as i32 - 1));
            p.properties = Some(CT_PPr {
                tabs: Some(right_tab.clone()),
                ind_left: if indent.0 > 0 { Some(indent) } else { None },
                ..Default::default()
            });

            // Build the entry body as raw XML matching Word's real TOC: the page
            // number is a complex PAGEREF field nested INSIDE the hyperlink.
            let bm = &heading.bookmark_name;
            let mut xml = String::new();
            if i == 0 {
                xml.push_str(r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o "1-3" \h \z \u </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>"#);
            }
            xml.push_str(&format!(
                concat!(
                    r#"<w:hyperlink w:anchor="{bm}" w:history="1">"#,
                    r#"<w:r><w:rPr><w:noProof/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#,
                    r#"<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:tab/></w:r>"#,
                    r#"<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:fldChar w:fldCharType="begin"/></w:r>"#,
                    r#"<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:instrText xml:space="preserve"> PAGEREF {bm} \h </w:instrText></w:r>"#,
                    r#"<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:fldChar w:fldCharType="separate"/></w:r>"#,
                    r#"<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:t>1</w:t></w:r>"#,
                    r#"<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:fldChar w:fldCharType="end"/></w:r>"#,
                    r#"</w:hyperlink>"#,
                ),
                bm = esc(bm),
                text = esc(&heading.text),
            ));
            if i == last {
                xml.push_str(r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#);
            }
            p.extra_xml.push((0, xml.into_bytes()));

            toc_paragraphs.push(p);
        }

        // Step 4: Insert TOC paragraphs at the specified index
        let insert_at = index.min(self.document.body.content.len());
        for (i, p) in toc_paragraphs.into_iter().enumerate() {
            self.document
                .body
                .content
                .insert(insert_at + i, BodyContent::Paragraph(p));
        }

        // Force Word to recalculate PAGEREF fields on open so page numbers resolve.
        self.update_fields = true;

        headings.len()
    }

    /// Detect heading level from a paragraph's style ID.
    fn detect_heading_level_for_toc(para: &CT_P) -> Option<u32> {
        let ppr = para.properties.as_ref()?;
        let style_id = ppr.style_id.as_deref()?;
        let rest = style_id.strip_prefix("Heading")?;
        rest.parse::<u32>().ok().filter(|n| (1..=9).contains(n))
    }

    // ---- Placeholder replacement ----

    /// Replace all occurrences of `placeholder` with `replacement` throughout the document.
    ///
    /// Searches body paragraphs, tables (including nested), headers, and footers.
    /// Handles placeholders split across multiple runs. Returns the total number
    /// of replacements made.
    pub fn replace_text(&mut self, placeholder: &str, replacement: &str) -> usize {
        use zavora_docx_oxml::placeholder;

        let mut count = 0;

        // Replace in body paragraphs
        for content in &mut self.document.body.content {
            match content {
                BodyContent::Paragraph(p) => {
                    count += placeholder::replace_in_paragraph(p, placeholder, replacement);
                }
                BodyContent::Table(t) => {
                    count += placeholder::replace_in_table(t, placeholder, replacement);
                }
                _ => {} // Skip RawXml elements
            }
        }

        // Replace in headers and footers
        if let Some(sect_pr) = self.document.body.sect_pr.as_ref() {
            let hdr_rel_ids: Vec<String> = sect_pr
                .header_refs
                .iter()
                .map(|r| r.rel_id.clone())
                .collect();
            let ftr_rel_ids: Vec<String> = sect_pr
                .footer_refs
                .iter()
                .map(|r| r.rel_id.clone())
                .collect();

            for rel_id in hdr_rel_ids {
                if let Some(mut hf) = self.load_header_footer(&rel_id) {
                    let n =
                        placeholder::replace_in_header_footer(&mut hf, placeholder, replacement);
                    if n > 0 {
                        self.save_header_footer(&rel_id, &hf, true);
                        count += n;
                    }
                }
            }
            for rel_id in ftr_rel_ids {
                if let Some(mut hf) = self.load_header_footer(&rel_id) {
                    let n =
                        placeholder::replace_in_header_footer(&mut hf, placeholder, replacement);
                    if n > 0 {
                        self.save_header_footer(&rel_id, &hf, false);
                        count += n;
                    }
                }
            }
        }

        // Flush document to package, then do raw XML pass for text boxes/shapes
        if let Ok(()) = self.flush_to_package() {
            count += self.replace_in_xml_parts(placeholder, replacement);
        }

        count
    }

    /// Replace multiple placeholders at once. Returns total replacements.
    pub fn replace_all(&mut self, replacements: &std::collections::HashMap<&str, &str>) -> usize {
        let mut count = 0;
        for (placeholder, replacement) in replacements {
            count += self.replace_text(placeholder, replacement);
        }
        count
    }

    // ---- Regex replacement ----

    /// Replace all regex matches with `replacement` throughout the document.
    ///
    /// The `replacement` string supports capture groups: `$1`, `$2`, etc.
    /// Searches body paragraphs, tables (including nested), headers, and footers.
    /// Returns the total number of replacements made, or an error if the regex is invalid.
    pub fn replace_regex(&mut self, pattern: &str, replacement: &str) -> Result<usize> {
        let re =
            regex::Regex::new(pattern).map_err(|e| Error::Other(format!("invalid regex: {e}")))?;
        Ok(self.replace_regex_compiled(&re, replacement))
    }

    /// Replace multiple regex patterns at once. Returns total replacements.
    pub fn replace_all_regex(&mut self, patterns: &[(String, String)]) -> Result<usize> {
        let mut count = 0;
        for (pattern, replacement) in patterns {
            count += self.replace_regex(pattern, replacement)?;
        }
        Ok(count)
    }

    /// Internal: replace using a pre-compiled regex.
    fn replace_regex_compiled(&mut self, re: &regex::Regex, replacement: &str) -> usize {
        use zavora_docx_oxml::placeholder;

        let mut count = 0;

        // Replace in body paragraphs and tables
        for content in &mut self.document.body.content {
            match content {
                BodyContent::Paragraph(p) => {
                    count += placeholder::replace_regex_in_paragraph(p, re, replacement);
                }
                BodyContent::Table(t) => {
                    count += placeholder::replace_regex_in_table(t, re, replacement);
                }
                _ => {}
            }
        }

        // Replace in headers and footers
        if let Some(sect_pr) = self.document.body.sect_pr.as_ref() {
            let hdr_rel_ids: Vec<String> = sect_pr
                .header_refs
                .iter()
                .map(|r| r.rel_id.clone())
                .collect();
            let ftr_rel_ids: Vec<String> = sect_pr
                .footer_refs
                .iter()
                .map(|r| r.rel_id.clone())
                .collect();

            for rel_id in hdr_rel_ids {
                if let Some(mut hf) = self.load_header_footer(&rel_id) {
                    let n = placeholder::replace_regex_in_header_footer(&mut hf, re, replacement);
                    if n > 0 {
                        self.save_header_footer(&rel_id, &hf, true);
                        count += n;
                    }
                }
            }
            for rel_id in ftr_rel_ids {
                if let Some(mut hf) = self.load_header_footer(&rel_id) {
                    let n = placeholder::replace_regex_in_header_footer(&mut hf, re, replacement);
                    if n > 0 {
                        self.save_header_footer(&rel_id, &hf, false);
                        count += n;
                    }
                }
            }
        }

        count
    }

    /// Load a header/footer part by its relationship ID.
    fn load_header_footer(&self, rel_id: &str) -> Option<CT_HdrFtr> {
        let rels = self.package.get_part_rels(&self.doc_part_name)?;
        let rel = rels.get_by_id(rel_id)?;
        let part_name = OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
        let xml = self.package.get_part(&part_name)?;
        CT_HdrFtr::from_xml(xml).ok()
    }

    /// Run raw XML replacement on all XML parts (for text boxes, shapes, charts, etc.).
    ///
    /// This is called after the typed-model replacement and flush_to_package.
    fn replace_in_xml_parts(&mut self, placeholder: &str, replacement: &str) -> usize {
        use zavora_docx_oxml::placeholder::{replace_in_chart_xml, replace_in_xml_part};

        let mut count = 0;

        // Collect part names for XML parts to process (text boxes/shapes)
        let mut xml_parts: Vec<String> = vec![self.doc_part_name.clone()];
        if let Some(sect_pr) = self.document.body.sect_pr.as_ref()
            && let Some(rels) = self.package.get_part_rels(&self.doc_part_name)
        {
            for href in &sect_pr.header_refs {
                if let Some(rel) = rels.get_by_id(&href.rel_id) {
                    xml_parts.push(OpcPackage::resolve_rel_target(
                        &self.doc_part_name,
                        &rel.target,
                    ));
                }
            }
            for fref in &sect_pr.footer_refs {
                if let Some(rel) = rels.get_by_id(&fref.rel_id) {
                    xml_parts.push(OpcPackage::resolve_rel_target(
                        &self.doc_part_name,
                        &rel.target,
                    ));
                }
            }
        }

        for part_name in xml_parts {
            if let Some(xml) = self.package.get_part(&part_name) {
                let xml = xml.to_vec();
                if let Ok((new_xml, n)) = replace_in_xml_part(&xml, placeholder, replacement)
                    && n > 0
                {
                    self.package.set_part(&part_name, new_xml);
                    count += n;
                }
            }
        }

        // Collect chart part names
        let chart_parts: Vec<String> = self
            .package
            .get_part_rels(&self.doc_part_name)
            .map(|rels| {
                rels.get_all_by_type(rel_types::CHART)
                    .iter()
                    .map(|rel| OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target))
                    .collect()
            })
            .unwrap_or_default();

        for part_name in chart_parts {
            if let Some(xml) = self.package.get_part(&part_name) {
                let xml = xml.to_vec();
                if let Ok((new_xml, n)) = replace_in_chart_xml(&xml, placeholder, replacement)
                    && n > 0
                {
                    self.package.set_part(&part_name, new_xml);
                    count += n;
                }
            }
        }

        // Re-parse document from the (possibly modified) package XML
        if count > 0
            && let Some(doc_xml) = self.package.get_part(&self.doc_part_name)
            && let Ok(doc) = CT_Document::from_xml(doc_xml)
        {
            self.document = doc;
        }

        count
    }

    // ---- PDF conversion ----

    /// Lay out the document and return the positioned page frames as JSON.
    ///
    /// This runs the SAME layout engine that drives PDF export, so the browser
    /// can render exactly what the PDF will contain (true WYSIWYG). Raw font and
    /// image bytes are omitted — the client resolves those by id via dedicated
    /// endpoints.
    pub fn layout_json(&self) -> Result<String> {
        let input = self.build_layout_input();
        let layout = zavora_docx_layout::layout_document(&input)?;
        Ok(serde_json::json!({
            "pages": layout.pages,
            "fonts": layout.fonts,
        })
        .to_string())
    }

    /// Render the document to PDF bytes.
    ///
    /// This performs a full layout pass (font shaping, line breaking, pagination)
    /// and then renders the result to a PDF document.
    ///
    /// Font resolution order:
    /// 1. Fonts embedded in the DOCX file (word/fonts/)
    /// 2. System fonts
    /// 3. Bundled fonts (if `bundled-fonts` feature is enabled)
    pub fn to_pdf(&self) -> Result<Vec<u8>> {
        self.to_pdf_with_fonts(&[])
    }

    /// Render the document to PDF bytes with user-provided font files.
    ///
    /// User-provided fonts take highest priority in font resolution.
    ///
    /// # Arguments
    /// * `font_files` - Additional font files to use. Each entry is `(family_name, font_bytes)`.
    ///
    /// Font resolution order:
    /// 1. User-provided fonts (this parameter)
    /// 2. Fonts embedded in the DOCX file (word/fonts/)
    /// 3. System fonts
    /// 4. Bundled fonts (if `bundled-fonts` feature is enabled)
    pub fn to_pdf_with_fonts(&self, font_files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
        let mut input = self.build_layout_input();
        for (family, data) in font_files {
            input.fonts.push(zavora_docx_layout::FontFile {
                family: family.to_string(),
                data: data.to_vec(),
            });
        }
        let layout = zavora_docx_layout::layout_document(&input)?;
        Ok(zavora_docx_pdf::render_to_pdf(&layout))
    }

    /// Save the document as a PDF file.
    pub fn save_pdf<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        let pdf_bytes = self.to_pdf()?;
        std::fs::write(path, pdf_bytes)?;
        Ok(())
    }

    /// Convert the document to a complete HTML document string.
    pub fn to_html(&self) -> String {
        let input = self.build_html_input();
        zavora_docx_html::to_html_document(&input, &zavora_docx_html::HtmlOptions::default())
    }

    /// Convert the document to an HTML fragment (body content only, no `<html>` wrapper).
    pub fn to_html_fragment(&self) -> String {
        let input = self.build_html_input();
        zavora_docx_html::to_html_fragment(&input, &zavora_docx_html::HtmlOptions::default())
    }

    /// HTML fragment for an editable view: each top-level block carries
    /// `data-p="{body-index}"` so in-place edits map back to model nodes
    /// (the index accepted by `update_paragraph_text` / `insert_paragraph`).
    pub fn to_editable_html(&self) -> String {
        let input = self.build_html_input();
        zavora_docx_html::to_html_fragment(
            &input,
            &zavora_docx_html::HtmlOptions {
                inline_images: true,
                editable: true,
            },
        )
    }

    /// The same editable view, with the pictures referenced rather than carried.
    ///
    /// Each image becomes `<img data-media="rIdN">` and the caller fetches the bytes with
    /// [`Document::media`]. For a document of any size this is the difference between a payload an
    /// interface can hold and one it cannot: a 200MB manuscript inlines to about 290MB of base64,
    /// which has to cross a channel, be parsed, and become a page.
    pub fn to_editable_html_referencing_images(&self) -> String {
        let input = self.build_html_input();
        zavora_docx_html::to_html_fragment(
            &input,
            &zavora_docx_html::HtmlOptions {
                inline_images: false,
                editable: true,
            },
        )
    }

    /// The bytes of one embedded image, and what kind it is.
    ///
    /// Keyed by the relationship id the referencing view emits, so a caller can serve exactly what
    /// the page asked for and nothing else.
    pub fn media(&self, embed_id: &str) -> Option<(String, Vec<u8>)> {
        let input = self.build_html_input();
        input
            .images
            .get(embed_id)
            .map(|image| (image.content_type.clone(), image.data.clone()))
    }

    /// Every embedded picture, by the relationship id the referencing view emits.
    ///
    /// For a caller serving a page's pictures one request at a time: taking them all at once costs
    /// one read of the file instead of one per picture, and a book has hundreds.
    pub fn all_media(&self) -> std::collections::HashMap<String, (String, Vec<u8>)> {
        self.build_html_input()
            .images
            .iter()
            .map(|(id, image)| (id.clone(), (image.content_type.clone(), image.data.clone())))
            .collect()
    }

    /// Page geometry (CSS pixels @96dpi) + rendered header/footer HTML, for a
    /// paginated edit view. The body is rendered separately via
    /// `to_editable_html` and laid into the page boxes by the client.
    pub fn page_layout(&self) -> PageLayout {
        // twips → px @96dpi: px = twips / 1440 * 96 = twips / 15.
        let tw_px = |t: Option<zavora_docx_oxml::units::Twips>, default: i32| -> f64 {
            (t.map(|v| v.0).unwrap_or(default) as f64) / 15.0
        };
        let s = self.document.body.sect_pr.as_ref();
        PageLayout {
            page_width: tw_px(s.and_then(|s| s.page_width), 12240),
            page_height: tw_px(s.and_then(|s| s.page_height), 15840),
            margin_top: tw_px(s.and_then(|s| s.margin_top), 1440),
            margin_right: tw_px(s.and_then(|s| s.margin_right), 1440),
            margin_bottom: tw_px(s.and_then(|s| s.margin_bottom), 1440),
            margin_left: tw_px(s.and_then(|s| s.margin_left), 1440),
            header_html: self.hdrftr_html(zavora_docx_opc::relationship::rel_types::HEADER),
            footer_html: self.hdrftr_html(zavora_docx_opc::relationship::rel_types::FOOTER),
        }
    }

    /// Render the (default) header or footer part to an HTML fragment, or "" if none.
    fn hdrftr_html(&self, rel_type: &str) -> String {
        let Some(rels) = self.package.get_part_rels(&self.doc_part_name) else {
            return String::new();
        };
        for rel in &rels.items {
            if rel.rel_type == rel_type {
                let part = OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
                if let Some(xml) = self.package.get_part(&part)
                    && let Ok(hf) = CT_HdrFtr::from_xml(xml)
                {
                    let mut body = zavora_docx_oxml::document::CT_Body::new();
                    for p in hf.paragraphs {
                        body.content
                            .push(zavora_docx_oxml::document::BodyContent::Paragraph(p));
                    }
                    let doc = CT_Document {
                        body,
                        ..Default::default()
                    };
                    let input = zavora_docx_html::HtmlInput {
                        document: doc,
                        styles: self.styles.clone(),
                        numbering: None,
                        images: std::collections::HashMap::new(),
                        hyperlink_urls: std::collections::HashMap::new(),
                    };
                    return zavora_docx_html::to_html_fragment(
                        &input,
                        &zavora_docx_html::HtmlOptions::default(),
                    );
                }
            }
        }
        String::new()
    }

    /// Convert the document to Markdown.
    pub fn to_markdown(&self) -> String {
        let input = self.build_html_input();
        zavora_docx_html::to_markdown(&input)
    }

    /// Extract all text in document order, including table cell text (each cell
    /// on its own line). Paragraphs and tables stay interleaved as they appear.
    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        for content in &self.document.body.content {
            match content {
                BodyContent::Paragraph(p) => {
                    out.push_str(&p.text());
                    out.push('\n');
                }
                BodyContent::Table(tbl) => {
                    for row in &tbl.rows {
                        for cell in &row.cells {
                            out.push_str(&cell.text());
                            out.push('\n');
                        }
                    }
                }
                BodyContent::RawXml(_) => {}
            }
        }
        out
    }

    /// Build an HtmlInput from the document's current state.
    fn build_html_input(&self) -> zavora_docx_html::HtmlInput {
        use std::collections::HashMap;
        use zavora_docx_opc::relationship::rel_types;

        let mut images: HashMap<String, zavora_docx_html::ImageData> = HashMap::new();
        let mut hyperlink_urls: HashMap<String, String> = HashMap::new();

        if let Some(rels) = self.package.get_part_rels(&self.doc_part_name) {
            for rel in &rels.items {
                match rel.rel_type.as_str() {
                    t if t == rel_types::IMAGE => {
                        let part_name =
                            OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
                        if let Some(data) = self.package.get_part(&part_name) {
                            let content_type = guess_image_content_type(&part_name);
                            images.insert(
                                rel.id.clone(),
                                zavora_docx_html::ImageData {
                                    data: data.to_vec(),
                                    content_type,
                                },
                            );
                        }
                    }
                    t if t == rel_types::HYPERLINK
                        && rel.target_mode.as_ref().is_some_and(|m| m == "External") =>
                    {
                        hyperlink_urls.insert(rel.id.clone(), rel.target.clone());
                    }
                    _ => {}
                }
            }
        }

        zavora_docx_html::HtmlInput {
            document: self.document.clone(),
            styles: self.styles.clone(),
            numbering: self.numbering.clone(),
            images,
            hyperlink_urls,
        }
    }

    /// Render a single page of the document to PNG bytes.
    ///
    /// # Arguments
    /// * `page_index` - 0-based page index
    /// * `dpi` - Resolution (72 = 1:1, 150 = standard, 300 = high quality)
    ///
    /// Returns `Ok(None)` when the document has no page at `page_index`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Other`] when the page at `dpi` would be larger than
    /// [`zavora_docx_pdf::raster::MAX_RENDER_PIXELS`]; lower the dpi.
    pub fn render_page_to_png(&self, page_index: usize, dpi: f64) -> Result<Option<Vec<u8>>> {
        let input = self.build_layout_input();
        let layout = zavora_docx_layout::layout_document(&input)?;
        let Some(page) = layout.pages.get(page_index) else {
            return Ok(None);
        };
        if zavora_docx_pdf::raster::page_pixel_size(page, dpi).is_none() {
            return Err(Error::Other(format!(
                "page {page_index} ({} x {} pt) cannot be rendered at {dpi} dpi: \
                 the image would be empty or larger than {} pixels; use a lower dpi",
                page.width,
                page.height,
                zavora_docx_pdf::raster::MAX_RENDER_PIXELS
            )));
        }
        Ok(zavora_docx_pdf::render_page_to_png(
            &layout, page_index, dpi,
        ))
    }

    /// Render all pages of the document to PNG bytes.
    ///
    /// A page that would be larger than
    /// [`zavora_docx_pdf::raster::MAX_RENDER_PIXELS`] at `dpi` is left out.
    pub fn render_all_pages(&self, dpi: f64) -> Result<Vec<Vec<u8>>> {
        let input = self.build_layout_input();
        let layout = zavora_docx_layout::layout_document(&input)?;
        Ok(zavora_docx_pdf::render_all_pages(&layout, dpi))
    }

    /// Per-page positioned text boxes for building an interactive edit/select
    /// overlay on top of the rendered page images. Coordinates are in pixels at
    /// the given `dpi` (matching `render_page_to_png`), with the origin at the
    /// page top-left. Each box carries its text plus per-character x offsets
    /// (in pixels, relative to the box left) so a click can be mapped to a
    /// caret position. Returns one `Vec<TextBox>` per page, in page order.
    pub fn text_boxes(&self, dpi: f64) -> Result<Vec<Vec<TextBox>>> {
        use zavora_docx_layout::output::PositionedElement;
        let input = self.build_layout_input();
        let layout = zavora_docx_layout::layout_document(&input)?;
        let scale = dpi / 72.0;
        let pages = layout
            .pages
            .iter()
            .map(|page| {
                page.elements
                    .iter()
                    .filter_map(|el| match el {
                        PositionedElement::Text(g) if !g.text.is_empty() => {
                            let mut caret = Vec::with_capacity(g.advances.len() + 1);
                            let mut acc = 0.0;
                            caret.push(0.0);
                            for a in &g.advances {
                                acc += a * scale;
                                caret.push(acc);
                            }
                            Some(TextBox {
                                text: g.text.clone(),
                                x: g.origin.x * scale,
                                // origin is the baseline; box top ≈ baseline − font ascent (~size).
                                y: (g.origin.y - g.font_size) * scale,
                                width: acc,
                                height: g.font_size * scale,
                                caret_offsets: caret,
                            })
                        }
                        _ => None,
                    })
                    .collect()
            })
            .collect();
        Ok(pages)
    }

    /// Resolve an image relationship id (the `embed_id` carried by layout glyph
    /// frames) to its raw bytes and MIME content type. Used to serve images
    /// referenced by the WYSIWYG renderer.
    pub fn image_by_embed_id(&self, embed_id: &str) -> Option<(Vec<u8>, String)> {
        use zavora_docx_opc::relationship::rel_types;
        let rels = self.package.get_part_rels(&self.doc_part_name)?;
        let rel = rels
            .items
            .iter()
            .find(|r| r.id == embed_id && r.rel_type == rel_types::IMAGE)?;
        let part_name = OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
        let data = self.package.get_part(&part_name)?;
        Some((data.to_vec(), guess_image_content_type(&part_name)))
    }

    /// Build a LayoutInput from the document's current state.
    fn build_layout_input(&self) -> zavora_docx_layout::LayoutInput {
        use std::collections::HashMap;
        use zavora_docx_layout::{ImageData, LayoutInput};
        use zavora_docx_opc::relationship::rel_types;

        let mut headers: HashMap<String, CT_HdrFtr> = HashMap::new();
        let mut footers: HashMap<String, CT_HdrFtr> = HashMap::new();
        let mut images: HashMap<String, ImageData> = HashMap::new();
        let mut hyperlink_urls: HashMap<String, String> = HashMap::new();
        let mut footnotes = None;
        let mut endnotes = None;

        // Extract embedded fonts from the DOCX package
        let fonts = self.extract_embedded_fonts();

        if let Some(rels) = self.package.get_part_rels(&self.doc_part_name) {
            for rel in &rels.items {
                match rel.rel_type.as_str() {
                    t if t == rel_types::HEADER => {
                        let part_name =
                            OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
                        if let Some(xml) = self.package.get_part(&part_name)
                            && let Ok(hf) = CT_HdrFtr::from_xml(xml)
                        {
                            headers.insert(rel.id.clone(), hf);
                        }
                    }
                    t if t == rel_types::FOOTER => {
                        let part_name =
                            OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
                        if let Some(xml) = self.package.get_part(&part_name)
                            && let Ok(hf) = CT_HdrFtr::from_xml(xml)
                        {
                            footers.insert(rel.id.clone(), hf);
                        }
                    }
                    t if t == rel_types::IMAGE => {
                        let part_name =
                            OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
                        if let Some(data) = self.package.get_part(&part_name) {
                            let content_type = guess_image_content_type(&part_name);
                            images.insert(
                                rel.id.clone(),
                                ImageData {
                                    data: data.to_vec(),
                                    content_type,
                                },
                            );
                        }
                    }
                    t if t == rel_types::HYPERLINK
                        && rel.target_mode.as_ref().is_some_and(|m| m == "External") =>
                    {
                        hyperlink_urls.insert(rel.id.clone(), rel.target.clone());
                    }
                    t if t == rel_types::FOOTNOTES => {
                        let part_name =
                            OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
                        if let Some(xml) = self.package.get_part(&part_name) {
                            footnotes =
                                zavora_docx_oxml::footnotes::CT_Footnotes::from_xml(xml).ok();
                        }
                    }
                    t if t == rel_types::ENDNOTES => {
                        let part_name =
                            OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target);
                        if let Some(xml) = self.package.get_part(&part_name) {
                            endnotes =
                                zavora_docx_oxml::footnotes::CT_Footnotes::from_xml(xml).ok();
                        }
                    }
                    _ => {}
                }
            }
        }

        // Parse theme if available
        let theme = self
            .package
            .get_part("/word/theme/theme1.xml")
            .and_then(|data| zavora_docx_oxml::theme::Theme::from_xml(data).ok());

        LayoutInput {
            document: self.document.clone(),
            styles: self.styles.clone(),
            numbering: self.numbering.clone(),
            headers,
            footers,
            images,
            core_properties: self.core_properties.clone(),
            hyperlink_urls,
            footnotes,
            endnotes,
            theme,
            fonts,
        }
    }

    /// Extract embedded fonts from the DOCX package.
    ///
    /// Word can embed fonts as `.odttf` (obfuscated TrueType) or regular `.ttf`/`.otf`
    /// files in the `word/fonts/` directory. ODTTF files have the first 32 bytes
    /// XOR'd with a 16-byte GUID derived from the font's relationship ID.
    fn extract_embedded_fonts(&self) -> Vec<zavora_docx_layout::FontFile> {
        let mut fonts = Vec::new();

        // Look for font parts in word/fonts/ directory
        for (part_name, data) in &self.package.parts {
            let lower = part_name.to_lowercase();
            if !lower.contains("/word/fonts/") && !lower.contains("/word/font") {
                continue;
            }

            // Determine font family name from the file name
            let file_name = part_name.rsplit('/').next().unwrap_or(part_name);
            let family = file_name.split('.').next().unwrap_or(file_name).to_string();

            if lower.ends_with(".odttf") {
                // Deobfuscate ODTTF: XOR first 32 bytes with GUID from the file name
                if let Some(deobfuscated) = deobfuscate_odttf(data, file_name) {
                    fonts.push(zavora_docx_layout::FontFile {
                        family,
                        data: deobfuscated,
                    });
                }
            } else if lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc")
            {
                fonts.push(zavora_docx_layout::FontFile {
                    family,
                    data: data.clone(),
                });
            }
        }

        fonts
    }

    /// Load font files from a directory and return them as FontFile entries.
    ///
    /// This is useful for CLI tools that accept a `--font-dir` argument.
    /// Supports `.ttf`, `.otf`, and `.ttc` files.
    pub fn load_fonts_from_dir<P: AsRef<Path>>(dir: P) -> Vec<zavora_docx_layout::FontFile> {
        let mut fonts = Vec::new();
        let dir = dir.as_ref();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                if (ext == "ttf" || ext == "otf" || ext == "ttc")
                    && let Ok(data) = std::fs::read(&path)
                {
                    let family = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Unknown")
                        .to_string();
                    fonts.push(zavora_docx_layout::FontFile { family, data });
                }
            }
        }
        fonts
    }

    /// Save a header/footer part back to the OPC package.
    fn save_header_footer(&mut self, rel_id: &str, hf: &CT_HdrFtr, is_header: bool) {
        let part_name = {
            let rels = self.package.get_part_rels(&self.doc_part_name);
            rels.and_then(|r| r.get_by_id(rel_id))
                .map(|rel| OpcPackage::resolve_rel_target(&self.doc_part_name, &rel.target))
        };
        if let Some(part_name) = part_name {
            let xml = if is_header {
                hf.to_xml_header()
            } else {
                hf.to_xml_footer()
            };
            if let Ok(xml) = xml {
                self.package.set_part(&part_name, xml);
            }
        }
    }

    // ---- Document Intelligence API ----

    /// Get all headings in the document as (level, text) pairs.
    ///
    /// Detects heading paragraphs by their style ID (e.g. "Heading1", "Heading2").
    pub fn headings(&self) -> Vec<(u32, String)> {
        let mut result = Vec::new();
        for content in &self.document.body.content {
            if let BodyContent::Paragraph(p) = content
                && let Some(level) = Self::detect_heading_level_for_toc(p)
            {
                result.push((level, p.text()));
            }
        }
        result
    }

    /// Get a hierarchical outline of the document headings.
    ///
    /// Returns a tree structure where each node contains the heading level,
    /// text, and children (sub-headings).
    pub fn document_outline(&self) -> Vec<OutlineNode> {
        let headings = self.headings();
        build_outline_tree(&headings)
    }

    /// Get information about all images in the document.
    ///
    /// Returns metadata for each inline and anchored image found in body paragraphs.
    pub fn images(&self) -> Vec<ImageInfo> {
        let mut result = Vec::new();

        for content in &self.document.body.content {
            Self::collect_images_from_content(content, &mut result);
        }
        result
    }

    fn collect_images_from_content(content: &BodyContent, result: &mut Vec<ImageInfo>) {
        match content {
            BodyContent::Paragraph(p) => {
                for run in &p.runs {
                    for rc in &run.content {
                        if let RunContent::Drawing(drawing) = rc {
                            if let Some(inline) = &drawing.inline {
                                result.push(ImageInfo {
                                    embed_id: inline.embed_id.clone(),
                                    name: inline.name.clone(),
                                    description: inline.description.clone(),
                                    width_emu: inline.extent_cx.0,
                                    height_emu: inline.extent_cy.0,
                                    is_anchor: false,
                                });
                            }
                            if let Some(anchor) = &drawing.anchor {
                                result.push(ImageInfo {
                                    embed_id: anchor.embed_id.clone(),
                                    name: anchor.name.clone(),
                                    description: anchor.description.clone(),
                                    width_emu: anchor.extent_cx.0,
                                    height_emu: anchor.extent_cy.0,
                                    is_anchor: true,
                                });
                            }
                        }
                    }
                }
            }
            BodyContent::Table(tbl) => {
                for row in &tbl.rows {
                    for cell in &row.cells {
                        for cc in &cell.content {
                            match cc {
                                zavora_docx_oxml::table::CellContent::Paragraph(p) => {
                                    Self::collect_images_from_content(
                                        &BodyContent::Paragraph(p.clone()),
                                        result,
                                    );
                                }
                                zavora_docx_oxml::table::CellContent::Table(nested) => {
                                    Self::collect_images_from_content(
                                        &BodyContent::Table(nested.clone()),
                                        result,
                                    );
                                }
                                zavora_docx_oxml::table::CellContent::RawXml(_) => {}
                            }
                        }
                    }
                }
            }
            BodyContent::RawXml(_) => {}
        }
    }

    /// Get information about all hyperlinks in the document.
    ///
    /// Resolves hyperlink relationship IDs to their target URLs where possible.
    pub fn links(&self) -> Vec<LinkInfo> {
        use zavora_docx_opc::relationship::rel_types;

        // Build a map of hyperlink rel_id -> target URL
        let mut url_map = std::collections::HashMap::new();
        if let Some(rels) = self.package.get_part_rels(&self.doc_part_name) {
            for rel in &rels.items {
                if rel.rel_type == rel_types::HYPERLINK
                    && rel.target_mode.as_ref().is_some_and(|m| m == "External")
                {
                    url_map.insert(rel.id.clone(), rel.target.clone());
                }
            }
        }

        let mut result = Vec::new();
        for content in &self.document.body.content {
            if let BodyContent::Paragraph(p) = content {
                for hl in &p.hyperlinks {
                    let text: String = p.runs[hl.run_start..hl.run_end]
                        .iter()
                        .map(|r| r.text())
                        .collect::<Vec<_>>()
                        .join("");

                    let url = hl.rel_id.as_ref().and_then(|id| url_map.get(id)).cloned();

                    result.push(LinkInfo {
                        text,
                        url,
                        anchor: hl.anchor.clone(),
                        rel_id: hl.rel_id.clone(),
                    });
                }
            }
        }
        result
    }

    /// Count the number of words in the document.
    ///
    /// Counts whitespace-separated tokens across all paragraphs (including
    /// paragraphs inside table cells).
    pub fn word_count(&self) -> usize {
        let mut count = 0;
        for content in &self.document.body.content {
            count += Self::word_count_in_content(content);
        }
        count
    }

    fn word_count_in_content(content: &BodyContent) -> usize {
        match content {
            BodyContent::Paragraph(p) => p.text().split_whitespace().count(),
            BodyContent::Table(tbl) => {
                let mut count = 0;
                for row in &tbl.rows {
                    for cell in &row.cells {
                        for cc in &cell.content {
                            match cc {
                                zavora_docx_oxml::table::CellContent::Paragraph(p) => {
                                    count += p.text().split_whitespace().count();
                                }
                                zavora_docx_oxml::table::CellContent::Table(nested) => {
                                    count += Self::word_count_in_content(&BodyContent::Table(
                                        nested.clone(),
                                    ));
                                }
                                zavora_docx_oxml::table::CellContent::RawXml(_) => {}
                            }
                        }
                    }
                }
                count
            }
            BodyContent::RawXml(_) => 0,
        }
    }

    /// Audit the document for accessibility issues.
    ///
    /// Checks for common problems: missing image alt text, heading level gaps,
    /// empty paragraphs, missing document metadata.
    pub fn audit_accessibility(&self) -> Vec<AccessibilityIssue> {
        let mut issues = Vec::new();

        // Check: missing document title
        if self.title().is_none() {
            issues.push(AccessibilityIssue {
                severity: IssueSeverity::Warning,
                message: "Document has no title".to_string(),
            });
        }

        // Check: missing document language (author as a proxy for basic metadata)
        if self.author().is_none() {
            issues.push(AccessibilityIssue {
                severity: IssueSeverity::Info,
                message: "Document has no author".to_string(),
            });
        }

        // Check: images without alt text
        let images = self.images();
        for img in &images {
            let has_alt = img
                .description
                .as_ref()
                .is_some_and(|d| !d.is_empty() && d != "Background");
            if !has_alt {
                let name = img
                    .name
                    .as_deref()
                    .or(Some(&img.embed_id))
                    .unwrap_or("unknown");
                issues.push(AccessibilityIssue {
                    severity: IssueSeverity::Error,
                    message: format!("Image \"{name}\" has no alt text"),
                });
            }
        }

        // Check: heading level gaps
        let headings = self.headings();
        let mut prev_level: Option<u32> = None;
        for (level, text) in &headings {
            if let Some(prev) = prev_level
                && *level > prev + 1
            {
                issues.push(AccessibilityIssue {
                    severity: IssueSeverity::Warning,
                    message: format!(
                        "Heading level gap: h{prev} -> h{level} (\"{}\")",
                        truncate_str(text, 40)
                    ),
                });
            }
            prev_level = Some(*level);
        }

        // Check: excessive empty paragraphs
        let mut consecutive_empty = 0u32;
        for content in &self.document.body.content {
            if let BodyContent::Paragraph(p) = content {
                if p.text().trim().is_empty() {
                    consecutive_empty += 1;
                    if consecutive_empty >= 3 {
                        issues.push(AccessibilityIssue {
                            severity: IssueSeverity::Info,
                            message: format!(
                                "{consecutive_empty} consecutive empty paragraphs (consider using spacing instead)"
                            ),
                        });
                    }
                } else {
                    consecutive_empty = 0;
                }
            } else {
                consecutive_empty = 0;
            }
        }

        issues
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

/// Guess image content type from the part name extension.
/// Minimal XML text/attribute escaping for comment author/text.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn guess_image_content_type(part_name: &str) -> String {
    let ext = part_name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tiff" | "tif" => "image/tiff",
        _ => "image/png",
    }
    .to_string()
}

/// A positioned run of text for building an interactive edit/select overlay
/// on a rendered page. All coordinates are in pixels at the requested DPI,
/// Page geometry (CSS pixels @96dpi) + header/footer HTML for the paginated edit view.
#[derive(Debug, Clone, PartialEq)]
pub struct PageLayout {
    pub page_width: f64,
    pub page_height: f64,
    pub margin_top: f64,
    pub margin_right: f64,
    pub margin_bottom: f64,
    pub margin_left: f64,
    pub header_html: String,
    pub footer_html: String,
}

/// origin at the page top-left. See [`Document::text_boxes`].
#[derive(Debug, Clone, PartialEq)]
pub struct TextBox {
    /// The text of this run.
    pub text: String,
    /// Left edge (px).
    pub x: f64,
    /// Top edge (px).
    pub y: f64,
    /// Width (px).
    pub width: f64,
    /// Height (px, ≈ font size).
    pub height: f64,
    /// Cumulative x offsets (px, relative to `x`) for each caret position:
    /// `len == text-glyph count + 1`. `caret_offsets[i]` is the x of the caret
    /// before character `i`; the last entry is the right edge.
    pub caret_offsets: Vec<f64>,
}

/// A node in the document outline tree.
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineNode {
    /// The heading level (1-9).
    pub level: u32,
    /// The heading text.
    pub text: String,
    /// Child headings (sub-headings).
    pub children: Vec<OutlineNode>,
}

/// Information about an image in the document.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageInfo {
    /// The relationship ID for the embedded image.
    pub embed_id: String,
    /// Optional name attribute.
    pub name: Option<String>,
    /// Optional description (alt text).
    pub description: Option<String>,
    /// Width in EMUs (English Metric Units, 914400 EMU = 1 inch).
    pub width_emu: i64,
    /// Height in EMUs.
    pub height_emu: i64,
    /// Whether this is an anchored (floating) image vs inline.
    pub is_anchor: bool,
}

/// Information about a hyperlink in the document.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkInfo {
    /// The display text of the hyperlink.
    pub text: String,
    /// The resolved target URL (if external).
    pub url: Option<String>,
    /// Internal document anchor (if any).
    pub anchor: Option<String>,
    /// The relationship ID.
    pub rel_id: Option<String>,
}

/// Severity level for accessibility issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueSeverity {
    /// Informational suggestion.
    Info,
    /// Potential problem.
    Warning,
    /// Definite accessibility barrier.
    Error,
}

/// An accessibility issue found during audit.
#[derive(Debug, Clone, PartialEq)]
pub struct AccessibilityIssue {
    /// How severe the issue is.
    pub severity: IssueSeverity,
    /// Human-readable description of the issue.
    pub message: String,
}

/// Build a hierarchical outline tree from a flat list of (level, text) headings.
fn build_outline_tree(headings: &[(u32, String)]) -> Vec<OutlineNode> {
    let mut root: Vec<OutlineNode> = Vec::new();
    let mut stack: Vec<(u32, usize)> = Vec::new(); // (level, index in parent's children)

    for (level, text) in headings {
        let node = OutlineNode {
            level: *level,
            text: text.clone(),
            children: Vec::new(),
        };

        // Pop stack until we find a parent with a lower level
        while let Some(&(stack_level, _)) = stack.last() {
            if stack_level >= *level {
                stack.pop();
            } else {
                break;
            }
        }

        if stack.is_empty() {
            root.push(node);
            let idx = root.len() - 1;
            stack.push((*level, idx));
        } else {
            // Navigate to the correct parent in the tree
            let target = get_outline_parent_mut(&mut root, &stack);
            target.children.push(node);
            let idx = target.children.len() - 1;
            stack.push((*level, idx));
        }
    }

    root
}

/// Navigate to the parent node indicated by the stack.
fn get_outline_parent_mut<'a>(
    root: &'a mut [OutlineNode],
    stack: &[(u32, usize)],
) -> &'a mut OutlineNode {
    let mut current = &mut root[stack[0].1];
    for &(_, idx) in &stack[1..] {
        current = &mut current.children[idx];
    }
    current
}

/// Truncate a string to a maximum length, appending "..." if truncated.
fn truncate_str(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max_len.saturating_sub(3)).collect();
        format!("{truncated}...")
    }
}

/// Deobfuscate an ODTTF (obfuscated TrueType) font file.
///
/// Word embeds fonts as `.odttf` files where the first 32 bytes are XOR'd
/// Obfuscate raw font bytes into the OOXML `.odttf` form using a GUID string
/// like "00000000-0000-0000-0000-000000000001". XOR is symmetric, so this is
/// the inverse of `deobfuscate_odttf`.
fn obfuscate_odttf(data: &[u8], guid_str: &str) -> Vec<u8> {
    let hex: String = guid_str.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let mut guid = [0u8; 16];
    if hex.len() == 32 {
        for (i, byte) in guid.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0);
        }
    }
    let key: [u8; 16] = [
        guid[3], guid[2], guid[1], guid[0], guid[5], guid[4], guid[7], guid[6], guid[8], guid[9],
        guid[10], guid[11], guid[12], guid[13], guid[14], guid[15],
    ];
    let mut result = data.to_vec();
    for i in 0..32.min(result.len()) {
        result[i] ^= key[i % 16];
    }
    result
}

/// with a 16-byte GUID derived from the file name. The file name follows
/// the pattern `{GUID}.odttf` where GUID is a hex string without hyphens.
fn deobfuscate_odttf(data: &[u8], file_name: &str) -> Option<Vec<u8>> {
    if data.len() < 32 {
        return None;
    }

    // Extract GUID from file name: "00112233-4455-6677-8899-AABBCCDDEEFF.odttf"
    // or "{00112233-4455-6677-8899-AABBCCDDEEFF}.odttf"
    let name = file_name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_start_matches('{')
        .trim_end_matches('}');

    // Remove hyphens and parse as hex bytes
    let hex: String = name.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 32 {
        return None;
    }

    let mut guid = [0u8; 16];
    for (i, byte) in guid.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }

    // Per OOXML spec, the GUID bytes are reordered for XOR key:
    // bytes 0-3 reversed, 4-5 reversed, 6-7 reversed, 8-15 as-is
    let key: [u8; 16] = [
        guid[3], guid[2], guid[1], guid[0], guid[5], guid[4], guid[7], guid[6], guid[8], guid[9],
        guid[10], guid[11], guid[12], guid[13], guid[14], guid[15],
    ];

    let mut result = data.to_vec();
    // XOR first 32 bytes with the 16-byte key (repeated twice)
    for i in 0..32 {
        result[i] ^= key[i % 16];
    }

    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paragraph::Alignment;
    use zavora_docx_oxml::units::{HalfPoint, Twips};

    #[test]
    fn create_new_document() {
        let doc = Document::new();
        assert_eq!(doc.paragraph_count(), 0);
        assert!(doc.section_properties().is_some());
    }

    #[test]
    fn add_paragraphs() {
        let mut doc = Document::new();
        doc.add_paragraph("First paragraph");
        doc.add_paragraph("Second paragraph");
        assert_eq!(doc.paragraph_count(), 2);

        let paras = doc.paragraphs();
        assert_eq!(paras[0].text(), "First paragraph");
        assert_eq!(paras[1].text(), "Second paragraph");
    }

    #[test]
    fn paragraph_formatting() {
        let mut doc = Document::new();
        doc.add_paragraph("Centered").alignment(Alignment::Center);

        let paras = doc.paragraphs();
        assert_eq!(paras[0].alignment(), Some(Alignment::Center));
    }

    #[test]
    fn run_formatting() {
        let mut doc = Document::new();
        let mut para = doc.add_paragraph("");
        para.add_run("Bold text").bold(true).size(14.0);

        let paras = doc.paragraphs();
        let runs: Vec<_> = paras[0].runs().collect();
        assert!(runs[0].is_bold());
        assert_eq!(runs[0].size(), Some(14.0));
    }

    #[test]
    fn round_trip_in_memory() {
        let mut doc = Document::new();
        doc.add_paragraph("Hello, World!");
        doc.add_paragraph("Second paragraph")
            .alignment(Alignment::Center);

        let bytes = doc.to_bytes().unwrap();
        let doc2 = Document::from_bytes(&bytes).unwrap();

        assert_eq!(doc2.paragraph_count(), 2);
        let paras = doc2.paragraphs();
        assert_eq!(paras[0].text(), "Hello, World!");
        assert_eq!(paras[1].text(), "Second paragraph");
        assert_eq!(paras[1].alignment(), Some(Alignment::Center));
    }

    #[test]
    fn styles_present() {
        let doc = Document::new();
        assert!(doc.style("Normal").is_some());
        assert!(doc.style("Heading1").is_some());
    }

    #[test]
    fn paragraph_with_style() {
        let mut doc = Document::new();
        doc.add_paragraph("Title").style("Heading1");

        let paras = doc.paragraphs();
        assert_eq!(paras[0].style_id(), Some("Heading1"));
    }

    #[test]
    fn multiple_runs_in_paragraph() {
        let mut doc = Document::new();
        let mut para = doc.add_paragraph("");
        para.add_run("Normal ");
        para.add_run("bold ").bold(true);
        para.add_run("italic").italic(true);

        let paras = doc.paragraphs();
        assert_eq!(paras[0].text(), "Normal bold italic");
        let runs: Vec<_> = paras[0].runs().collect();
        assert_eq!(runs.len(), 3);
        assert!(!runs[0].is_bold());
        assert!(runs[1].is_bold());
        assert!(runs[2].is_italic());
    }

    #[test]
    fn add_custom_style() {
        let mut doc = Document::new();
        doc.add_style(StyleBuilder::paragraph("MyCustom", "My Custom Style").based_on("Normal"));
        assert!(doc.style("MyCustom").is_some());
        let s = doc.style("MyCustom").unwrap();
        assert_eq!(s.name(), Some("My Custom Style"));
        assert_eq!(s.based_on(), Some("Normal"));
    }

    #[test]
    fn resolve_style_properties() {
        let doc = Document::new();
        // Heading1 should inherit from docDefaults and have its own overrides
        let ppr = doc.resolve_paragraph_properties(Some("Heading1"));
        assert_eq!(ppr.keep_next, Some(true));
        assert_eq!(ppr.space_before, Some(Twips(240)));

        // Default (None) should apply Normal style
        let ppr = doc.resolve_paragraph_properties(None);
        assert_eq!(ppr.space_after, Some(Twips(160)));
    }

    #[test]
    fn resolve_run_style_properties() {
        let doc = Document::new();
        let rpr = doc.resolve_run_properties(Some("Heading1"), None);
        assert_eq!(rpr.bold, Some(true));
        assert_eq!(rpr.sz, Some(HalfPoint(32)));
        // Headings use the major theme font (not a literal family name).
        assert_eq!(rpr.font_ascii_theme, Some("majorHAnsi".to_string()));
    }

    #[test]
    fn add_style_overrides_shipped_style_by_id() {
        use crate::StyleBuilder;
        let mut doc = Document::new();
        let before = doc.styles().len();
        // Override the shipped Normal with a justified 12pt body style.
        doc.add_style(
            StyleBuilder::paragraph("Normal", "Normal")
                .font("Georgia")
                .size(12.0)
                .align("both"),
        );
        // Count unchanged (replaced, not appended).
        assert_eq!(doc.styles().len(), before);
        let rpr = doc.resolve_run_properties(Some("Normal"), None);
        assert_eq!(rpr.font_ascii, Some("Georgia".to_string()));
        assert_eq!(rpr.sz, Some(HalfPoint(24)));
    }

    #[test]
    fn add_page_background_at_index() {
        let mut doc = Document::new();
        doc.add_paragraph("Page 1");
        doc.add_paragraph("Page 2 marker");
        let png = [0x89, b'P', b'N', b'G', 0, 0, 0, 0];
        let at = doc.add_page_background_at(1, &png, "bg.png");
        assert_eq!(at, 1);
        // Inserted one content element at index 1.
        assert_eq!(doc.content_count(), 3);
        // Round-trips with a behindDoc anchor.
        let bytes = doc.to_bytes().expect("serialize");
        let xml = {
            let reopened = Document::from_bytes(&bytes).expect("reopen");
            reopened.content_count()
        };
        assert_eq!(xml, 3);
    }

    #[test]
    fn set_landscape() {
        let mut doc = Document::new();
        doc.set_landscape();
        let sect = doc.section_properties().unwrap();
        assert_eq!(sect.orientation, Some(ST_PageOrientation::Landscape));
        // Width should be > height in landscape
        assert!(sect.page_width.unwrap().0 > sect.page_height.unwrap().0);
    }

    #[test]
    fn set_margins() {
        let mut doc = Document::new();
        doc.set_margins(
            Length::inches(0.5),
            Length::inches(0.75),
            Length::inches(0.5),
            Length::inches(0.75),
        );
        let sect = doc.section_properties().unwrap();
        assert_eq!(sect.margin_top, Some(Twips(720)));
        assert_eq!(sect.margin_right, Some(Twips(1080)));
    }

    #[test]
    fn set_columns() {
        let mut doc = Document::new();
        doc.set_columns(2, Length::inches(0.5));
        let sect = doc.section_properties().unwrap();
        let cols = sect.columns.as_ref().unwrap();
        assert_eq!(cols.num, Some(2));
        assert_eq!(cols.space, Some(Twips(720)));
        assert_eq!(cols.equal_width, Some(true));
    }

    #[test]
    fn set_page_size() {
        let mut doc = Document::new();
        doc.set_page_size(Length::cm(21.0), Length::cm(29.7));
        let sect = doc.section_properties().unwrap();
        // A4: ~11906tw x ~16838tw
        let w = sect.page_width.unwrap().0;
        let h = sect.page_height.unwrap().0;
        assert!((w - 11906).abs() < 5);
        assert!((h - 16838).abs() < 5);
    }

    #[test]
    fn set_different_first_page() {
        let mut doc = Document::new();
        doc.set_different_first_page(true);
        assert_eq!(doc.section_properties().unwrap().title_pg, Some(true));
    }

    #[test]
    fn content_insertion_api() {
        let mut doc = Document::new();
        doc.add_paragraph("First");
        doc.add_paragraph("Third");

        // Insert in middle
        doc.insert_paragraph(1, "Second");
        assert_eq!(doc.content_count(), 3);
        let paras = doc.paragraphs();
        assert_eq!(paras[0].text(), "First");
        assert_eq!(paras[1].text(), "Second");
        assert_eq!(paras[2].text(), "Third");

        // Insert at beginning
        doc.insert_paragraph(0, "Zeroth");
        assert_eq!(doc.content_count(), 4);
        assert_eq!(doc.paragraphs()[0].text(), "Zeroth");
    }

    #[test]
    fn find_content_index_and_remove() {
        let mut doc = Document::new();
        doc.add_paragraph("Hello");
        doc.add_paragraph("{{PLACEHOLDER}}");
        doc.add_paragraph("World");

        assert_eq!(doc.find_content_index("{{PLACEHOLDER}}"), Some(1));
        assert_eq!(doc.find_content_index("NONEXISTENT"), None);

        assert!(doc.remove_content(1));
        assert_eq!(doc.content_count(), 2);
        assert_eq!(doc.paragraphs()[1].text(), "World");

        // Out of bounds
        assert!(!doc.remove_content(10));
    }

    #[test]
    fn insert_table_at_index() {
        let mut doc = Document::new();
        doc.add_paragraph("Before");
        doc.add_paragraph("After");

        doc.insert_table(1, 2, 3);
        assert_eq!(doc.content_count(), 3);
        assert_eq!(doc.table_count(), 1);
        // Paragraphs are still in correct order
        let paras = doc.paragraphs();
        assert_eq!(paras[0].text(), "Before");
        assert_eq!(paras[1].text(), "After");
    }

    #[test]
    fn replace_text_in_body() {
        let mut doc = Document::new();
        doc.add_paragraph("Hello {{name}}!");
        doc.add_paragraph("Welcome to {{company}}.");

        let count = doc.replace_text("{{name}}", "Alice");
        assert_eq!(count, 1);
        assert_eq!(doc.paragraphs()[0].text(), "Hello Alice!");

        let count = doc.replace_text("{{company}}", "Acme");
        assert_eq!(count, 1);
        assert_eq!(doc.paragraphs()[1].text(), "Welcome to Acme.");
    }

    #[test]
    fn replace_text_in_header_and_footer() {
        let mut doc = Document::new();
        doc.set_header("Header: {{title}}");
        doc.set_footer("Footer: {{title}}");
        doc.add_paragraph("Body: {{title}}");

        let count = doc.replace_text("{{title}}", "My Doc");
        assert_eq!(count, 3);

        assert_eq!(doc.paragraphs()[0].text(), "Body: My Doc");
        assert_eq!(doc.header_text().unwrap(), "Header: My Doc");
        assert_eq!(doc.footer_text().unwrap(), "Footer: My Doc");
    }

    #[test]
    fn replace_all_batch() {
        let mut doc = Document::new();
        doc.add_paragraph("{{a}} and {{b}}");

        let mut map = std::collections::HashMap::new();
        map.insert("{{a}}", "X");
        map.insert("{{b}}", "Y");
        let count = doc.replace_all(&map);
        assert_eq!(count, 2);
        assert_eq!(doc.paragraphs()[0].text(), "X and Y");
    }

    #[test]
    fn template_workflow_round_trip() {
        let mut doc = Document::new();
        doc.add_paragraph("Company: {{company}}");
        doc.add_paragraph("Date: {{date}}");

        doc.replace_text("{{company}}", "Acme Corp");
        doc.replace_text("{{date}}", "2026-02-22");

        // Round-trip
        let bytes = doc.to_bytes().unwrap();
        let doc2 = Document::from_bytes(&bytes).unwrap();
        assert_eq!(doc2.paragraphs()[0].text(), "Company: Acme Corp");
        assert_eq!(doc2.paragraphs()[1].text(), "Date: 2026-02-22");
    }

    #[test]
    fn add_background_image_round_trip() {
        // Create a minimal 1x1 PNG
        let png_data: Vec<u8> = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, // PNG signature
            0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, // IHDR chunk
            0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, // 1x1
            0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49,
            0x44, 0x41, 0x54, // IDAT chunk
            0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0xe2, 0x21,
            0xbc, 0x33, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, // IEND chunk
            0xae, 0x42, 0x60, 0x82,
        ];

        let mut doc = Document::new();
        doc.add_paragraph("Hello World");
        doc.add_background_image(&png_data, "bg.png");

        // Background image paragraph should be at index 0
        assert_eq!(doc.content_count(), 2);

        // Round-trip
        let bytes = doc.to_bytes().unwrap();
        let doc2 = Document::from_bytes(&bytes).unwrap();

        // Should still have 2 content items
        assert_eq!(doc2.content_count(), 2);
        // The second paragraph should have our text
        assert_eq!(doc2.paragraphs().last().unwrap().text(), "Hello World");
    }

    #[test]
    fn add_anchored_image() {
        let png_data: Vec<u8> = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0xe2, 0x21, 0xbc,
            0x33, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];

        let mut doc = Document::new();
        doc.add_paragraph("Content");
        doc.add_anchored_image(
            &png_data,
            "overlay.png",
            Length::inches(4.0),
            Length::inches(3.0),
            false,
        );
        assert_eq!(doc.content_count(), 2);
    }

    #[test]
    fn insert_toc_basic() {
        let mut doc = Document::new();
        doc.add_paragraph("Introduction");
        doc.add_paragraph("Chapter 1").style("Heading1");
        doc.add_paragraph("Some text in chapter 1.");
        doc.add_paragraph("Section 1.1").style("Heading2");
        doc.add_paragraph("Text in section 1.1.");
        doc.add_paragraph("Chapter 2").style("Heading1");
        doc.add_paragraph("Text in chapter 2.");

        // Before TOC: 7 content elements
        assert_eq!(doc.content_count(), 7);

        // Insert TOC at index 0 with max_level 2
        doc.insert_toc(0, 2);

        // TOC adds: 1 title + 3 heading entries (Ch1, Sec1.1, Ch2) = 4 paragraphs
        assert_eq!(doc.content_count(), 11);

        // Verify TOC title
        let paras = doc.paragraphs();
        assert_eq!(paras[0].text(), "Contents");

        // Entries are emitted as a real Word TOC field stored as raw XML on the
        // first entry paragraph; verify the field instruction + PAGEREF are present.
        let entry_xml: String = doc.document.body.content[1..4]
            .iter()
            .filter_map(|c| match c {
                BodyContent::Paragraph(p) => Some(
                    p.extra_xml
                        .iter()
                        .map(|(_, x)| String::from_utf8_lossy(x).into_owned())
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect();
        assert!(entry_xml.contains("TOC \\o"));
        assert!(entry_xml.contains("PAGEREF"));

        // Round-trip: save and re-open preserves content count.
        let bytes = doc.to_bytes().expect("should serialize");
        let doc2 = Document::from_bytes(&bytes).expect("should open");
        assert_eq!(doc2.content_count(), 11);
    }

    #[test]
    fn append_documents() {
        let mut doc_a = Document::new();
        doc_a.add_paragraph("Paragraph A1");
        doc_a.add_paragraph("Paragraph A2");

        let mut doc_b = Document::new();
        doc_b.add_paragraph("Paragraph B1");
        doc_b.add_paragraph("Paragraph B2");
        doc_b.add_paragraph("Paragraph B3");

        assert_eq!(doc_a.content_count(), 2);
        doc_a.append(&doc_b);
        assert_eq!(doc_a.content_count(), 5);

        let paras = doc_a.paragraphs();
        assert_eq!(paras[0].text(), "Paragraph A1");
        assert_eq!(paras[1].text(), "Paragraph A2");
        assert_eq!(paras[2].text(), "Paragraph B1");
        assert_eq!(paras[3].text(), "Paragraph B2");
        assert_eq!(paras[4].text(), "Paragraph B3");

        // Verify round-trip
        let bytes = doc_a.to_bytes().expect("serialize");
        let reopened = Document::from_bytes(&bytes).expect("open");
        assert_eq!(reopened.content_count(), 5);
    }

    #[test]
    fn append_with_section_break() {
        let mut doc_a = Document::new();
        doc_a.add_paragraph("A1");

        let mut doc_b = Document::new();
        doc_b.add_paragraph("B1");

        doc_a.append_with_break(&doc_b, crate::SectionBreak::Continuous);
        // 1 original + 1 section break paragraph + 1 merged = 3
        assert_eq!(doc_a.content_count(), 3);
    }

    #[test]
    fn insert_document_at_index() {
        let mut doc_a = Document::new();
        doc_a.add_paragraph("First");
        doc_a.add_paragraph("Last");

        let mut doc_b = Document::new();
        doc_b.add_paragraph("Middle 1");
        doc_b.add_paragraph("Middle 2");

        doc_a.insert_document(1, &doc_b);
        assert_eq!(doc_a.content_count(), 4);

        let paras = doc_a.paragraphs();
        assert_eq!(paras[0].text(), "First");
        assert_eq!(paras[1].text(), "Middle 1");
        assert_eq!(paras[2].text(), "Middle 2");
        assert_eq!(paras[3].text(), "Last");
    }

    #[test]
    fn merge_deduplicates_styles() {
        let mut doc_a = Document::new();
        doc_a.add_paragraph("A").style("Heading1");

        let mut doc_b = Document::new();
        doc_b.add_paragraph("B").style("Heading1");
        doc_b.add_style(
            crate::style::StyleBuilder::paragraph("CustomB", "Custom B").based_on("Normal"),
        );
        doc_b.add_paragraph("C").style("CustomB");

        let styles_before = doc_a.styles.styles.len();
        doc_a.append(&doc_b);
        let styles_after = doc_a.styles.styles.len();

        // Heading1 already existed, so only CustomB should be added
        assert_eq!(styles_after, styles_before + 1);
    }

    #[test]
    fn headings_and_outline() {
        let mut doc = Document::new();
        doc.add_paragraph("Intro");
        doc.add_paragraph("Chapter 1").style("Heading1");
        doc.add_paragraph("Section 1.1").style("Heading2");
        doc.add_paragraph("Section 1.2").style("Heading2");
        doc.add_paragraph("Chapter 2").style("Heading1");
        doc.add_paragraph("Section 2.1").style("Heading2");
        doc.add_paragraph("Sub 2.1.1").style("Heading3");

        let headings = doc.headings();
        assert_eq!(headings.len(), 6);
        assert_eq!(headings[0], (1, "Chapter 1".to_string()));
        assert_eq!(headings[1], (2, "Section 1.1".to_string()));
        assert_eq!(headings[5], (3, "Sub 2.1.1".to_string()));

        let outline = doc.document_outline();
        assert_eq!(outline.len(), 2); // Two h1 nodes
        assert_eq!(outline[0].text, "Chapter 1");
        assert_eq!(outline[0].children.len(), 2); // 1.1 and 1.2
        assert_eq!(outline[1].text, "Chapter 2");
        assert_eq!(outline[1].children.len(), 1); // 2.1
        assert_eq!(outline[1].children[0].children.len(), 1); // 2.1.1
    }

    #[test]
    fn word_count_basic() {
        let mut doc = Document::new();
        doc.add_paragraph("Hello world");
        doc.add_paragraph("Three more words");
        assert_eq!(doc.word_count(), 5);
    }

    #[test]
    fn audit_accessibility_missing_metadata() {
        let doc = Document::new();
        let issues = doc.audit_accessibility();
        // New document has no title or author
        assert!(issues.iter().any(|i| i.message.contains("no title")));
        assert!(issues.iter().any(|i| i.message.contains("no author")));
    }

    #[test]
    fn audit_heading_level_gap() {
        let mut doc = Document::new();
        doc.set_title("Test");
        doc.set_author("Test");
        doc.add_paragraph("Ch 1").style("Heading1");
        doc.add_paragraph("Skip to 3").style("Heading3");

        let issues = doc.audit_accessibility();
        assert!(
            issues
                .iter()
                .any(|i| i.message.contains("Heading level gap"))
        );
    }

    #[test]
    fn links_returns_empty_for_no_hyperlinks() {
        let mut doc = Document::new();
        doc.add_paragraph("No links here.");
        assert!(doc.links().is_empty());
    }

    #[test]
    fn images_returns_empty_for_text_only() {
        let mut doc = Document::new();
        doc.add_paragraph("Just text.");
        assert!(doc.images().is_empty());
    }

    #[test]
    fn equation_latex_round_trips() {
        let mut doc = Document::new();
        doc.add_paragraph("Formula:");
        doc.add_equation_latex(r"\frac{a}{b}^2");
        let bytes = doc.to_bytes().expect("serialize");
        // Regression guard: block equations MUST be wrapped in <w:p>. A bare
        // <m:oMathPara> under <w:body> violates the WML content model and Word
        // rejects the whole file (xmllint cannot catch this).
        let doc_xml = String::from_utf8(doc.document.to_xml().unwrap()).unwrap();
        assert!(
            doc_xml.contains("<w:p><m:oMathPara"),
            "oMathPara must be wrapped in w:p: {doc_xml}"
        );
        let reopened = Document::from_bytes(&bytes).expect("open");
        // The oMathPara is preserved as raw body content across the round-trip.
        assert!(reopened.content_count() >= 2);
    }

    #[test]
    fn app_properties_round_trip() {
        let mut doc = Document::new();
        doc.add_paragraph("Body");
        doc.set_company("Zavora");
        doc.set_application("zavora-docx");
        let bytes = doc.to_bytes().expect("serialize");
        let reopened = Document::from_bytes(&bytes).expect("open");
        let app = reopened.app_properties.expect("app props present");
        assert_eq!(app.company.as_deref(), Some("Zavora"));
        assert_eq!(app.application.as_deref(), Some("zavora-docx"));
    }

    #[test]
    fn glossary_and_custom_xml_parts() {
        let mut doc = Document::new();
        doc.add_paragraph("Body");
        doc.add_building_block("Disclaimer", "All rights reserved.");
        doc.add_custom_xml(r#"<root><item key="a">1</item></root>"#);
        let bytes = doc.to_bytes().expect("serialize");
        let reopened = Document::from_bytes(&bytes).expect("reopen");
        let g = reopened
            .package
            .get_part("/word/glossary/document.xml")
            .expect("glossary");
        let gs = String::from_utf8(g.to_vec()).unwrap();
        assert!(gs.contains(r#"w:val="Disclaimer""#), "block name: {gs}");
        assert!(gs.contains("All rights reserved."), "block body: {gs}");
        assert!(reopened.package.get_part("/customXml/item1.xml").is_some());
        assert!(
            reopened
                .package
                .get_part("/customXml/itemProps1.xml")
                .is_some()
        );
    }

    #[test]
    fn obfuscate_odttf_is_reversible() {
        let font: Vec<u8> = (0..64u8).collect();
        let guid = "00000000-0000-0000-0000-000000000001";
        let obf = obfuscate_odttf(&font, guid);
        // First 32 bytes changed, rest identical.
        assert_ne!(&obf[..32], &font[..32]);
        assert_eq!(&obf[32..], &font[32..]);
        // Deobfuscate (file-name form) restores the original.
        let restored =
            deobfuscate_odttf(&obf, "00000000-0000-0000-0000-000000000001.odttf").unwrap();
        assert_eq!(restored, font);
    }

    #[test]
    fn embed_font_produces_obfuscated_part() {
        let mut doc = Document::new();
        doc.add_paragraph("Body");
        doc.embed_font("MyFont", &(0..200u8).collect::<Vec<u8>>());
        let bytes = doc.to_bytes().expect("serialize");
        let reopened = Document::from_bytes(&bytes).expect("reopen");
        // The obfuscated font part must be present after round-trip.
        assert!(
            reopened
                .package
                .get_part("/word/fonts/font1.odttf")
                .is_some()
        );
    }

    #[test]
    fn threaded_comments_serialize() {
        let mut doc = Document::new();
        doc.add_paragraph("Body");
        doc.add_comment(1, "Alice", "Question?");
        doc.add_comment_reply(2, 1, "Bob", "Answer.");
        doc.add_comment(3, "Alice", "Fix this.");
        doc.resolve_comment(3);
        let bytes = doc.to_bytes().expect("serialize");
        // Re-open to confirm the package is structurally sound.
        let _ = Document::from_bytes(&bytes).expect("open");
        // Inspect the commentsExtended part via a fresh package read.
        let pkg = OpcPackage::from_reader(std::io::Cursor::new(&bytes)).expect("pkg");
        let ext = pkg
            .get_part("/word/commentsExtended.xml")
            .expect("commentsExtended part");
        let s = String::from_utf8(ext.to_vec()).unwrap();
        assert!(s.contains("w15:paraIdParent"), "reply links parent: {s}");
        assert!(s.contains(r#"w15:done="1""#), "resolved flag: {s}");
        // people.xml lists unique comment authors.
        let people = pkg.get_part("/word/people.xml").expect("people part");
        let ps = String::from_utf8(people.to_vec()).unwrap();
        assert!(ps.contains(r#"w15:author="Alice""#), "Alice author: {ps}");
        assert!(ps.contains(r#"w15:author="Bob""#), "Bob author: {ps}");
    }

    #[test]
    fn settings_setters_serialize_and_round_trip() {
        let mut doc = Document::new();
        doc.add_paragraph("Body");
        doc.set_mirror_margins(true);
        doc.set_default_tab_stop(Length::twips(720));
        doc.set_zoom(140);
        doc.set_document_language("fr-FR");
        let bytes = doc.to_bytes().expect("serialize");
        let reopened = Document::from_bytes(&bytes).expect("open");
        assert!(reopened.settings.mirror_margins);
        assert_eq!(reopened.settings.zoom_percent, Some(140));
        assert_eq!(reopened.settings.default_tab_stop.map(|t| t.0), Some(720));
        assert_eq!(
            reopened.settings.theme_font_lang.unwrap().val.as_deref(),
            Some("fr-FR")
        );
    }
}
