//! Link target classification and resolution.
//!
//! Markdown links can point at an in-document anchor, a file relative to the
//! document, or an external URL. The classification is pure (no I/O) so the
//! click handling in `qmdv-app` can be regression-tested.

use std::path::{Component, Path, PathBuf};

/// What a Markdown link points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// In-document `#anchor` (fragment without the leading `#`).
    Anchor(String),
    /// A file path, resolved against the document directory when relative.
    File(PathBuf),
    /// External URI with an RFC 3986 scheme (e.g. `http://`, `https://`,
    /// `mailto:`, `file://`, `vscode://`, `obsidian://`, `tel:`) handed to
    /// the OS. Dangerous script / inline-execution schemes (`javascript`,
    /// `vbscript`, `data`, `blob`, `about`, `srcdoc`) are rejected as
    /// [`LinkTarget::None`].
    External(String),
    /// Empty / unusable destination, or an unsafe scheme.
    None,
}

/// Schemes explicitly rejected because they execute scripts or synthesize
/// inline content rather than addressing an external resource or app.
const BLOCKED_SCHEMES: &[&str] = &["javascript", "vbscript", "data", "blob", "about", "srcdoc"];

/// Whether `scheme` matches RFC 3986 syntax (`[A-Za-z][A-Za-z0-9+.-]*`).
fn is_valid_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Whether `path` starts with two slash-like characters (`//`, `\\`, `\/`,
/// `/\`), which covers protocol-relative URLs, UNC paths, mixed-slash variants,
/// and Windows device paths (`\\?\`, `\\.\`).
fn is_network_or_device_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && matches!(bytes[0], b'/' | b'\\') && matches!(bytes[1], b'/' | b'\\')
}

/// Classify a Markdown link destination.
pub fn classify_link(url: &str, base_dir: &Path) -> LinkTarget {
    // Reject any URL containing control characters (`\0`..=`\x1f`, `\x7f`..=`\x9f`)
    // so smuggled characters like `"\u{0}javascript:…"` or `"java\tscript:…"`
    // cannot slip through scheme or path checks.
    if url.chars().any(char::is_control) {
        return LinkTarget::None;
    }
    let url = url.trim_start_matches(char::is_whitespace);
    if url.is_empty() {
        return LinkTarget::None;
    }
    if let Some(fragment) = url.strip_prefix('#') {
        let fragment = percent_decode(fragment);
        return if fragment.is_empty() {
            LinkTarget::None
        } else {
            LinkTarget::Anchor(fragment)
        };
    }

    // Protocol-relative (`//host/share`), UNC (`\\server\share`), mixed-slash
    // variants (`\/`, `/\`), and Windows device paths (`\\?\`, `\\.\`) would
    // hit the network (SMB) or device namespace when metadata is probed.
    if is_network_or_device_path(url) {
        return LinkTarget::None;
    }

    // A Windows drive prefix (`C:\…`, `C:/…`) is a path, not a scheme.
    let bytes = url.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if !drive {
        if let Some(colon) = url.find(':') {
            let scheme = &url[..colon];
            if !scheme.contains(['/', '\\', '?', '#']) {
                if !is_valid_scheme(scheme) {
                    return LinkTarget::None;
                }
                let lower_scheme = scheme.to_ascii_lowercase();
                if BLOCKED_SCHEMES.contains(&lower_scheme.as_str()) {
                    return LinkTarget::None;
                }
                return LinkTarget::External(url.to_owned());
            }
        }
    }

    // Drop any query string / fragment before touching the filesystem.
    let path_part = url.split(['#', '?']).next().unwrap_or("");
    let decoded = percent_decode(path_part);
    if decoded.is_empty() {
        return LinkTarget::None;
    }
    // Re-check after percent decoding so encoded UNC/device/protocol-relative
    // paths (e.g. `%5C%5Cevil%5Cshare%5Ca.png`, `%2F%2Fevil`, `%5C%5C%3F%5C`)
    // cannot slip through to filesystem metadata probes.
    if is_network_or_device_path(&decoded) || is_network_or_device_path(decoded.trim_start()) {
        return LinkTarget::None;
    }
    let path = Path::new(&decoded);
    if path.is_absolute() {
        LinkTarget::File(normalize(path))
    } else {
        LinkTarget::File(join_normalized(base_dir, path))
    }
}

