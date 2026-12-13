/// Extract UTF-8 message text from an Apple `attributedBody` typedstream blob.
///
/// The `attributedBody` column stores an `NSArchiver` typedstream serialization of
/// `NSMutableAttributedString`. The UTF-8 text follows the first `NSString` class
/// marker, a 5-byte header (`\x01 <byte> \x84 \x01 +`), and a variable-length
/// integer encoding the byte length of the UTF-8 payload:
/// - `< 0x80`: the byte itself is the length
/// - `0x81`: next 2 bytes (little-endian)
/// - `0x82`: next 3 bytes (little-endian)
/// - `0x83`: next 4 bytes (little-endian)
pub fn extract_body_from_attributed(attributed_body: &[u8]) -> Option<String> {
    const MARKER: &[u8] = b"NSString";

    let idx = attributed_body
        .windows(MARKER.len())
        .position(|w| w == MARKER)?;

    // Skip NSString (8) + 5-byte header (\x01 <byte> \x84 \x01 +).
    let mut pos = idx.checked_add(MARKER.len())?.checked_add(5)?;
    let length_byte = *attributed_body.get(pos)?;
    pos = pos.checked_add(1)?;

    let text_length: usize = if length_byte < 0x80 {
        usize::from(length_byte)
    } else if length_byte == 0x81 {
        let end = pos.checked_add(2)?;
        let bytes = attributed_body.get(pos..end)?;
        pos = end;
        usize::from(u16::from_le_bytes([bytes[0], bytes[1]]))
    } else if length_byte == 0x82 {
        let end = pos.checked_add(3)?;
        let bytes = attributed_body.get(pos..end)?;
        pos = end;
        usize::from(bytes[0]) | (usize::from(bytes[1]) << 8) | (usize::from(bytes[2]) << 16)
    } else if length_byte == 0x83 {
        let end = pos.checked_add(4)?;
        let bytes = attributed_body.get(pos..end)?;
        pos = end;
        usize::try_from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])).ok()?
    } else {
        return None;
    };

    let end = pos.checked_add(text_length)?;
    let slice = attributed_body.get(pos..end)?;
    Some(String::from_utf8_lossy(slice).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_blob(text: &str) -> Vec<u8> {
        let encoded = text.as_bytes();
        let len = encoded.len();
        let mut out = Vec::new();
        out.extend_from_slice(b"prefix");
        out.extend_from_slice(b"NSString");
        out.extend_from_slice(&[0x01, 0x00, 0x84, 0x01, b'+']);
        if len < 0x80 {
            out.push(len as u8);
        } else if len <= 0xFFFF {
            out.push(0x81);
            out.extend_from_slice(&(len as u16).to_le_bytes());
        } else {
            out.push(0x82);
            out.push((len & 0xFF) as u8);
            out.push(((len >> 8) & 0xFF) as u8);
            out.push(((len >> 16) & 0xFF) as u8);
        }
        out.extend_from_slice(encoded);
        out.extend_from_slice(b"trailing");
        out
    }

    #[test]
    fn handles_empty_and_invalid_blobs() {
        assert_eq!(extract_body_from_attributed(b""), None);
        assert_eq!(extract_body_from_attributed(&[0, 1, 2, 3]), None);
        assert_eq!(
            extract_body_from_attributed(b"prefix data with no marker trailing"),
            None
        );
        assert_eq!(extract_body_from_attributed(b"NSString\x01\x00"), None);
        assert_eq!(
            extract_body_from_attributed(b"NSString\x01\x00\x84\x01+\x84\x01\x00"),
            None
        );
    }

    #[test]
    fn extracts_short_long_and_multibyte_messages() {
        assert_eq!(
            extract_body_from_attributed(&build_blob("Hello")),
            Some("Hello".to_string())
        );

        let long = "A".repeat(200);
        assert_eq!(extract_body_from_attributed(&build_blob(&long)), Some(long));

        let utf8 = "Meet at Café Sperl ☕️ at 18:30!";
        assert_eq!(
            extract_body_from_attributed(&build_blob(utf8)),
            Some(utf8.to_string())
        );

        let very_long = "B".repeat(70_000);
        assert_eq!(
            extract_body_from_attributed(&build_blob(&very_long)),
            Some(very_long)
        );
    }

    #[test]
    fn extracts_4byte_length_and_never_panics_on_truncated_or_random_bytes() {
        let mut blob = Vec::new();
        blob.extend_from_slice(b"NSString\x01\x00\x84\x01+\x83");
        blob.extend_from_slice(&5u32.to_le_bytes());
        blob.extend_from_slice(b"Hello");
        assert_eq!(
            extract_body_from_attributed(&blob),
            Some("Hello".to_string())
        );

        // Claimed length exceeds buffer.
        let truncated = b"NSString\x01\x00\x84\x01+\x50short";
        assert_eq!(extract_body_from_attributed(truncated), None);

        // Deterministic pseudo-random byte scan must not panic.
        let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
        let mut random = vec![0u8; 1024];
        for b in &mut random {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *b = (seed >> 33) as u8;
        }
        let _ = extract_body_from_attributed(&random);
    }
}
