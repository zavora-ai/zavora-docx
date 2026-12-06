//! OPC Package — read/write ZIP-based OOXML packages.

use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::path::Path;

use zip::ZipWriter;
use zip::read::ZipArchive;
use zip::write::SimpleFileOptions;

use crate::content_types::ContentTypes;
use crate::error::{OpcError, Result};
use crate::relationship::{Relationships, rel_types};

/// A single part within the OPC package.
#[derive(Debug, Clone)]
pub struct PackagePart {
    /// Part name (URI), e.g. "/word/document.xml"
    pub name: String,
    /// Raw bytes of the part content
    pub data: Vec<u8>,
}

/// Bounds on what reading a package may allocate.
///
/// A ZIP entry declares its own uncompressed size, and a small hostile file can
/// declare, or simply inflate to, gigabytes. Reading stops with
/// [`OpcError::LimitExceeded`] as soon as an entry or the package as a whole
/// passes these bounds, so memory stays proportional to the limits rather than
/// to what the archive claims.
///
/// # Example
///
/// ```
/// use zavora_docx_opc::ReadLimits;
///
/// let limits = ReadLimits {
///     max_total_size: 64 * 1024 * 1024,
///     ..ReadLimits::default()
/// };
/// assert!(limits.max_total_size < ReadLimits::default().max_total_size);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadLimits {
    /// Most entries the archive may hold.
    pub max_entries: usize,
    /// Most bytes a single part may inflate to.
    pub max_part_size: u64,
    /// Most bytes all parts together may inflate to.
    pub max_total_size: u64,
}

impl ReadLimits {
    /// No bounds, as before limits existed. Use only for trusted input.
    pub const UNLIMITED: ReadLimits = ReadLimits {
        max_entries: usize::MAX,
        max_part_size: u64::MAX,
        max_total_size: u64::MAX,
    };
}

impl Default for ReadLimits {
    /// 10 000 entries, 512 MiB per part and 1 GiB in total: far above any
    /// document Word produces, low enough that a ZIP bomb cannot exhaust memory.
    fn default() -> Self {
        ReadLimits {
            max_entries: 10_000,
            max_part_size: 512 * 1024 * 1024,
            max_total_size: 1024 * 1024 * 1024,
        }
    }
}

/// An in-memory representation of an OPC package (ZIP archive).
#[derive(Debug, Clone)]
pub struct OpcPackage {
    /// Content types from `[Content_Types].xml`
    pub content_types: ContentTypes,
    /// Package-level relationships from `_rels/.rels`
    pub package_rels: Relationships,
    /// Part-level relationships keyed by the part they belong to.
    /// Key is the part name (e.g. "/word/document.xml"),
    /// value is the parsed relationships.
    pub part_rels: HashMap<String, Relationships>,
    /// All parts keyed by their URI (e.g. "/word/document.xml").
    pub parts: HashMap<String, Vec<u8>>,
}

