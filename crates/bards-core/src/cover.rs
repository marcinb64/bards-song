//! Cover images shown for playlists.

use std::fmt;
use std::str::FromStr;

/// Image formats every browser can display. The format is detected from the
/// bytes, never taken from a client's say-so, and SVG is deliberately not
/// supported: it can carry scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageFormat {
    pub const ALL: [Self; 4] = [Self::Png, Self::Jpeg, Self::Gif, Self::Webp];

    /// Detects the format from the file's leading "magic" bytes.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some(Self::Png),
            [0xFF, 0xD8, 0xFF, ..] => Some(Self::Jpeg),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(Self::Gif),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            _ => None,
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.extension() == extension)
    }
}

/// Identifies a cover by its content, so identical images share one id
/// and a changed image always gets a new one (useful for caching).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CoverId(u64);

impl fmt::Display for CoverId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl FromStr for CoverId {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        u64::from_str_radix(s, 16).map(Self)
    }
}

/// A reference to a stored cover image, as kept on a playlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cover {
    id: CoverId,
    format: ImageFormat,
}

impl Cover {
    /// Rehydrates a reference, e.g. from storage.
    pub fn new(id: CoverId, format: ImageFormat) -> Self {
        Self { id, format }
    }

    pub fn id(self) -> CoverId {
        self.id
    }

    pub fn format(self) -> ImageFormat {
        self.format
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidCover {
    #[error("the cover image is larger than {} MiB", CoverImage::MAX_BYTES / (1024 * 1024))]
    TooLarge,
    #[error("the cover must be a PNG, JPEG, GIF or WebP image")]
    UnsupportedFormat,
}

/// The bytes of a cover image in a supported format, within the size limit.
#[derive(Clone, PartialEq, Eq)]
pub struct CoverImage {
    cover: Cover,
    bytes: Vec<u8>,
}

impl fmt::Debug for CoverImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoverImage")
            .field("cover", &self.cover)
            .field("len", &self.bytes.len())
            .finish()
    }
}

impl CoverImage {
    pub const MAX_BYTES: usize = 10 * 1024 * 1024;

    /// Validates uploaded bytes.
    ///
    /// # Errors
    /// [`InvalidCover`] if the image is too large or not in a supported format.
    pub fn new(bytes: Vec<u8>) -> Result<Self, InvalidCover> {
        if bytes.len() > Self::MAX_BYTES {
            return Err(InvalidCover::TooLarge);
        }
        let format = ImageFormat::sniff(&bytes).ok_or(InvalidCover::UnsupportedFormat)?;
        let id = CoverId(crate::hash::fnv1a(&bytes));
        Ok(Self {
            cover: Cover { id, format },
            bytes,
        })
    }

    /// Pairs stored bytes with the reference they were saved under.
    pub(crate) fn stored(cover: Cover, bytes: Vec<u8>) -> Self {
        Self { cover, bytes }
    }

    pub fn cover(&self) -> Cover {
        self.cover
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    #[test]
    fn detects_formats_from_content() {
        let cases: [(&[u8], Option<ImageFormat>); 6] = [
            (PNG, Some(ImageFormat::Png)),
            (b"\xFF\xD8\xFF\xE0", Some(ImageFormat::Jpeg)),
            (b"GIF89a", Some(ImageFormat::Gif)),
            (b"RIFF\0\0\0\0WEBPVP8 ", Some(ImageFormat::Webp)),
            (b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>", None),
            (b"", None),
        ];
        for (bytes, expected) in cases {
            assert_eq!(ImageFormat::sniff(bytes), expected, "{bytes:?}");
        }
    }

    #[test]
    fn extensions_round_trip() {
        for format in ImageFormat::ALL {
            assert_eq!(
                ImageFormat::from_extension(format.extension()),
                Some(format)
            );
        }
    }

    #[test]
    fn validates_images_and_ids_them_by_content() {
        let image = CoverImage::new(PNG.to_vec()).unwrap();
        assert_eq!(image.cover().format(), ImageFormat::Png);
        assert_eq!(
            CoverImage::new(PNG.to_vec()).unwrap().cover(),
            image.cover()
        );
        let other = CoverImage::new([PNG, b"!"].concat()).unwrap();
        assert_ne!(other.cover().id(), image.cover().id());

        assert_eq!(
            CoverImage::new(b"plain text".to_vec()),
            Err(InvalidCover::UnsupportedFormat)
        );
        let huge = [PNG, &vec![0; CoverImage::MAX_BYTES]].concat();
        assert_eq!(CoverImage::new(huge), Err(InvalidCover::TooLarge));
    }

    #[test]
    fn ids_round_trip_through_text() {
        let id = CoverImage::new(PNG.to_vec()).unwrap().cover().id();
        assert_eq!(id.to_string().parse::<CoverId>().unwrap(), id);
    }
}
