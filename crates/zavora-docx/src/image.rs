//! Image format and size detection from file headers.

/// A raster format Word can show, recognised by the file's signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    /// Portable Network Graphics.
    Png,
    /// JPEG (JFIF or EXIF).
    Jpeg,
    /// GIF 87a or 89a.
    Gif,
    /// Windows bitmap.
    Bmp,
    /// TIFF, either byte order.
    Tiff,
}

impl ImageFormat {
    /// The format of `data`, from its leading bytes; `None` for anything else.
    ///
    /// # Example
    ///
    /// ```
    /// use zavora_docx::ImageFormat;
    ///
    /// assert_eq!(ImageFormat::detect(b"\x89PNG\r\n\x1a\n...."), Some(ImageFormat::Png));
    /// assert_eq!(ImageFormat::detect(b"not an image"), None);
    /// ```
    pub fn detect(data: &[u8]) -> Option<Self> {
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if data.starts_with(b"BM") && data.len() > 26 {
            Some(Self::Bmp)
        } else if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
            Some(Self::Tiff)
        } else {
            None
        }
    }

    /// The file extension the package part gets (`png`, `jpeg`, ...).
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
        }
    }

    /// The MIME type recorded for the part in `[Content_Types].xml`.
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Bmp => "image/bmp",
            Self::Tiff => "image/tiff",
        }
    }
}

/// The pixel width and height of a PNG, JPEG, GIF or BMP image, read from its header.
///
/// Returns `None` for other formats (TIFF included) and for a header too short or damaged to
/// read. Use it to keep a picture's aspect ratio when only one of its sides is given.
///
/// # Example
///
/// ```
/// let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
/// png.extend_from_slice(&640u32.to_be_bytes());
/// png.extend_from_slice(&400u32.to_be_bytes());
/// assert_eq!(zavora_docx::image_dimensions(&png), Some((640, 400)));
/// ```
pub fn image_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?));
    let size = match ImageFormat::detect(data)? {
        ImageFormat::Png => (
            u32::from_be_bytes(data.get(16..20)?.try_into().ok()?),
            u32::from_be_bytes(data.get(20..24)?.try_into().ok()?),
        ),
        ImageFormat::Gif => (
            u32::from(u16::from_le_bytes(data.get(6..8)?.try_into().ok()?)),
            u32::from(u16::from_le_bytes(data.get(8..10)?.try_into().ok()?)),
        ),
        ImageFormat::Bmp => (
            i32::from_le_bytes(data.get(18..22)?.try_into().ok()?).unsigned_abs(),
            i32::from_le_bytes(data.get(22..26)?.try_into().ok()?).unsigned_abs(),
        ),
        ImageFormat::Jpeg => {
            // Walk the marker segments to the first start-of-frame, which holds the size.
            let mut at = 2;
            loop {
                while *data.get(at)? != 0xFF {
                    at += 1;
                }
                let marker = *data.get(at + 1)?;
                if marker == 0xFF {
                    at += 1;
                    continue;
                }
                let is_frame =
                    matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
                if is_frame {
                    break (u32::from(be16(at + 7)?), u32::from(be16(at + 5)?));
                }
                if matches!(marker, 0xD0..=0xD9 | 0x01) {
                    at += 2;
                } else {
                    at += 2 + usize::from(be16(at + 2)?);
                }
            }
        }
        ImageFormat::Tiff => return None,
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_dimensions_come_from_the_frame_header() {
        // SOI, an APP0 segment, then SOF0 for a 300 x 600 image.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x02, 0x58, 0x01, 0x2C, 0x01]);
        assert_eq!(image_dimensions(&jpeg), Some((300, 600)));
        assert_eq!(ImageFormat::detect(&jpeg), Some(ImageFormat::Jpeg));
    }

    #[test]
    fn gif_and_truncated_inputs() {
        assert_eq!(
            image_dimensions(b"GIF89a\x2c\x01\x58\x02"),
            Some((300, 600))
        );
        assert_eq!(image_dimensions(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(image_dimensions(&[0xFF, 0xD8, 0xFF]), None);
        assert_eq!(image_dimensions(b"plain text"), None);
    }
}