impl OpcPackage {
    /// Open an OPC package from a file path, within the default [`ReadLimits`].
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_with_limits(path, ReadLimits::default())
    }

    /// Open an OPC package from a file path, within the given limits.
    ///
    /// # Errors
    ///
    /// Returns [`OpcError::LimitExceeded`] when the package passes `limits`.
    pub fn open_with_limits<P: AsRef<Path>>(path: P, limits: ReadLimits) -> Result<Self> {
        let file = std::fs::File::open(path)?;
        Self::from_reader_with_limits(file, limits)
    }

    /// Open an OPC package from any reader that implements Read + Seek, within
    /// the default [`ReadLimits`].
    pub fn from_reader<R: Read + Seek>(reader: R) -> Result<Self> {
        Self::from_reader_with_limits(reader, ReadLimits::default())
    }

    /// Open an OPC package from any reader that implements Read + Seek, within
    /// the given limits.
    ///
    /// # Errors
    ///
    /// Returns [`OpcError::LimitExceeded`] when the archive holds more entries,
    /// or inflates to more bytes, than `limits` allow.
    pub fn from_reader_with_limits<R: Read + Seek>(reader: R, limits: ReadLimits) -> Result<Self> {
        let mut archive = ZipArchive::new(reader)?;
        if archive.len() > limits.max_entries {
            return Err(OpcError::LimitExceeded(format!(
                "the archive holds {} entries; the limit is {}",
                archive.len(),
                limits.max_entries
            )));
        }
        let mut raw_parts: HashMap<String, Vec<u8>> = HashMap::new();
        let mut total: u64 = 0;

        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name()?.into_owned();
            let budget = limits
                .max_part_size
                .min(limits.max_total_size.saturating_sub(total));
            // The declared size is checked first to fail fast; the read is capped
            // as well because an entry can inflate past what it declares.
            if entry.size() > budget {
                return Err(part_too_large(&name, entry.size(), &limits));
            }
            // Reserve no more than 16 MiB up front; a lying header cannot force a
            // large allocation before any bytes arrive.
            let mut data = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
            (&mut entry)
                .take(budget.saturating_add(1))
                .read_to_end(&mut data)?;
            let read = data.len() as u64;
            if read > budget {
                return Err(part_too_large(&name, read, &limits));
            }
            total += read;
            raw_parts.insert(name, data);
        }

        // Parse [Content_Types].xml
        let ct_xml = raw_parts
            .get("[Content_Types].xml")
            .ok_or_else(|| OpcError::PartNotFound("[Content_Types].xml".into()))?;
        let content_types = ContentTypes::from_xml(ct_xml)?;

        // Parse package-level relationships: _rels/.rels
        let package_rels = if let Some(rels_xml) = raw_parts.get("_rels/.rels") {
            Relationships::from_xml(rels_xml)?
        } else {
            Relationships::new()
        };

        // Parse all part-level .rels files
        let mut part_rels = HashMap::new();
        let rels_entries: Vec<String> = raw_parts
            .keys()
            .filter(|k| k.ends_with(".rels") && *k != "_rels/.rels")
            .cloned()
            .collect();

        for rels_path in rels_entries {
            if let Some(xml_data) = raw_parts.get(&rels_path) {
                let rels = Relationships::from_xml(xml_data)?;
                // Convert rels path to the part name it belongs to.
                // e.g. "word/_rels/document.xml.rels" → "/word/document.xml"
                let part_name = rels_path_to_part_name(&rels_path);
                part_rels.insert(part_name, rels);
            }
        }

        // Build parts map with leading "/" normalized. The raw map is consumed so
        // each part's bytes are held once, not twice.
        let mut parts = HashMap::new();
        for (name, data) in raw_parts {
            if name == "[Content_Types].xml" || name.ends_with(".rels") {
                continue;
            }
            let normalized = if name.starts_with('/') {
                name
            } else {
                format!("/{name}")
            };
            parts.insert(normalized, data);
        }

        Ok(OpcPackage {
            content_types,
            package_rels,
            part_rels,
            parts,
        })
    }

    /// Save the OPC package to a file path.
    pub fn save<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        let file = std::fs::File::create(path)?;
        self.write_to(file)
    }

    /// Write the OPC package to any writer.
    pub fn write_to<W: Write + Seek>(&self, writer: W) -> Result<()> {
        let mut zip = ZipWriter::new(writer);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        // Write [Content_Types].xml
        let ct_xml = self.content_types.to_xml()?;
        zip.start_file("[Content_Types].xml", options)?;
        zip.write_all(&ct_xml)?;

        // Write _rels/.rels
        let pkg_rels_xml = self.package_rels.to_xml()?;
        zip.start_file("_rels/.rels", options)?;
        zip.write_all(&pkg_rels_xml)?;

        // Write part-level .rels files
        for (part_name, rels) in &self.part_rels {
            let rels_path = part_name_to_rels_path(part_name);
            let rels_xml = rels.to_xml()?;
            zip.start_file(&rels_path, options)?;
            zip.write_all(&rels_xml)?;
        }

        // Write all parts
        for (name, data) in &self.parts {
            // Strip leading "/" for ZIP entry name
            let zip_name = name.strip_prefix('/').unwrap_or(name);
            zip.start_file(zip_name, options)?;
            zip.write_all(data)?;
        }

        zip.finish()?;
        Ok(())
    }

    /// Get raw bytes of a part by its URI.
    pub fn get_part(&self, part_name: &str) -> Option<&[u8]> {
        self.parts.get(part_name).map(|v| v.as_slice())
    }

    /// Set (or replace) a part's raw bytes.
    pub fn set_part(&mut self, part_name: &str, data: Vec<u8>) {
        self.parts.insert(part_name.to_string(), data);
    }

    /// Get the relationships for a specific part.
    pub fn get_part_rels(&self, part_name: &str) -> Option<&Relationships> {
        self.part_rels.get(part_name)
    }

    /// Get or create the relationships for a specific part.
    pub fn get_or_create_part_rels(&mut self, part_name: &str) -> &mut Relationships {
        self.part_rels.entry(part_name.to_string()).or_default()
    }

    /// Resolve the target URI of a relationship relative to its source part.
    ///
    /// `.` and `..` segments are folded, so `../customXml/item1.xml` from
    /// `/word/document.xml` names `/customXml/item1.xml`; `..` never climbs
    /// above the package root.
    ///
    /// # Example
    ///
    /// ```
    /// use zavora_docx_opc::OpcPackage;
    ///
    /// assert_eq!(
    ///     OpcPackage::resolve_rel_target("/word/document.xml", "../customXml/item1.xml"),
    ///     "/customXml/item1.xml"
    /// );
    /// ```
    pub fn resolve_rel_target(source_part: &str, rel_target: &str) -> String {
        let joined = if rel_target.starts_with('/') {
            rel_target.to_string()
        } else {
            let dir = match source_part.rfind('/') {
                Some(pos) => &source_part[..=pos],
                None => "/",
            };
            format!("{dir}{rel_target}")
        };
        let mut segments: Vec<&str> = Vec::new();
        for segment in joined.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    segments.pop();
                }
                other => segments.push(other),
            }
        }
        format!("/{}", segments.join("/"))
    }

    /// Find the main document part URI by looking at package relationships.
    pub fn main_document_part(&self) -> Option<String> {
        self.package_rels
            .get_by_type(rel_types::DOCUMENT)
            .map(|rel| Self::resolve_rel_target("/", &rel.target))
    }

    /// Create a new, minimal OPC package suitable for a .docx file.
    pub fn new_docx() -> Self {
        let content_types = ContentTypes::new_docx();
        let mut package_rels = Relationships::new();
        package_rels.add(rel_types::DOCUMENT, "word/document.xml");

        OpcPackage {
            content_types,
            package_rels,
            part_rels: HashMap::new(),
            parts: HashMap::new(),
        }
    }
}

