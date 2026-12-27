//! Release versions: `X.Y.Z` with plain decimal numbers, and tags `vX.Y.Z`.

/// A release's version, compared number by number (0.2.10 is newer than 0.2.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Version([u32; 3]);

impl Version {
    /// This build's version (Cargo.toml's).
    pub(crate) fn this() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml's version is X.Y.Z")
    }

    /// `X.Y.Z`: three numbers of ASCII digits, no sign, no leading zero but `0` itself,
    /// each fitting a u32; anything else is `None`.
    pub(crate) fn parse(s: &str) -> Option<Version> {
        let mut parts = s.split('.');
        let mut out = [0; 3];
        for n in &mut out {
            let p = parts.next()?;
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0')) {
                return None;
            }
            *n = p.parse().ok()?;
        }
        parts.next().is_none().then_some(Version(out))
    }

    /// A release tag: exactly `v` and [`Version::parse`]'s `X.Y.Z`.
    pub(crate) fn from_tag(tag: &str) -> Option<Version> {
        tag.strip_prefix('v').and_then(Version::parse)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [x, y, z] = self.0;
        write!(f, "{x}.{y}.{z}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parses_only_x_y_z_and_compares_as_numbers() {
        let tag = |t: &str| Version::from_tag(t).unwrap_or_else(|| panic!("{t}"));
        assert!(tag("v0.2.10") > tag("v0.2.9"));
        assert!(tag("v1.0.0") > tag("v0.99.99"));
        assert_eq!(tag("v0.1.7"), Version([0, 1, 7]));
        assert_eq!(tag("v10.0.4294967295").to_string(), "10.0.4294967295");
        assert_eq!(Version::parse("0.1.7"), Some(Version([0, 1, 7])));
        for bad in [
            "0.1.7", "v0.1", "v0.1.7.1", "v0.1.7-beta", "v01.2.3", "v+1.2.3", "v4294967296.0.0", "v", "V0.1.7", "", "v1..2", "v1.2.",
            " v1.2.3", "v1.2.3 ", "v-1.2.3", "v1.2.3\n", "v\u{0663}.2.3",
        ] {
            assert_eq!(Version::from_tag(bad), None, "{bad:?}");
        }
        assert_eq!(Version::this().to_string(), env!("CARGO_PKG_VERSION"));
    }
}
