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
    /// `http(s)://`, `mailto:` or another scheme handed to the OS.
    External(String),
    /// Empty / unusable destination.
    None,
}

/// Classify a Markdown link destination.
pub fn classify_link(url: &str, base_dir: &Path) -> LinkTarget {
    let url = url.trim();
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

    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return LinkTarget::External(url.to_owned());
    }

    // A Windows drive prefix (`C:\…`, `C:/…`) is a path, not a scheme.
    let bytes = url.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if !drive {
        if let Some(colon) = url.find(':') {
            let scheme = &url[..colon];
            let is_scheme = !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
            if is_scheme {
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
    fn external_urls_and_mailto_are_opened_by_the_os() {
        assert_eq!(
            classify("https://example.com/a?b=1#c"),
            LinkTarget::External("https://example.com/a?b=1#c".into())
        );
        assert_eq!(
            classify("HTTP://EXAMPLE.COM"),
            LinkTarget::External("HTTP://EXAMPLE.COM".into())
        );
        assert_eq!(
            classify("mailto:dev@qmdv.local"),
            LinkTarget::External("mailto:dev@qmdv.local".into())
        );
        assert_eq!(
            classify("ftp://example.com/x"),
            LinkTarget::External("ftp://example.com/x".into())
        );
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
