//! URL references resolved against the URL of the document or response that names them.

/// The scheme of `url`. A one-letter prefix is a Windows drive letter, not a scheme.
pub(crate) fn has_scheme(url: &str) -> Option<&str> {
    let (scheme, _) = url.split_once(':')?;
    let valid = scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some(scheme)
}

pub(crate) fn location(header: &[u8]) -> Result<String, &'static str> {
    let (authority, rest) = header.split_at(authority_end(header));
    if !authority.iter().copied().all(stands_in_a_url) {
        return Err("whose Location names a host with characters no URL allows");
    }
    Ok(authority
        .iter()
        .chain(rest)
        .fold(String::with_capacity(header.len()), |mut url, &byte| {
            if stands_in_a_url(byte) {
                url.push(char::from(byte));
            } else {
                use std::fmt::Write as _;
                let _ = write!(url, "%{byte:02X}");
            }
            url
        }))
}

fn authority_end(reference: &[u8]) -> usize {
    let scheme_end = reference
        .iter()
        .position(|&byte| byte == b':')
        .map_or(0, |at| at + 1);
    let has_scheme =
        std::str::from_utf8(&reference[..scheme_end]).is_ok_and(|text| has_scheme(text).is_some());
    let start = if has_scheme { scheme_end } else { 0 };
    let Some(authority) = reference[start..].strip_prefix(b"//") else {
        return start;
    };
    let length = authority
        .iter()
        .position(|byte| b"/?#".contains(byte))
        .unwrap_or(authority.len());
    start + 2 + length
}

const fn stands_in_a_url(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b':'
                | b'/'
                | b'?'
                | b'#'
                | b'['
                | b']'
                | b'@'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b'%'
        )
}

/// `reference` resolved against `base`, a URL with an authority (RFC 3986 section 5.2.2).
pub(crate) fn resolve(base: &str, reference: &str) -> String {
    if has_scheme(reference).is_some() {
        return reference.to_owned();
    }
    if reference.starts_with("//") {
        let scheme = base.find("://").map_or("", |at| &base[..=at]);
        return format!("{scheme}{reference}");
    }
    let after_scheme = base.find("://").map_or(0, |at| at + 3);
    let path_start = base[after_scheme..]
        .find(['/', '?', '#'])
        .map_or(base.len(), |at| after_scheme + at);
    let origin = &base[..path_start];
    let base_rest = base[path_start..].split('#').next().unwrap_or("");
    let (base_path, base_query) = split_at_char(base_rest, '?');
    let (reference, fragment) = split_at_char(reference, '#');
    let (reference_path, reference_query) = split_at_char(reference, '?');
    if reference_path.is_empty() {
        let query = if reference.contains('?') {
            reference_query
        } else {
            base_query
        };
        return format!("{origin}{base_path}{query}{fragment}");
    }
    let merged = if reference_path.starts_with('/') {
        reference_path.to_owned()
    } else {
        let directory = base_path.rfind('/').map_or("/", |at| &base_path[..=at]);
        format!("{directory}{reference_path}")
    };
    format!(
        "{origin}{}{reference_query}{fragment}",
        remove_dot_segments(&merged)
    )
}

fn split_at_char(text: &str, separator: char) -> (&str, &str) {
    text.find(separator)
        .map_or((text, ""), |at| text.split_at(at))
}

