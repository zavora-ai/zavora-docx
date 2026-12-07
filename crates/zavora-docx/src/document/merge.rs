//! Bringing another document's body into this one together with what the body refers to.
//!
//! Body markup names other parts by relationship id (pictures, charts, hyperlinks, embedded
//! objects), comments and notes by number, and bookmarks by name. Each of those is local to the
//! document it came from, so a copied body is rewritten before it joins this one.

use std::collections::{HashMap, HashSet};

use regex::{Captures, Regex};
use zavora_docx_opc::OpcPackage;
use zavora_docx_opc::relationship::{Relationship, rel_types};
use zavora_docx_oxml::document::{BodyContent, CT_Body};
use zavora_docx_oxml::footnotes::CT_Footnotes;

use super::Document;

impl Document {
    /// `other`'s body content, ready to stand in this document: the parts it refers to are
    /// copied in under new relationship ids, its comments and notes are added under new ids,
    /// and bookmarks whose names or ids this document already uses are renamed.
    pub(super) fn import_body(&mut self, other: &Document) -> Vec<BodyContent> {
        let Ok(xml) = CT_Body::content_to_xml(&other.document.body.content) else {
            return other.document.body.content.clone();
        };
        let xml = String::from_utf8_lossy(&xml).into_owned();
        let xml = self.import_relationships(other, &xml);
        let xml = self.import_comments(other, &xml);
        let xml = import_notes(
            &mut self.package,
            &self.doc_part_name,
            &mut self.footnotes,
            other.footnotes.as_ref(),
            NoteKind::Footnote,
            &xml,
        );
        let xml = import_notes(
            &mut self.package,
            &self.doc_part_name,
            &mut self.endnotes,
            other.endnotes.as_ref(),
            NoteKind::Endnote,
            &xml,
        );
        let xml = self.rename_clashing_bookmarks(&xml);
        CT_Body::content_from_xml(xml.as_bytes())
            .unwrap_or_else(|_| other.document.body.content.clone())
    }

