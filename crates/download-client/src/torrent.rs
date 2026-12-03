//! Local identification of torrents before they are handed to a download client.
//!
//! Both supported clients identify a torrent by its `BitTorrent` v1 info-hash, so TJXY computes it
//! locally. That keeps task identity independent of client-specific add responses and lets a
//! duplicate submission be recognised without trusting the client to echo it back.

use std::fmt;

use data_encoding::BASE32_NOPAD;
use sha1::{Digest, Sha1};

use crate::DownloadClientError;

/// Upper bound for an uploaded `.torrent` file.
pub const MAX_TORRENT_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound for a magnet URI.
pub const MAX_MAGNET_URI_BYTES: usize = 8 * 1024;
const MAX_NAME_CHARS: usize = 512;
const MAX_BENCODE_DEPTH: usize = 64;

/// A `BitTorrent` v1 info-hash.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct InfoHash([u8; 20]);

impl InfoHash {
    /// Parses a 40-character hexadecimal info-hash in either case.
    ///
    /// # Errors
    ///
    /// Returns [`DownloadClientError::InvalidTorrent`] for any other input.
    pub fn from_hex(value: &str) -> Result<Self, DownloadClientError> {
        if value.len() != 40 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(DownloadClientError::InvalidTorrent);
        }
        let mut bytes = [0_u8; 20];
        for (index, chunk) in value.as_bytes().chunks_exact(2).enumerate() {
            let text =
                std::str::from_utf8(chunk).map_err(|_| DownloadClientError::InvalidTorrent)?;
            bytes[index] =
                u8::from_str_radix(text, 16).map_err(|_| DownloadClientError::InvalidTorrent)?;
        }
        Ok(Self(bytes))
    }

    /// Lowercase hexadecimal form used by both clients and by persisted task records.
    #[must_use]
    pub fn to_hex(&self) -> String {
        use fmt::Write as _;
        self.0
            .iter()
            .fold(String::with_capacity(40), |mut text, byte| {
                let _ = write!(text, "{byte:02x}");
                text
            })
    }
}

impl fmt::Debug for InfoHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "InfoHash({})", self.to_hex())
    }
}

impl fmt::Display for InfoHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_hex())
    }
}

/// What an administrator submitted. Magnet links and torrent files can carry private tracker
/// passkeys, so callers must not persist this value.
#[derive(Clone)]
pub enum TorrentSource {
    Magnet(String),
    File(Vec<u8>),
}

impl fmt::Debug for TorrentSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Magnet(_) => formatter.write_str("TorrentSource::Magnet([REDACTED])"),
            Self::File(bytes) => write!(formatter, "TorrentSource::File({} bytes)", bytes.len()),
        }
    }
}

/// A validated submission with its locally computed identity.
#[derive(Clone, Debug)]
pub struct IdentifiedTorrent {
    source: TorrentSource,
    info_hash: InfoHash,
    name: Option<String>,
    total_size: Option<u64>,
}

impl IdentifiedTorrent {
    /// Validates a submission and computes its v1 info-hash.
    ///
    /// # Errors
    ///
    /// Returns [`DownloadClientError::InvalidTorrent`] when the magnet has no v1 `btih`
    /// topic, or the file is not a bencoded dictionary with an `info` dictionary.
    pub fn identify(source: TorrentSource) -> Result<Self, DownloadClientError> {
        let (info_hash, name, total_size) = match &source {
            TorrentSource::Magnet(uri) => {
                let (hash, name) = parse_magnet(uri)?;
                (hash, name, None)
            }
            TorrentSource::File(bytes) => parse_torrent_file(bytes)?,
        };
        Ok(Self {
            source,
            info_hash,
            name,
            total_size,
        })
    }

    #[must_use]
    pub const fn source(&self) -> &TorrentSource {
        &self.source
    }

    #[must_use]
    pub const fn info_hash(&self) -> InfoHash {
        self.info_hash
    }

