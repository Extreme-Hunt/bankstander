//! The release's signed list of files (`bankstander-<v>-update.txt`, made by
//! `scripts/sign-update.sh`): line 1 the base64 Ed25519 signature of the bytes after the
//! first `\n`, the rest `{"version":…,"files":[{"name","size","sha256"},…]}`. Nothing in it
//! is read before the signature checks against the key built in.

use super::version::Version;

/// The public key update lists must be signed with: raw 32 bytes (`scripts/update-key.sh`).
pub(crate) const KEY: &[u8; 32] = include_bytes!("../../assets/keys/update-ed25519.pub");
/// The most a list may be (one is a few hundred bytes).
pub(crate) const MAX_LIST: u64 = 64 << 10;
/// The most a listed file may be (the packages are tens of MiB).
pub(crate) const MAX_FILE: u64 = 300 << 20;

/// One file of a release, as signed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct Entry {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// A release's files, as signed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct List {
    pub version: String,
    pub files: Vec<Entry>,
}

/// Why a list, or a file in it, is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ListError {
    /// Not signed with the key, or not signed right (or, signed, not a list).
    NotSigned,
    /// Signed for another version than the one asked for.
    OtherVersion,
    /// The version asked for isn't newer than this build.
    NotNewer,
    /// The file isn't in the list.
    NoFile,
    /// The list, or the file's signed size, is larger than allowed.
    TooBig,
}

/// The list in `signed` if `key` signed it; nothing is parsed before the signature checks.
pub(crate) fn read_list(key: &[u8; 32], signed: &[u8]) -> Result<List, ListError> {
    use base64::Engine;
    if signed.len() as u64 > MAX_LIST {
        return Err(ListError::TooBig);
    }
    let at = signed.iter().position(|&b| b == b'\n').ok_or(ListError::NotSigned)?;
    let (sig_line, list) = (&signed[..at], &signed[at + 1..]);
    // Strict base64 (padded, no spaces, no '\r'): an Ed25519 signature is 64 bytes.
    let sig = base64::engine::general_purpose::STANDARD.decode(sig_line).map_err(|_| ListError::NotSigned)?;
    if sig.len() != 64 {
        return Err(ListError::NotSigned);
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(list, &sig).map_err(|_| ListError::NotSigned)?;
    // Signed with the key but not a list: never made by sign-update.sh, so not signed right.
    serde_json::from_slice(list).map_err(|_| ListError::NotSigned)
}

/// Its entry for `name`, if the list is for `want`, `want` is newer than `this`, and the size is within MAX_FILE.
pub(crate) fn entry_for<'l>(list: &'l List, want: Version, this: Version, name: &str) -> Result<&'l Entry, ListError> {
    if Version::parse(&list.version) != Some(want) {
        return Err(ListError::OtherVersion);
    }
    if want <= this {
        return Err(ListError::NotNewer);
    }
    let entry = list.files.iter().find(|e| e.name == name).ok_or(ListError::NoFile)?;
    if entry.size > MAX_FILE {
        return Err(ListError::TooBig);
    }
    Ok(entry)
}

/// The list's file name in release `v`: "bankstander-<v>-update.txt".
pub(crate) fn list_name(v: Version) -> String {
    format!("bankstander-{v}-update.txt")
}

