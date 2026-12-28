/// `url` as a message shows it: scheme, host, port and path, without user info, query or
/// fragment, which may carry credentials (a signed URL's signature). Only the scheme is shown when
/// what follows the user info is no host with a port, as after a password with an unescaped `/`.
/// A path is shown whole.
#[must_use]
pub fn shown_url(url: &str) -> String {
    if !has_scheme(url) {
        return url.to_owned();
    }
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if !is_host_with_port(host) {
        return format!("{scheme}://...");
    }
    format!("{scheme}://{host}{path}")
}

fn has_scheme(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        let is_drive_letter = scheme.len() == 1;
        !is_drive_letter
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
    })
}

fn is_host_with_port(host: &str) -> bool {
    let after_address = if host.starts_with('[') {
        host.split_once(']').map(|(_, after)| after)
    } else {
        host.find(':').map_or(Some(""), |at| host.get(at..))
    };
    after_address.is_some_and(|after| {
        after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|port| port.is_empty() || is_port(port))
    })
}

fn is_port(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit()) && text.parse::<u16>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shown_url_has_no_user_info_query_or_fragment() {
        for (url, shown) in [
            (
                "https://user:secret@cdn.example.com:8443/p/manifest.json?token=abc#part",
                "https://cdn.example.com:8443/p/manifest.json",
            ),
            (
                "https://example.com/m.json?X-Amz-Signature=abc",
                "https://example.com/m.json",
            ),
            ("https://token@example.com", "https://example.com"),
            ("https://ci:pw@[::1]:8443/m", "https://[::1]:8443/m"),
            ("https://[::1]/m", "https://[::1]/m"),
            (
                "https://example.com/a@b.wasm",
                "https://example.com/a@b.wasm",
            ),
            (
                "file:///tmp/a%20b/manifest.json#x",
                "file:///tmp/a%20b/manifest.json",
            ),
            ("ftp://user:pw@example.com/m", "ftp://example.com/m"),
        ] {
            assert_eq!(shown_url(url), shown, "{url}");
        }
    }

    #[test]
    fn a_url_whose_host_does_not_parse_shows_its_scheme_only() {
        for url in [
            "https://ci:pass/secret@example.com/m",
            "https://ci:99999/secret@example.com/m",
            "https://ci:+1/secret@example.com/m",
            "https://[secret/m",
            "https://ci:pw@example.com:secret/m",
        ] {
            assert_eq!(shown_url(url), "https://...", "{url}");
        }
    }

    #[test]
    fn a_path_is_shown_whole() {
        for path in [
            "/plugins/p?/manifest.json",
            r"C:\plugins\manifest.json",
            "C:/plugins/m?.json",
            "/srv/take:1.mov",
            "/srv/a://b?c",
            "x/a.wasm",
        ] {
            assert_eq!(shown_url(path), path);
        }
    }
}