    /// Display name from the magnet `dn` parameter or the torrent `info.name` field.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Total payload size declared by a `.torrent` file; unknown for magnet links until the
    /// client fetches the metadata.
    #[must_use]
    pub const fn total_size(&self) -> Option<u64> {
        self.total_size
    }
}

fn parse_magnet(uri: &str) -> Result<(InfoHash, Option<String>), DownloadClientError> {
    let uri = uri.trim();
    if uri.len() > MAX_MAGNET_URI_BYTES
        || uri.chars().any(char::is_control)
        || !uri
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("magnet:?"))
    {
        return Err(DownloadClientError::InvalidTorrent);
    }
    let parsed = url::Url::parse(uri).map_err(|_| DownloadClientError::InvalidTorrent)?;
    let mut hash = None;
    let mut name = None;
    for (key, value) in parsed.query_pairs() {
        if key == "xt" {
            let Some(topic) = value
                .get(..9)
                .filter(|prefix| prefix.eq_ignore_ascii_case("urn:btih:"))
                .and(value.get(9..))
            else {
                continue;
            };
            let parsed_hash = match topic.len() {
                40 => InfoHash::from_hex(topic)?,
                32 => {
                    let decoded = BASE32_NOPAD
                        .decode(topic.to_ascii_uppercase().as_bytes())
                        .map_err(|_| DownloadClientError::InvalidTorrent)?;
                    InfoHash(
                        decoded
                            .try_into()
                            .map_err(|_| DownloadClientError::InvalidTorrent)?,
                    )
                }
                _ => return Err(DownloadClientError::InvalidTorrent),
            };
            if hash.is_some_and(|existing| existing != parsed_hash) {
                return Err(DownloadClientError::InvalidTorrent);
            }
            hash = Some(parsed_hash);
        } else if key == "dn" && name.is_none() {
            name = display_name(&value);
        }
    }
    Ok((hash.ok_or(DownloadClientError::InvalidTorrent)?, name))
}

type ParsedTorrentFile = (InfoHash, Option<String>, Option<u64>);

fn parse_torrent_file(bytes: &[u8]) -> Result<ParsedTorrentFile, DownloadClientError> {
    if bytes.is_empty() || bytes.len() > MAX_TORRENT_FILE_BYTES {
        return Err(DownloadClientError::InvalidTorrent);
    }
    let mut parser = Bencode { bytes, depth: 0 };
    let root = parser.dictionary_entries(0)?;
    if root.end != bytes.len() {
        return Err(DownloadClientError::InvalidTorrent);
    }
    let info = root
        .entries
        .iter()
        .find(|entry| entry.key == b"info")
        .ok_or(DownloadClientError::InvalidTorrent)?;
    let info_bytes = &bytes[info.value_start..info.value_end];
    if info_bytes.first() != Some(&b'd') {
        return Err(DownloadClientError::InvalidTorrent);
    }
    let info_entries = parser.dictionary_entries(info.value_start)?;
    let name = info_entries
        .entries
        .iter()
        .find(|entry| entry.key == b"name")
        .and_then(|entry| parser.string_at(entry.value_start).ok())
        .and_then(|value| std::str::from_utf8(value).ok())
        .and_then(display_name);
    let total_size = declared_size(&mut parser, &info_entries);
    let digest: [u8; 20] = Sha1::digest(info_bytes).into();
    Ok((InfoHash(digest), name, total_size))
}

/// `info.length` for single-file torrents, or the sum of `info.files[].length`.
fn declared_size(parser: &mut Bencode<'_>, info: &Dictionary<'_>) -> Option<u64> {
    let entry = |key: &[u8]| info.entries.iter().find(|entry| entry.key == key);
    if let Some(length) = entry(b"length") {
        return parser.integer_at(length.value_start);
    }
    let files = entry(b"files")?;
    let mut total = 0_u64;
    for item in parser.list_items(files.value_start)? {
        let file = parser.dictionary_entries(item).ok()?;
        let length = file.entries.iter().find(|entry| entry.key == b"length")?;
        total = total.checked_add(parser.integer_at(length.value_start)?)?;
    }
    Some(total)
}

