//! Images that go with a prompt.

use std::path::Path;

/// The image types every agent that takes images reads: extension and media type.
pub const TYPES: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
];

/// The media type of an image file, by its extension.
pub fn media_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    TYPES.iter().find(|(e, _)| *e == ext).map(|(_, media)| *media)
}

/// Whether the bytes are what the extension says, so that a renamed file fails at submission and
/// not at the model.
pub fn matches_content(path: &Path, head: &[u8]) -> bool {
    match media_type(path) {
        Some("image/png") => head.starts_with(b"\x89PNG\r\n\x1a\n"),
        Some("image/jpeg") => head.starts_with(&[0xff, 0xd8, 0xff]),
        Some("image/gif") => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        Some("image/webp") => head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP",
        _ => false,
    }
}

/// Reads an image for a protocol that carries it in the message: its media type and its bytes in
/// base64.
pub fn encoded(path: &Path) -> Result<(&'static str, String), String> {
    let media = media_type(path).ok_or_else(|| format!("{}: not an image type Hufu knows", path.display()))?;
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((media, base64(&bytes)))
}

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (chunk.get(1).copied().unwrap_or(0) as u32) << 8
            | chunk.get(2).copied().unwrap_or(0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(SET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        for (plain, encoded) in
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("foobar", "Zm9vYmFy")]
        {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn an_image_is_known_by_name_and_content() {
        assert_eq!(media_type(Path::new("a/B.JPG")), Some("image/jpeg"));
        assert_eq!(media_type(Path::new("a.svg")), None);
        assert!(matches_content(Path::new("a.png"), b"\x89PNG\r\n\x1a\nrest"));
        assert!(!matches_content(Path::new("a.png"), b"<svg>"));
        assert!(matches_content(Path::new("a.webp"), b"RIFF\0\0\0\0WEBPVP8 "));
    }
}
