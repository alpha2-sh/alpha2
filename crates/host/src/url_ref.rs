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
    fn a_drive_letter_is_no_scheme() {
        assert_eq!(has_scheme(r"C:\x"), None);
        assert_eq!(has_scheme("https://a"), Some("https"));
        assert_eq!(has_scheme("b.mp4?sig=x:y"), None);
    }
}
