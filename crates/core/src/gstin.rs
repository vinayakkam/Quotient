//! GSTIN (GST identification number) checks.
//!
//! 15 characters: 2-digit state code, the holder's 10-character PAN, entity number
//! (1-9 or A-Z), the letter `Z`, and a check character over the first 14 (mod 36,
//! weights alternating 1 and 2).

const CHARS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Upper-case, spaces removed. Returns `None` unless the result is a valid GSTIN.
pub fn normalize(input: &str) -> Option<String> {
    let g: String = input
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    valid(&g).then_some(g)
}

/// True for a well-formed GSTIN with a correct check character (exact, upper-case).
pub fn valid(g: &str) -> bool {
    let b = g.as_bytes();
    if b.len() != 15 {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    let letters = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_uppercase);
    let state: u32 = g[..2].parse().unwrap_or(0);
    // 01-38 are states and union territories; 97 = other territory, 99 = centre jurisdiction.
    if !(digits(0..2) && ((1..=38).contains(&state) || state == 97 || state == 99)) {
        return false;
    }
    if !(letters(2..7) && digits(7..11) && letters(11..12)) {
        return false;
    }
    if !(b[12].is_ascii_uppercase() || (b'1'..=b'9').contains(&b[12])) || b[13] != b'Z' {
        return false;
    }
    check_char(&b[..14]) == Some(b[14])
}

/// The check character for the first 14 characters.
fn check_char(first14: &[u8]) -> Option<u8> {
    let mut sum = 0u32;
    for (i, c) in first14.iter().enumerate() {
        let value = CHARS.iter().position(|x| x == c)? as u32;
        let product = value * if i % 2 == 0 { 1 } else { 2 };
        sum += product / 36 + product % 36;
    }
    Some(CHARS[((36 - sum % 36) % 36) as usize])
}

/// Two-digit state code (place of supply), e.g. `27` for Maharashtra.
pub fn state_code(g: &str) -> Option<&str> {
    valid(g).then(|| &g[..2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_real_format_and_checksum() {
        assert!(valid("27AAPFU0939F1ZV"));
        assert!(valid("29AAGCB7383J1Z4"));
        assert_eq!(
            normalize(" 27aapfu0939f1zv ").as_deref(),
            Some("27AAPFU0939F1ZV")
        );
        assert_eq!(state_code("27AAPFU0939F1ZV"), Some("27"));
    }

    #[test]
    fn rejects_bad_ones() {
        for bad in [
            "",
            "27AAPFU0939F1Z",  // short
            "27AAPFU0939F1ZW", // wrong check character
            "00AAPFU0939F1ZV", // no such state
            "27AAPF10939F1ZV", // PAN letters
            "27AAPFU0939F1XV", // 14th must be Z
            "27AAPFU0939F0ZV", // entity 0
        ] {
            assert!(!valid(bad), "{bad}");
        }
        assert_eq!(normalize("not a gstin"), None);
    }
}