fn display_name(value: &str) -> Option<String> {
    let cleaned = value
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_NAME_CHARS)
        .collect::<String>();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

struct Bencode<'bytes> {
    bytes: &'bytes [u8],
    depth: usize,
}

struct Entry<'bytes> {
    key: &'bytes [u8],
    value_start: usize,
    value_end: usize,
}

struct Dictionary<'bytes> {
    entries: Vec<Entry<'bytes>>,
    end: usize,
}

impl<'bytes> Bencode<'bytes> {
    fn dictionary_entries(
        &mut self,
        start: usize,
    ) -> Result<Dictionary<'bytes>, DownloadClientError> {
        if self.bytes.get(start) != Some(&b'd') {
            return Err(DownloadClientError::InvalidTorrent);
        }
        let mut position = start + 1;
        let mut entries = Vec::new();
        while self.bytes.get(position) != Some(&b'e') {
            let key = self.string_at(position)?;
            position = self.skip(position)?;
            let value_start = position;
            position = self.skip(position)?;
            entries.push(Entry {
                key,
                value_start,
                value_end: position,
            });
        }
        Ok(Dictionary {
            entries,
            end: position + 1,
        })
    }

    /// Reads a non-negative integer value.
    fn integer_at(&self, start: usize) -> Option<u64> {
        if self.bytes.get(start) != Some(&b'i') {
            return None;
        }
        let rest = self.bytes.get(start + 1..)?;
        let end = rest.iter().position(|byte| *byte == b'e')?;
        std::str::from_utf8(&rest[..end]).ok()?.parse().ok()
    }

    /// Start positions of the values in the list starting at `start`.
    fn list_items(&mut self, start: usize) -> Option<Vec<usize>> {
        if self.bytes.get(start) != Some(&b'l') {
            return None;
        }
        let mut position = start + 1;
        let mut items = Vec::new();
        while self.bytes.get(position) != Some(&b'e') {
            if position >= self.bytes.len() {
                return None;
            }
            items.push(position);
            position = self.skip(position).ok()?;
        }
        Some(items)
    }

    fn string_at(&self, start: usize) -> Result<&'bytes [u8], DownloadClientError> {
        let (begin, end) = self.string_span(start)?;
        Ok(&self.bytes[begin..end])
    }

    fn string_span(&self, start: usize) -> Result<(usize, usize), DownloadClientError> {
        let colon = self
            .bytes
            .get(start..)
            .ok_or(DownloadClientError::InvalidTorrent)?
            .iter()
            .position(|byte| *byte == b':')
            .map(|offset| start + offset)
            .ok_or(DownloadClientError::InvalidTorrent)?;
        let length_text = &self.bytes[start..colon];
        if length_text.is_empty() || !length_text.iter().all(u8::is_ascii_digit) {
            return Err(DownloadClientError::InvalidTorrent);
        }
        let length = std::str::from_utf8(length_text)
            .ok()
            .and_then(|text| text.parse::<usize>().ok())
            .ok_or(DownloadClientError::InvalidTorrent)?;
        let begin = colon + 1;
        let end = begin
            .checked_add(length)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(DownloadClientError::InvalidTorrent)?;
        Ok((begin, end))
    }

    /// Returns the position just after the value starting at `start`.
    fn skip(&mut self, start: usize) -> Result<usize, DownloadClientError> {
        match self.bytes.get(start) {
            Some(b'i') => {
                let end = self.bytes[start..]
                    .iter()
                    .position(|byte| *byte == b'e')
                    .ok_or(DownloadClientError::InvalidTorrent)?;
                Ok(start + end + 1)
            }
            Some(b'l' | b'd') => {
                self.depth += 1;
                if self.depth > MAX_BENCODE_DEPTH {
                    return Err(DownloadClientError::InvalidTorrent);
                }
                let mut position = start + 1;
                while self.bytes.get(position) != Some(&b'e') {
                    if position >= self.bytes.len() {
                        return Err(DownloadClientError::InvalidTorrent);
                    }
                    position = self.skip(position)?;
                }
                self.depth -= 1;
                Ok(position + 1)
            }
            Some(byte) if byte.is_ascii_digit() => Ok(self.string_span(start)?.1),
            _ => Err(DownloadClientError::InvalidTorrent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn torrent(info: &[u8]) -> Vec<u8> {
        let mut bytes = b"d8:announce14:http://tracker4:info".to_vec();
        bytes.extend_from_slice(info);
        bytes.push(b'e');
        bytes
    }

    #[test]
    fn torrent_file_hash_covers_exact_info_bytes() {
        let info =
            b"d6:lengthi12e4:name9:Movie.mkv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae";
        let identified = IdentifiedTorrent::identify(TorrentSource::File(torrent(info))).unwrap();
        let expected: [u8; 20] = Sha1::digest(info).into();
        assert_eq!(identified.info_hash(), InfoHash(expected));
        assert_eq!(identified.name(), Some("Movie.mkv"));
        assert_eq!(identified.total_size(), Some(12));
    }

    #[test]
    fn multi_file_torrent_size_is_the_sum_of_its_files() {
        let info = b"d5:filesld6:lengthi100e4:pathl5:a.mkveed6:lengthi23e4:pathl5:b.srteee4:name4:Show12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae";
        let identified = IdentifiedTorrent::identify(TorrentSource::File(torrent(info))).unwrap();
        assert_eq!(identified.total_size(), Some(123));
        let magnet = "magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a";
        assert_eq!(
            IdentifiedTorrent::identify(TorrentSource::Magnet(magnet.into()))
                .unwrap()
                .total_size(),
            None
        );
    }

    #[test]
    fn rejects_malformed_torrent_files() {
        for bytes in [
            b"".to_vec(),
            b"le".to_vec(),
            b"d4:infoi1ee".to_vec(),
            b"d4:info".to_vec(),
            b"d3:abc99999:xe".to_vec(),
            torrent(b"de").into_iter().chain([b'x']).collect(),
        ] {
            assert!(
                IdentifiedTorrent::identify(TorrentSource::File(bytes)).is_err(),
                "malformed torrent accepted"
            );
        }
    }

    #[test]
    fn magnet_accepts_hex_and_base32_topics() {
        let hex = "magnet:?xt=urn:btih:C12FE1C06BBA254A9DC9F519B335AA7C1367A88A&dn=Some%20Show";
        let identified = IdentifiedTorrent::identify(TorrentSource::Magnet(hex.into())).unwrap();
        assert_eq!(
            identified.info_hash().to_hex(),
            "c12fe1c06bba254a9dc9f519b335aa7c1367a88a"
        );
        assert_eq!(identified.name(), Some("Some Show"));

        let bytes = InfoHash::from_hex("c12fe1c06bba254a9dc9f519b335aa7c1367a88a")
            .unwrap()
            .0;
        let base32 = format!("magnet:?xt=urn:btih:{}", BASE32_NOPAD.encode(&bytes));
        let identified = IdentifiedTorrent::identify(TorrentSource::Magnet(base32)).unwrap();
        assert_eq!(
            identified.info_hash().to_hex(),
            "c12fe1c06bba254a9dc9f519b335aa7c1367a88a"
        );
    }

    #[test]
    fn magnet_without_v1_topic_or_with_control_characters_is_rejected() {
        for uri in [
            "https://example.test/file.torrent",
            "magnet:?dn=no-topic",
            "magnet:?xt=urn:btmh:1220abcdef",
            "magnet:?xt=urn:btih:zz2fe1c06bba254a9dc9f519b335aa7c1367a88a",
            "magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a\r\nX: y",
        ] {
            assert!(
                IdentifiedTorrent::identify(TorrentSource::Magnet(uri.into())).is_err(),
                "{uri}"
            );
        }
    }

    #[test]
    fn debug_output_never_contains_the_magnet() {
        let source = TorrentSource::Magnet("magnet:?xt=urn:btih:secretpasskey".into());
        assert!(!format!("{source:?}").contains("secret"));
    }
}
