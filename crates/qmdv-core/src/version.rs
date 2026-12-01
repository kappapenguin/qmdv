//! Crate version.

/// Version of the qmdv-core crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_is_semver() {
        let parts: Vec<&str> = VERSION.split('.').collect();
        assert_eq!(parts.len(), 3, "version must be semver x.y.z");
        for p in parts {
            assert!(p.chars().all(|c| c.is_ascii_digit()));
        }
    }
}