/// The SHA-256 of `bytes` in lowercase hex, as the list has it.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().fold(String::with_capacity(64), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    const PUB: &[u8; 32] = include_bytes!("../../tests/fixtures/update/pub.raw");
    const GOOD: &[u8] = include_bytes!("../../tests/fixtures/update/good.txt");
    const OTHER_VERSION: &[u8] = include_bytes!("../../tests/fixtures/update/other-version.txt");
    const OTHER_KEY: &[u8] = include_bytes!("../../tests/fixtures/update/other-key.txt");
    const MSI: &str = "bankstander-1.2.3-windows-x64.msi";

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    /// The signature line and the list of a signed file.
    fn halves(signed: &[u8]) -> (&[u8], &[u8]) {
        let at = signed.iter().position(|&b| b == b'\n').unwrap();
        (&signed[..at], &signed[at + 1..])
    }

    fn joined(first: &[u8], rest: &[u8]) -> Vec<u8> {
        [first, b"\n", rest].concat()
    }

    /// What the release workflow's script signs (with OpenSSL) is what the app reads.
    #[test]
    fn a_list_signed_by_openssl_is_read() {
        let list = read_list(PUB, GOOD).unwrap();
        assert_eq!(list.version, "1.2.3");
        let names: Vec<&str> = list.files.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["bankstander-1.2.3-android-arm64.apk", MSI]);
        let msi = entry_for(&list, v("1.2.3"), v("1.2.2"), MSI).unwrap();
        assert_eq!((msi.size, msi.sha256.as_str()), (4, sha256_hex(b"msi\n").as_str()));
        assert_eq!(list.files[0].sha256, sha256_hex(b"apk\n"));
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(list_name(v("1.2.3")), "bankstander-1.2.3-update.txt");
    }

    #[test]
    fn anything_not_signed_right_is_refused() {
        let (sig_line, list) = halves(GOOD);
        let sig = base64::engine::general_purpose::STANDARD.decode(sig_line).unwrap();
        assert_eq!(sig.len(), 64);
        let mut changed = list.to_vec();
        changed[20] ^= 1;
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("another key's", OTHER_KEY.to_vec()),
            ("no signature line", list.to_vec()),
            ("an empty first line", joined(b"", list)),
            ("not base64", joined(b"not base64!", list)),
            ("63 bytes", joined(base64::engine::general_purpose::STANDARD.encode(&sig[..63]).as_bytes(), list)),
            ("65 bytes", joined(base64::engine::general_purpose::STANDARD.encode([&sig[..], &[0]].concat()).as_bytes(), list)),
            ("one list byte changed", joined(sig_line, &changed)),
            ("a CRLF signature line", [sig_line, b"\r\n", list].concat()),
            ("a line added", [GOOD, b"\n"].concat()),
            ("empty", Vec::new()),
        ];
        for (what, signed) in cases {
            assert_eq!(read_list(PUB, &signed), Err(ListError::NotSigned), "{what}");
        }
        assert_eq!(read_list(KEY, GOOD), Err(ListError::NotSigned), "the built-in key didn't sign the fixture");
        let big = joined(sig_line, &[list, &vec![b' '; MAX_LIST as usize]].concat());
        assert_eq!(read_list(PUB, &big), Err(ListError::TooBig));
    }

    #[test]
    fn a_signed_list_of_another_version_is_refused() {
        let list = read_list(PUB, OTHER_VERSION).unwrap();
        assert_eq!(list.version, "1.2.4");
        assert_eq!(entry_for(&list, v("1.2.3"), v("1.2.2"), MSI), Err(ListError::OtherVersion));
        assert_eq!(entry_for(&list, v("1.2.4"), v("1.2.2"), "bankstander-1.2.4-windows-x64.msi").unwrap().size, 4);
    }

    #[test]
    fn not_newer_is_refused() {
        let list = read_list(PUB, GOOD).unwrap();
        assert_eq!(entry_for(&list, v("1.2.3"), v("1.2.3"), MSI), Err(ListError::NotNewer));
        assert_eq!(entry_for(&list, v("1.2.3"), v("1.10.0"), MSI), Err(ListError::NotNewer));
    }

    #[test]
    fn a_missing_file_or_oversized_entry_is_refused() {
        let mut list = read_list(PUB, GOOD).unwrap();
        assert_eq!(entry_for(&list, v("1.2.3"), v("1.2.2"), "bankstander-1.2.3-linux-x86_64.AppImage"), Err(ListError::NoFile));
        list.files[1].size = MAX_FILE;
        assert!(entry_for(&list, v("1.2.3"), v("1.2.2"), MSI).is_ok());
        list.files[1].size = MAX_FILE + 1;
        assert_eq!(entry_for(&list, v("1.2.3"), v("1.2.2"), MSI), Err(ListError::TooBig));
    }

    #[test]
    fn the_built_in_key_is_32_bytes_and_not_zero() {
        assert_eq!(KEY.len(), 32);
        assert!(KEY.iter().any(|&b| b != 0));
        assert_ne!(KEY, PUB, "the test key is not the one built in");
    }

    #[test]
    fn ring_signs_what_ring_reads() {
        use ring::signature::KeyPair;
        let pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let key: [u8; 32] = pair.public_key().as_ref().try_into().unwrap();
        let list = br#"{"version":"2.0.0","files":[{"name":"bankstander-2.0.0-linux-x86_64.tar.gz","size":1,"sha256":"00"}]}"#;
        let sig = base64::engine::general_purpose::STANDARD.encode(pair.sign(list));
        let read = read_list(&key, &joined(sig.as_bytes(), list)).unwrap();
        assert_eq!(read.files, [Entry { name: "bankstander-2.0.0-linux-x86_64.tar.gz".into(), size: 1, sha256: "00".into() }]);
        assert_eq!(read_list(PUB, &joined(sig.as_bytes(), list)), Err(ListError::NotSigned));
    }
}