/// Join `rel` onto `base`, collapsing `.`/`..` components without I/O.
fn join_normalized(base: &Path, rel: &Path) -> PathBuf {
    let mut out = base.to_path_buf();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Decode `%XX` escapes (UTF-8 aware). Invalid escapes are kept verbatim.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(url: &str) -> LinkTarget {
        classify_link(url, Path::new("docs"))
    }

    #[test]
    fn anchors_are_in_document_links() {
        assert_eq!(classify("#section"), LinkTarget::Anchor("section".into()));
        // GitHub anchors are often percent-encoded in Markdown.
        assert_eq!(
            classify("#%E6%97%A5%E6%9C%AC"),
            LinkTarget::Anchor("日本".into())
        );
        assert_eq!(classify("#"), LinkTarget::None);
    }

    #[test]
    fn external_urls_and_custom_schemes_are_opened_by_the_os() {
        for url in [
            "https://example.com/a?b=1#c",
            "HTTP://EXAMPLE.COM",
            "mailto:dev@qmdv.local",
            "file:///C:/docs/a.md",
            "vscode://file/C:/docs/a.md:10:5",
            "obsidian://open?vault=notes&file=a",
            "slack://channel?team=T1&id=C1",
            "tel:+81-3-1234-5678",
            "steam://rungameid/123",
            "notion://www.notion.so/abc",
            "ftp://example.com/x",
            "custom+app.v1-beta://open",
        ] {
            assert_eq!(classify(url), LinkTarget::External(url.into()), "{url:?}");
        }
        assert_eq!(
            classify("   https://example.com/x"),
            LinkTarget::External("https://example.com/x".into())
        );
    }

    #[test]
    fn dangerous_schemes_control_chars_and_network_paths_are_rejected() {
        for url in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "vbscript:msgbox(1)",
            "VBSCRIPT:msgbox(1)",
            "data:text/html,<script>x</script>",
            "DATA:text/plain,hi",
            "blob:https://example.com/uuid",
            "about:blank",
            "srcdoc:<script>x</script>",
            "SRCDOC:hi",
            "\u{0000}javascript:alert(1)",
            "  \u{0001}https://example.com/x",
            "java\tscript:alert(1)",
            "https://example.com/\nfoo",
            "https://example.com/\x7ffoo",
            "bad scheme:open",
            "123scheme:open",
            ":empty-scheme",
        ] {
            assert_eq!(classify(url), LinkTarget::None, "{url:?}");
        }
        for url in [
            "//evil/share/x.png",
            "//example.com/a.md",
            r"\\server\share\x.png",
            r"\/evil/share/x.png",
            r"/\evil\share\x.png",
            r"\\?\C:\Windows\win.ini",
            r"\\.\pipe\secret",
            "%5C%5Cevil%5Cshare%5Ca.png",
            "%5c%5cevil%5cshare%5ca.png",
            "%2F%2Fevil/share/a.png",
            "%5C/evil/share/a.png",
            "/%5Cevil/share/a.png",
            "%5C%5C%3F%5CC%3A%5CWindows%5Cwin.ini",
            "%5C%5C.%5Cpipe%5Csecret",
            "%20%5C%5Cevil%5Cshare%5Ca.png",
        ] {
            assert_eq!(classify(url), LinkTarget::None, "{url:?}");
        }
    }

    #[test]
    fn relative_paths_resolve_against_the_document_directory() {
        assert_eq!(
            classify("sample2.md"),
            LinkTarget::File(PathBuf::from("docs/sample2.md"))
        );
        assert_eq!(
            classify("./sub/a.md#part"),
            LinkTarget::File(PathBuf::from("docs/sub/a.md"))
        );
        assert_eq!(
            classify("../other/b.md"),
            LinkTarget::File(PathBuf::from("other/b.md"))
        );
        assert_eq!(
            classify("with%20space.md"),
            LinkTarget::File(PathBuf::from("docs/with space.md"))
        );
    }

    #[test]
    fn absolute_and_windows_paths_stay_absolute() {
        assert_eq!(
            classify(r"C:\notes\a.md"),
            LinkTarget::File(PathBuf::from(r"C:\notes\a.md"))
        );
        assert_eq!(
            classify("/tmp/a.md"),
            LinkTarget::File(PathBuf::from("/tmp/a.md"))
        );
    }

    #[test]
    fn empty_destinations_are_ignored() {
        assert_eq!(classify(""), LinkTarget::None);
        assert_eq!(classify("   "), LinkTarget::None);
        assert_eq!(classify("#frag?x"), LinkTarget::Anchor("frag?x".into()));
    }
}
