//! Small encoders and strict parsers. Nothing here logs its input.
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    SystemRandom::new()
        .fill(&mut b)
        .expect("the system random source is unavailable");
    b
}

/// A 256-bit bearer value in base64url without padding.
pub(crate) fn token() -> String {
    base64url(&random::<32>())
}

/// An opaque identifier that is not a credential.
pub(crate) fn id() -> String {
    hex(&random::<16>())
}

/// A uniform six-digit code.
pub(crate) fn six_digits() -> String {
    loop {
        let n = u32::from_le_bytes(random::<4>());
        if n < u32::MAX - u32::MAX % 1_000_000 {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

/// Tokens are stored and indexed only by this digest.
pub(crate) fn digest(secret: &str) -> String {
    hex(digest::digest(&digest::SHA256, secret.as_bytes()).as_ref())
}

pub(crate) fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    let computed = base64url(digest::digest(&digest::SHA256, verifier.as_bytes()).as_ref());
    same(&computed, challenge)
}

/// Comparison without an early exit on the first differing byte.
pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

pub(crate) fn hex(b: &[u8]) -> String {
    const H: &[u8] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &n in b {
        s.push(H[(n >> 4) as usize] as char);
        s.push(H[(n & 15) as usize] as char);
    }
    s
}

pub(crate) fn base64url(b: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for chunk in b.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..=chunk.len() {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

/// RFC 7636 verifier and S256 challenge alphabet.
pub(crate) fn unreserved(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// Parses `a=b&c=d` with percent and plus decoding. Duplicate keys, invalid escapes
/// and non-UTF-8 values are rejected.
pub(crate) fn form(input: &str) -> Option<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = Vec::new();
    if input.is_empty() {
        return Some(out);
    }
    for pair in input.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let (k, v) = (decode(k)?, decode(v)?);
        if k.is_empty() || out.iter().any(|(e, _)| *e == k) {
            return None;
        }
        out.push((k, v));
    }
    Some(out)
}

pub(crate) fn get<'a>(form: &'a [(String, String)], key: &str) -> Option<&'a str> {
    form.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'+' => out.push(b' '),
            b'%' => {
                let h = (bytes.next()? as char).to_digit(16)?;
                let l = (bytes.next()? as char).to_digit(16)?;
                out.push((h * 16 + l) as u8);
            }
            _ => out.push(b),
        }
    }
    String::from_utf8(out).ok()
}

pub(crate) fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A loopback redirect URI with an explicit port: `http://127.0.0.1:PORT/…` or
/// `http://localhost:PORT/…`. Returns the port.
pub(crate) fn loopback_redirect(uri: &str) -> Option<u16> {
    if uri.len() > 512
        || uri.bytes().any(|b| {
            b <= b' ' || b >= 0x7f || matches!(b, b'#' | b'\\' | b'@' | b'"' | b'<' | b'>')
        })
    {
        return None;
    }
    let rest = uri
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| uri.strip_prefix("http://localhost:"))?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (port, path) = rest.split_at(end);
    if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok().filter(|p| *p != 0)?;
    (path.is_empty() || path.starts_with('/')).then_some(port)
}

/// Characters that let one name imitate another in the operator's view: the bridge's
/// list for STDIO labels (`datastratum_mcp_bridge::deceptive`, kept equal or narrower
/// by a desktop test), plus tag characters and variation selectors.
pub fn deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// A bounded, printable label supplied by a client, with nothing that could make it
/// look like another name.
pub(crate) fn label(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()
        && t.chars().count() <= 128
        && !t.chars().any(|c| c.is_control() || deceptive(c)))
    .then(|| t.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labels_refuse_controls_and_lookalike_characters() {
        assert_eq!(label("  Codex ").as_deref(), Some("Codex"));
        for bad in [
            "Co\u{202E}dex",
            "Co\u{200B}dex",
            "\u{FEFF}Codex",
            "Codex\u{E0041}",
            "Codex\u{FE0F}",
            "Codex\u{E0100}",
            "Co\u{0007}dex",
            "",
        ] {
            assert!(label(bad).is_none(), "{bad:?}");
        }
    }
    #[test]
    fn base64url_and_pkce() {
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        // Expected value from Python's hashlib and base64.urlsafe_b64encode.
        assert!(pkce_matches(
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWXOEjXk",
            "ixTXRNjcs2t268cvWnWX5VszIOQVHn11amyq8l3uFfA"
        ));
        assert!(!pkce_matches(
            "x",
            "ixTXRNjcs2t268cvWnWX5VszIOQVHn11amyq8l3uFfA"
        ));
    }
    #[test]
    fn forms_reject_duplicates_and_bad_escapes() {
        let f = form("a=1&b=x%20y+z").unwrap();
        assert_eq!(get(&f, "b"), Some("x y z"));
        assert!(form("a=1&a=2").is_none());
        assert!(form("a=%zz").is_none());
        assert!(form("a=%ff").is_none());
    }
    #[test]
    fn redirect_uris_are_loopback_with_port() {
        assert_eq!(
            loopback_redirect("http://127.0.0.1:5000/callback/x"),
            Some(5000)
        );
        assert_eq!(loopback_redirect("http://localhost:7/"), Some(7));
        for bad in [
            "http://127.0.0.1/cb",
            "http://127.0.0.1:0/cb",
            "https://127.0.0.1:5000/cb",
            "http://127.0.0.1.evil:5000/cb",
            "http://127.0.0.1:5000@evil/cb",
            "http://127.0.0.1:5000/cb#x",
            "http://127.0.0.1:99999/cb",
            "http://[::1]:5000/cb",
            "http://127.0.0.1:5000evil/cb",
        ] {
            assert_eq!(loopback_redirect(bad), None, "{bad}");
        }
    }
    #[test]
    fn codes_are_six_digits() {
        for _ in 0..100 {
            let c = six_digits();
            assert_eq!(c.len(), 6);
            assert!(c.bytes().all(|b| b.is_ascii_digit()));
        }
    }
}