fn remove_dot_segments(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    let ends_in_directory = path.ends_with("/.") || path.ends_with("/..") || path.ends_with('/');
    for segment in path.split('/').skip(1) {
        match segment {
            "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    let mut path = format!("/{}", segments.join("/"));
    if ends_in_directory && !path.ends_with('/') {
        path.push('/');
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redirect_target_resolves_against_the_url_that_answered() {
        let from = "https://a.example/media/take.mp4?sig=1";
        assert_eq!(resolve(from, "https://b.example/x"), "https://b.example/x");
        assert_eq!(resolve(from, "//b.example/x"), "https://b.example/x");
        assert_eq!(resolve(from, "/x?y"), "https://a.example/x?y");
        assert_eq!(
            resolve(from, "other.mp4"),
            "https://a.example/media/other.mp4"
        );
    }

    #[test]
    fn a_relative_redirect_with_a_colon_after_its_path_resolves_against_the_url() {
        let from = "https://cdn.example/v/a.mp4";
        assert_eq!(
            [
                resolve(from, "b.mp4?sig=x:y"),
                resolve(from, "b.mp4?range=0:100"),
            ],
            [
                "https://cdn.example/v/b.mp4?sig=x:y",
                "https://cdn.example/v/b.mp4?range=0:100",
            ]
        );
    }

    #[test]
    fn a_query_or_empty_reference_keeps_the_base_path() {
        let from = "https://cdn.example/v/a.mp4";
        assert_eq!(resolve(from, "?x"), "https://cdn.example/v/a.mp4?x");
        assert_eq!(resolve(from, "?t=1:2"), "https://cdn.example/v/a.mp4?t=1:2");
        assert_eq!(resolve(from, "../b.mp4"), "https://cdn.example/b.mp4");
        assert_eq!(
            resolve("https://cdn.example/v/a.mp4?k=1#f", ""),
            "https://cdn.example/v/a.mp4?k=1"
        );
        assert_eq!(
            resolve("https://cdn.example/v/a.mp4?k=1", "#g"),
            "https://cdn.example/v/a.mp4?k=1#g"
        );
    }

    #[test]
    fn a_base_with_only_an_authority_and_a_query_keeps_its_query_out_of_the_authority() {
        let from = "https://cdn.example?k=1";
        assert_eq!(resolve(from, "b.mp4"), "https://cdn.example/b.mp4");
        assert_eq!(resolve(from, "?x"), "https://cdn.example?x");
        assert_eq!(resolve(from, ""), "https://cdn.example?k=1");
        assert_eq!(
            resolve("https://cdn.example?next=https://x/y", "b.mp4"),
            "https://cdn.example/b.mp4"
        );
    }

    #[test]
    fn relative_urls_resolve_against_the_manifest() {
        let base = "https://example.com/plugins/silence/manifest.json?v=1";
        assert_eq!(
            resolve(base, "silence.wasm"),
            "https://example.com/plugins/silence/silence.wasm"
        );
        assert_eq!(
            resolve(base, "x86_64/lib.so"),
            "https://example.com/plugins/silence/x86_64/lib.so"
        );
        assert_eq!(
            resolve(base, "../models/vad.onnx"),
            "https://example.com/plugins/models/vad.onnx"
        );
        assert_eq!(
            resolve(base, "/root.wasm?x#y"),
            "https://example.com/root.wasm?x#y"
        );
        assert_eq!(
            resolve("https://example.com", "a.wasm"),
            "https://example.com/a.wasm"
        );
        assert_eq!(
            resolve(base, "./a/../b/./c.wasm"),
            "https://example.com/plugins/silence/b/c.wasm"
        );
    }

    #[test]
    fn a_location_is_escaped_after_its_authority_and_nowhere_twice() {
        let escaped = |header: &str| location(header.as_bytes()).expect("a target");
        for same in [
            "https://a.example:8443/b/c.mp4?sig=%2B%20x:y&n=[1]#f",
            "//b.example/x",
            "../b.mp4?k=1",
            "?k",
            "",
        ] {
            assert_eq!(escaped(same), same);
        }
        assert_eq!(
            escaped("https://a.example/a b\u{e9}?q=\u{e9}|\"#\u{e9}"),
            "https://a.example/a%20b%C3%A9?q=%C3%A9%7C%22#%C3%A9"
        );
        assert_eq!(escaped("caf\u{e9}/b c:d.mp4"), "caf%C3%A9/b%20c:d.mp4");
        assert_eq!(location(b"/\xff"), Ok("/%FF".to_owned()));
        for refused in [
            "https://\u{e9}.example/x",
            "//a b.example/x",
            "https://a\\b",
        ] {
            assert!(location(refused.as_bytes()).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_drive_letter_is_no_scheme() {
        assert_eq!(has_scheme(r"C:\x"), None);
        assert_eq!(has_scheme("https://a"), Some("https"));
        assert_eq!(has_scheme("b.mp4?sig=x:y"), None);
    }
}
