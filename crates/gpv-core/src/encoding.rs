//! Declared text encodings of a source (DQ06).
//!
//! The PGN standard prescribes Latin-1; UTF-8 and Windows-1252 are declared
//! per source. Decoding never replaces bytes silently: the caller learns
//! whether the decoding was lossless, and the source bytes stay the
//! reference.

/// Encoding declared for a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Encoding {
    /// ISO-8859-1, the PGN standard's encoding.
    #[default]
    Latin1,
    /// UTF-8.
    Utf8,
    /// Windows-1252.
    Cp1252,
}

/// Windows-1252 code points for bytes 0x80..=0x9F (`None` = undefined).
const CP1252_HIGH: [Option<char>; 32] = [
    Some('\u{20AC}'),
    None,
    Some('\u{201A}'),
    Some('\u{0192}'),
    Some('\u{201E}'),
    Some('\u{2026}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{02C6}'),
    Some('\u{2030}'),
    Some('\u{0160}'),
    Some('\u{2039}'),
    Some('\u{0152}'),
    None,
    Some('\u{017D}'),
    None,
    None,
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201C}'),
    Some('\u{201D}'),
    Some('\u{2022}'),
    Some('\u{2013}'),
    Some('\u{2014}'),
    Some('\u{02DC}'),
    Some('\u{2122}'),
    Some('\u{0161}'),
    Some('\u{203A}'),
    Some('\u{0153}'),
    None,
    Some('\u{017E}'),
    Some('\u{0178}'),
];

/// Result of decoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    /// Text; undecodable bytes appear as U+FFFD.
    pub text: String,
    /// True if every byte was decoded.
    pub lossless: bool,
}

impl Encoding {
    /// Name as used in profiles and reports.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Latin1 => "latin-1",
            Self::Utf8 => "utf-8",
            Self::Cp1252 => "windows-1252",
        }
    }

    /// Parses a declared encoding name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "latin-1" | "latin1" | "iso-8859-1" => Some(Self::Latin1),
            "utf-8" | "utf8" => Some(Self::Utf8),
            "windows-1252" | "cp1252" => Some(Self::Cp1252),
            _ => None,
        }
    }

    /// Decodes bytes, reporting losses.
    #[must_use]
    pub fn decode(self, bytes: &[u8]) -> Decoded {
        match self {
            Self::Utf8 => match core::str::from_utf8(bytes) {
                Ok(text) => Decoded {
                    text: text.to_owned(),
                    lossless: true,
                },
                Err(_) => Decoded {
                    text: String::from_utf8_lossy(bytes).into_owned(),
                    lossless: false,
                },
            },
            Self::Latin1 => Decoded {
                text: bytes.iter().map(|b| char::from(*b)).collect(),
                lossless: true,
            },
            Self::Cp1252 => {
                let mut lossless = true;
                let text = bytes
                    .iter()
                    .map(|&b| match b {
                        0x80..=0x9F => CP1252_HIGH
                            .get(usize::from(b & 0x1F))
                            .copied()
                            .flatten()
                            .unwrap_or_else(|| {
                                lossless = false;
                                '\u{FFFD}'
                            }),
                        _ => char::from(b),
                    })
                    .collect();
                Decoded { text, lossless }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_each_encoding() {
        assert_eq!(Encoding::Latin1.decode(b"Caf\xe9").text, "Café");
        assert_eq!(Encoding::Utf8.decode("Café".as_bytes()).text, "Café");
        let bad = Encoding::Utf8.decode(b"Caf\xe9");
        assert!(!bad.lossless);
        assert_eq!(Encoding::Cp1252.decode(b"\x80 \x9c").text, "€ œ");
        assert!(!Encoding::Cp1252.decode(b"\x81").lossless);
    }

    #[test]
    fn names_round_trip() {
        for e in [Encoding::Latin1, Encoding::Utf8, Encoding::Cp1252] {
            assert_eq!(Encoding::from_name(e.name()), Some(e));
        }
        assert_eq!(Encoding::from_name("ebcdic"), None);
    }
}