    /// Copies every part the markup refers to by relationship id and rewrites the ids.
    fn import_relationships(&mut self, other: &Document, xml: &str) -> String {
        let attribute = Regex::new(r#"(\s(?:r:[A-Za-z]+|o:relid)=")([^"]+)(")"#).unwrap();
        let Some(other_rels) = other.package.get_part_rels(&other.doc_part_name) else {
            return xml.to_string();
        };
        let mut ids: HashMap<String, String> = HashMap::new();
        let mut copied: HashMap<String, String> = HashMap::new();
        for caps in attribute.captures_iter(xml) {
            let id = &caps[2];
            if ids.contains_key(id) {
                continue;
            }
            let Some(rel) = other_rels.get_by_id(id) else {
                continue;
            };
            let new_id = if rel.target_mode.as_deref() == Some("External") {
                self.package
                    .get_or_create_part_rels(&self.doc_part_name)
                    .add_external(&rel.rel_type, &rel.target)
            } else {
                let source = resolve_part(&other.doc_part_name, &rel.target);
                let Some(part) = copy_part(&mut self.package, &other.package, &source, &mut copied)
                else {
                    continue;
                };
                self.package
                    .get_or_create_part_rels(&self.doc_part_name)
                    .add(&rel.rel_type, &retarget(&rel.target, &part))
            };
            ids.insert(id.to_string(), new_id);
        }
        attribute
            .replace_all(xml, |caps: &Captures| match ids.get(&caps[2]) {
                Some(new_id) => format!("{}{new_id}{}", &caps[1], &caps[3]),
                None => caps[0].to_string(),
            })
            .into_owned()
    }

    /// Adds the comments the markup marks under ids this document does not use.
    ///
    /// A comment keeps its author, text, reply parent and resolved state; formatting inside a
    /// comment that came with `other`'s file is reduced to its text.
    fn import_comments(&mut self, other: &Document, xml: &str) -> String {
        let marks =
            Regex::new(r#"(<w:comment(?:RangeStart|RangeEnd|Reference)\b[^>]*?\sw:id=")(\d+)(")"#)
                .unwrap();
        let mut referenced: Vec<u32> = Vec::new();
        for caps in marks.captures_iter(xml) {
            if let Ok(id) = caps[2].parse::<u32>()
                && !referenced.contains(&id)
            {
                referenced.push(id);
            }
        }
        if referenced.is_empty() {
            return xml.to_string();
        }
        let comments = other.comment_records();
        let mut next = self
            .comment_ids()
            .into_iter()
            .max()
            .map_or(0, |max| max + 1);
        let mut ids: HashMap<u32, u32> = HashMap::new();
        for id in &referenced {
            if comments.iter().any(|c| c.id == *id) {
                ids.insert(*id, next);
                next += 1;
            }
        }
        for comment in comments.iter().filter(|c| ids.contains_key(&c.id)) {
            self.push_comment(
                ids[&comment.id],
                &comment.author,
                &comment.text,
                comment.parent.and_then(|parent| ids.get(&parent).copied()),
                comment.resolved,
            );
        }
        marks
            .replace_all(xml, |caps: &Captures| {
                match caps[2].parse::<u32>().ok().and_then(|id| ids.get(&id)) {
                    Some(new_id) => format!("{}{new_id}{}", &caps[1], &caps[3]),
                    None => caps[0].to_string(),
                }
            })
            .into_owned()
    }

    /// Every comment of this document with its author, text, parent and state: those it was
    /// opened with, then those added since.
    fn comment_records(&self) -> Vec<CommentRecord> {
        let mut records = Vec::new();
        if let Some(base) = &self.base_comments {
            let xml = String::from_utf8_lossy(&base.comments);
            let comment = Regex::new(r"(?s)<w:comment\b([^>]*)>(.*?)</w:comment>").unwrap();
            let id_attr = Regex::new(r#"\bw:id="(\d+)""#).unwrap();
            let author_attr = Regex::new(r#"\bw:author="([^"]*)""#).unwrap();
            let text_run = Regex::new(r"<w:t(?:\s[^>]*)?>([^<]*)</w:t>").unwrap();
            // commentsExtended: a comment's paraId -> (parent paraId, done).
            let extended = base
                .extended
                .as_deref()
                .map(String::from_utf8_lossy)
                .unwrap_or_default();
            let entry = Regex::new(r"<w15:commentEx\b([^>]*)/?>").unwrap();
            let attr = |attrs: &str, name: &str| {
                Regex::new(&format!(r#"\b{name}="([^"]*)""#))
                    .unwrap()
                    .captures(attrs)
                    .map(|caps| caps[1].to_string())
            };
            let state: HashMap<String, (Option<String>, bool)> = entry
                .captures_iter(&extended)
                .filter_map(|caps| {
                    let para_id = attr(&caps[1], "w15:paraId")?;
                    let parent = attr(&caps[1], "w15:paraIdParent");
                    let done = attr(&caps[1], "w15:done").is_some_and(|d| d == "1");
                    Some((para_id, (parent, done)))
                })
                .collect();
            let id_of_para = |para_id: &str| {
                base.ids
                    .iter()
                    .find(|(_, p)| p.as_deref() == Some(para_id))
                    .map(|(id, _)| *id)
            };
            for caps in comment.captures_iter(&xml) {
                let Some(id) = id_attr
                    .captures(&caps[1])
                    .and_then(|c| c[1].parse::<u32>().ok())
                else {
                    continue;
                };
                let author = author_attr
                    .captures(&caps[1])
                    .map(|c| unescape(&c[1]))
                    .unwrap_or_default();
                let text = caps[2]
                    .split("</w:p>")
                    .map(|para| {
                        text_run
                            .captures_iter(para)
                            .map(|t| unescape(&t[1]))
                            .collect::<String>()
                    })
                    .filter(|para| !para.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                let (parent, resolved) = base
                    .ids
                    .iter()
                    .find(|(base_id, _)| *base_id == id)
                    .and_then(|(_, para_id)| para_id.as_ref())
                    .and_then(|para_id| state.get(para_id))
                    .map(|(parent, done)| (parent.as_deref().and_then(id_of_para), *done))
                    .unwrap_or((None, false));
                records.push(CommentRecord {
                    id,
                    author,
                    text,
                    parent,
                    resolved,
                });
            }
        }
        records.extend(self.comments.iter().map(|c| CommentRecord {
            id: c.id,
            author: c.author.clone(),
            text: c.text.clone(),
            parent: c.parent,
            resolved: c.resolved,
        }));
        records
    }

    /// Gives incoming bookmarks ids above this document's, and new names where a name is taken.
    fn rename_clashing_bookmarks(&self, xml: &str) -> String {
        let start = Regex::new(r"<w:bookmarkStart\b[^>]*>").unwrap();
        let id_attr = Regex::new(r#"\sw:id="(\d+)""#).unwrap();
        let name_attr = Regex::new(r#"\sw:name="([^"]*)""#).unwrap();
        let own = CT_Body::content_to_xml(&self.document.body.content).unwrap_or_default();
        let own = String::from_utf8_lossy(&own);
        let mut names: HashSet<String> = HashSet::new();
        let mut max_id = 0u32;
        for tag in start.find_iter(&own) {
            if let Some(caps) = name_attr.captures(tag.as_str()) {
                names.insert(caps[1].to_string());
            }
            if let Some(id) = id_attr
                .captures(tag.as_str())
                .and_then(|caps| caps[1].parse::<u32>().ok())
            {
                max_id = max_id.max(id);
            }
        }
        let incoming: Vec<String> = start
            .find_iter(xml)
            .filter_map(|tag| name_attr.captures(tag.as_str()).map(|c| c[1].to_string()))
            .collect();
        let mut renamed: HashMap<String, String> = HashMap::new();
        for name in &incoming {
            if names.contains(name) && !renamed.contains_key(name) {
                let new_name = (2..)
                    .map(|n| format!("{name}_{n}"))
                    .find(|candidate| !names.contains(candidate) && !incoming.contains(candidate))
                    .expect("an unused bookmark name");
                names.insert(new_name.clone());
                renamed.insert(name.clone(), new_name);
            }
        }

        let offset = max_id + 1;
        let ids = Regex::new(r#"(<w:bookmark(?:Start|End)\b[^>]*?\sw:id=")(\d+)(")"#).unwrap();
        let mut xml = ids
            .replace_all(xml, |caps: &Captures| match caps[2].parse::<u32>() {
                Ok(id) => format!("{}{}{}", &caps[1], id + offset, &caps[3]),
                Err(_) => caps[0].to_string(),
            })
            .into_owned();
        for (old, new) in &renamed {
            let old = regex::escape(old);
            let references = Regex::new(&format!(
                r#"((?:<w:bookmarkStart\b[^>]*?\sw:name|\sw:anchor)="){old}(")|(\b(?:PAGEREF|REF)\s+){old}\b|(HYPERLINK\s+\\l\s+&quot;){old}(&quot;)"#
            ))
            .unwrap();
            xml = references
                .replace_all(&xml, |caps: &Captures| {
                    if let Some(lead) = caps.get(1) {
                        format!("{}{new}{}", lead.as_str(), &caps[2])
                    } else if let Some(lead) = caps.get(3) {
                        format!("{}{new}", lead.as_str())
                    } else {
                        format!("{}{new}{}", &caps[4], &caps[5])
                    }
                })
                .into_owned();
        }
        xml
    }
}

/// A comment as merging needs it.
struct CommentRecord {
    id: u32,
    author: String,
    text: String,
    parent: Option<u32>,
    resolved: bool,
}

#[derive(Clone, Copy)]
enum NoteKind {
    Footnote,
    Endnote,
}

/// Adds the notes the markup refers to under ids `notes` does not use, and rewrites the ids.
fn import_notes(
    package: &mut OpcPackage,
    doc_part_name: &str,
    notes: &mut Option<CT_Footnotes>,
    other_notes: Option<&CT_Footnotes>,
    kind: NoteKind,
    xml: &str,
) -> String {
    let (tag, rel_type, target) = match kind {
        NoteKind::Footnote => ("footnoteReference", rel_types::FOOTNOTES, "footnotes.xml"),
        NoteKind::Endnote => ("endnoteReference", rel_types::ENDNOTES, "endnotes.xml"),
    };
    let Some(other_notes) = other_notes else {
        return xml.to_string();
    };
    let reference = Regex::new(&format!(r#"(<w:{tag}\b[^>]*?\sw:id=")(-?\d+)(")"#)).unwrap();
    let mut ids: HashMap<i32, i32> = HashMap::new();
    for caps in reference.captures_iter(xml) {
        let Ok(id) = caps[2].parse::<i32>() else {
            continue;
        };
        if ids.contains_key(&id) {
            continue;
        }
        let Some(note) = other_notes.get_by_id(id) else {
            continue;
        };
        let notes = notes.get_or_insert_with(|| {
            package
                .get_or_create_part_rels(doc_part_name)
                .add_if_absent(rel_type, target);
            CT_Footnotes::new()
        });
        let new_id = notes.footnotes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        let mut note = note.clone();
        note.id = new_id;
        notes.footnotes.push(note);
        ids.insert(id, new_id);
    }
    reference
        .replace_all(xml, |caps: &Captures| {
            match caps[2].parse::<i32>().ok().and_then(|id| ids.get(&id)) {
                Some(new_id) => format!("{}{new_id}{}", &caps[1], &caps[3]),
                None => caps[0].to_string(),
            }
        })
        .into_owned()
}

/// Copies `source` and, through its own relationships, every internal part it refers to.
/// Returns the new part's name, or `None` when `other` has no such part.
fn copy_part(
    package: &mut OpcPackage,
    other: &OpcPackage,
    source: &str,
    copied: &mut HashMap<String, String>,
) -> Option<String> {
    if let Some(done) = copied.get(source) {
        return Some(done.clone());
    }
    let data = other.get_part(source)?.to_vec();
    let name = free_part_name(package, source);
    copied.insert(source.to_string(), name.clone());
    if let Some(content_type) = other.content_types.content_type_for(source)
        && package.content_types.content_type_for(&name) != Some(content_type)
    {
        package.content_types.add_override(&name, content_type);
    }
    package.set_part(&name, data);
    if let Some(rels) = other.get_part_rels(source) {
        for rel in rels.items.clone() {
            let target = if rel.target_mode.as_deref() == Some("External") {
                rel.target.clone()
            } else {
                let inner = resolve_part(source, &rel.target);
                match copy_part(package, other, &inner, copied) {
                    Some(part) => retarget(&rel.target, &part),
                    None => rel.target.clone(),
                }
            };
            package
                .get_or_create_part_rels(&name)
                .items
                .push(Relationship { target, ..rel });
        }
    }
    Some(name)
}

/// `source`'s name when this package does not have it, otherwise the same name with the first
/// free number before the extension (`/word/media/image3.png`).
fn free_part_name(package: &OpcPackage, source: &str) -> String {
    if package.get_part(source).is_none() {
        return source.to_string();
    }
    let (stem, ext) = match source.rfind('.') {
        Some(dot) if dot > source.rfind('/').unwrap_or(0) => (&source[..dot], &source[dot..]),
        _ => (source, ""),
    };
    let stem = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    (1..)
        .map(|n| format!("{stem}{n}{ext}"))
        .find(|name| package.get_part(name).is_none())
        .expect("an unused part name")
}

/// The part a relationship target names, relative to the part that holds the relationship.
fn resolve_part(from_part: &str, target: &str) -> String {
    if target.starts_with('/') {
        return target.to_string();
    }
    let mut segments: Vec<&str> = from_part.split('/').collect();
    segments.pop();
    for segment in target.split('/') {
        match segment {
            ".." => {
                segments.pop();
            }
            "." | "" => {}
            other => segments.push(other),
        }
    }
    let joined = segments.join("/");
    if joined.starts_with('/') {
        joined
    } else {
        format!("/{joined}")
    }
}

/// `target` with its file name replaced by `part`'s: copies keep the source's folder.
fn retarget(target: &str, part: &str) -> String {
    let file = part.rsplit('/').next().unwrap_or(part);
    match target.rfind('/') {
        Some(slash) => format!("{}{file}", &target[..=slash]),
        None => file.to_string(),
    }
}

/// Text of an XML attribute value or text node.
fn unescape(text: &str) -> String {
    let entity = Regex::new(r"&(amp|lt|gt|quot|apos|#\d+|#x[0-9A-Fa-f]+);").unwrap();
    entity
        .replace_all(text, |caps: &Captures| match &caps[1] {
            "amp" => "&".to_string(),
            "lt" => "<".to_string(),
            "gt" => ">".to_string(),
            "quot" => "\"".to_string(),
            "apos" => "'".to_string(),
            code => {
                let value = match code.strip_prefix("#x") {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => code[1..].parse().ok(),
                };
                value
                    .and_then(char::from_u32)
                    .map(String::from)
                    .unwrap_or_else(|| caps[0].to_string())
            }
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_names_resolve_against_the_holding_part() {
        assert_eq!(
            resolve_part("/word/document.xml", "media/image1.png"),
            "/word/media/image1.png"
        );
        assert_eq!(
            resolve_part("/word/charts/chart1.xml", "../embeddings/sheet1.xlsx"),
            "/word/embeddings/sheet1.xlsx"
        );
        assert_eq!(
            resolve_part("/word/document.xml", "/customXml/item1.xml"),
            "/customXml/item1.xml"
        );
        assert_eq!(
            retarget("../embeddings/sheet1.xlsx", "/word/embeddings/sheet4.xlsx"),
            "../embeddings/sheet4.xlsx"
        );
        assert_eq!(
            retarget("chart1.xml", "/word/charts/chart3.xml"),
            "chart3.xml"
        );
    }

    #[test]
    fn entities_are_decoded() {
        assert_eq!(
            unescape("R&amp;D &lt;b&gt; &quot;q&quot; &apos;s&apos; &#233;&#x41;"),
            "R&D <b> \"q\" 's' éA"
        );
    }
}