fn part_too_large(name: &str, size: u64, limits: &ReadLimits) -> OpcError {
    OpcError::LimitExceeded(format!(
        "part '{name}' inflates to at least {size} bytes, past the limit of {} bytes per part \
         and {} bytes in total",
        limits.max_part_size, limits.max_total_size
    ))
}

/// Convert a .rels file path to the part name it belongs to.
/// e.g. "word/_rels/document.xml.rels" → "/word/document.xml"
fn rels_path_to_part_name(rels_path: &str) -> String {
    // Remove "_rels/" segment and ".rels" suffix
    let path = rels_path
        .replace("_rels/", "")
        .trim_end_matches(".rels")
        .to_string();
    if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    }
}

/// Convert a part name to its .rels file path.
/// e.g. "/word/document.xml" → "word/_rels/document.xml.rels"
fn part_name_to_rels_path(part_name: &str) -> String {
    let name = part_name.strip_prefix('/').unwrap_or(part_name);
    if let Some(pos) = name.rfind('/') {
        let dir = &name[..pos];
        let file = &name[pos + 1..];
        format!("{dir}/_rels/{file}.rels")
    } else {
        format!("_rels/{name}.rels")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rels_path_conversion() {
        assert_eq!(
            rels_path_to_part_name("word/_rels/document.xml.rels"),
            "/word/document.xml"
        );
        assert_eq!(
            part_name_to_rels_path("/word/document.xml"),
            "word/_rels/document.xml.rels"
        );
    }

    #[test]
    fn resolve_relative_target() {
        assert_eq!(
            OpcPackage::resolve_rel_target("/word/document.xml", "styles.xml"),
            "/word/styles.xml"
        );
        assert_eq!(
            OpcPackage::resolve_rel_target("/word/document.xml", "/word/styles.xml"),
            "/word/styles.xml"
        );
    }

    #[test]
    fn new_docx_package() {
        let pkg = OpcPackage::new_docx();
        assert!(pkg.main_document_part().is_some());
        assert_eq!(pkg.main_document_part().unwrap(), "/word/document.xml");
    }

    #[test]
    fn round_trip_package() {
        let mut pkg = OpcPackage::new_docx();
        pkg.set_part("/word/document.xml", b"<document/>".to_vec());

        // Write to memory
        let mut buf = std::io::Cursor::new(Vec::new());
        pkg.write_to(&mut buf).unwrap();

        // Read back
        buf.set_position(0);
        let pkg2 = OpcPackage::from_reader(buf).unwrap();
        assert_eq!(
            pkg2.get_part("/word/document.xml"),
            Some(b"<document/>".as_slice())
        );
        assert!(pkg2.main_document_part().is_some());
    }

    #[test]
    fn resolve_target_folds_dot_segments() {
        assert_eq!(
            OpcPackage::resolve_rel_target("/word/document.xml", "../customXml/item1.xml"),
            "/customXml/item1.xml"
        );
        assert_eq!(
            OpcPackage::resolve_rel_target("/word/document.xml", "./media/image1.png"),
            "/word/media/image1.png"
        );
        assert_eq!(
            OpcPackage::resolve_rel_target("/word/document.xml", "../../../../etc/passwd"),
            "/etc/passwd"
        );
        assert_eq!(
            OpcPackage::resolve_rel_target("/", "word/document.xml"),
            "/word/document.xml"
        );
    }

    #[test]
    fn main_document_part_accepts_a_dotted_target() {
        let mut pkg = OpcPackage::new_docx();
        pkg.package_rels = Relationships::new();
        pkg.package_rels
            .add(rel_types::DOCUMENT, "./word/document.xml");
        assert_eq!(
            pkg.main_document_part().as_deref(),
            Some("/word/document.xml")
        );
    }

    /// A package whose single part is `size` zero bytes: tiny on disk once deflated.
    fn package_with_zeros(size: usize) -> Vec<u8> {
        let mut pkg = OpcPackage::new_docx();
        pkg.set_part("/word/document.xml", b"<document/>".to_vec());
        pkg.set_part("/word/media/zeros.bin", vec![0u8; size]);
        let mut buf = std::io::Cursor::new(Vec::new());
        pkg.write_to(&mut buf).unwrap();
        buf.into_inner()
    }

    #[test]
    fn a_part_past_the_part_limit_is_refused() {
        let bytes = package_with_zeros(4 * 1024 * 1024);
        assert!(
            bytes.len() < 64 * 1024,
            "the fixture should be a small bomb"
        );
        let limits = ReadLimits {
            max_part_size: 1024 * 1024,
            ..ReadLimits::default()
        };
        let err =
            OpcPackage::from_reader_with_limits(std::io::Cursor::new(bytes), limits).unwrap_err();
        assert!(matches!(err, OpcError::LimitExceeded(_)), "{err}");
    }

    #[test]
    fn a_package_past_the_total_limit_is_refused() {
        let bytes = package_with_zeros(2 * 1024 * 1024);
        let limits = ReadLimits {
            max_total_size: 1024 * 1024,
            ..ReadLimits::default()
        };
        let err =
            OpcPackage::from_reader_with_limits(std::io::Cursor::new(bytes), limits).unwrap_err();
        assert!(matches!(err, OpcError::LimitExceeded(_)), "{err}");
    }

    #[test]
    fn a_package_with_too_many_entries_is_refused() {
        let bytes = package_with_zeros(16);
        let limits = ReadLimits {
            max_entries: 2,
            ..ReadLimits::default()
        };
        let err =
            OpcPackage::from_reader_with_limits(std::io::Cursor::new(bytes), limits).unwrap_err();
        assert!(matches!(err, OpcError::LimitExceeded(_)), "{err}");
    }

    #[test]
    fn a_package_within_the_limits_reads_whole() {
        let bytes = package_with_zeros(2 * 1024 * 1024);
        let pkg = OpcPackage::from_reader(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(
            pkg.get_part("/word/media/zeros.bin").map(<[u8]>::len),
            Some(2 * 1024 * 1024)
        );
    }
}
