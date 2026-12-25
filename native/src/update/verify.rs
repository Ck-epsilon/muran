//! The updater's trust root: minisign signature verification bound to the
//! signed version comment. Nothing here touches the network or UI.

use super::manifest::parse_stable_version;
use super::MAX_SIGNATURE_LEN;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// The public key from the existing Tauri configuration, already decoded from
/// its outer base64. It is a public value compiled into the executable and is
/// never read from settings, the manifest, the environment or the network.
pub(crate) const PRODUCTION_PUBLIC_KEY_TEXT: &str = "\
untrusted comment: minisign public key: 627893B4C1AF4C8E
RWSOTK/BtJN4Yqf6OJqqoUgTSv61Wef8lFp+HyKAjaX0GnfwoZGSFxIm
";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VerifyError {
    PublicKey,
    SignatureEncoding,
    SignatureFormat,
    SignatureTooLarge,
    Stream,
    InvalidSignedVersion,
    VersionMismatch,
    Io,
}

pub(crate) fn decode_public_key(text: &str) -> Result<PublicKey, VerifyError> {
    PublicKey::decode(text).map_err(|_| VerifyError::PublicKey)
}

/// Decodes the manifest's signature field: standard base64 whose decoded text
/// is a complete minisign signature (untrusted comment, signature, trusted
/// comment, global signature).
pub(crate) fn decode_signature_b64(signature_b64: &str) -> Result<Signature, VerifyError> {
    if signature_b64.is_empty() || signature_b64.len() > MAX_SIGNATURE_LEN {
        return Err(VerifyError::SignatureTooLarge);
    }
    let decoded = STANDARD
        .decode(signature_b64.as_bytes())
        .map_err(|_| VerifyError::SignatureEncoding)?;
    let text = std::str::from_utf8(&decoded).map_err(|_| VerifyError::SignatureEncoding)?;
    Signature::decode(text).map_err(|_| VerifyError::SignatureFormat)
}

/// Reads the authenticated trusted comment as a list of tab-separated fields.
/// Exactly one `version:` field is required and it must be strict, stable
/// semver; there is no lexical-compare or leading-`v` fallback.
pub(crate) fn signed_version(comment: &str) -> Result<Version, VerifyError> {
    let mut found: Option<&str> = None;
    for field in comment.split('\t') {
        if let Some(value) = field.strip_prefix("version:") {
            if found.is_some() {
                return Err(VerifyError::InvalidSignedVersion);
            }
            found = Some(value);
        }
    }
    let raw = found.ok_or(VerifyError::InvalidSignedVersion)?;
    parse_stable_version(raw).ok_or(VerifyError::InvalidSignedVersion)
}

/// Verifies a pre-hashed minisign signature over a stream (legacy `Ed` is
/// rejected by `verify_stream`), then binds the now-authenticated trusted
/// comment version to the version the manifest advertised.
///
/// Only after this returns `Ok` may the caller rename a `.part` file or launch
/// the installer.
pub(crate) fn verify_reader<R: Read>(
    mut reader: R,
    key: &PublicKey,
    signature: &Signature,
    expected_version: &Version,
) -> Result<(), VerifyError> {
    let mut verifier = key
        .verify_stream(signature)
        .map_err(|_| VerifyError::Stream)?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer).map_err(|_| VerifyError::Io)?;
        if read == 0 {
            break;
        }
        verifier.update(&buffer[..read]);
    }
    verifier.finalize().map_err(|_| VerifyError::Stream)?;

    // The trusted comment is only trustworthy after finalize() succeeded.
    let signed = signed_version(signature.trusted_comment())?;
    if &signed != expected_version {
        return Err(VerifyError::VersionMismatch);
    }
    Ok(())
}

pub(crate) fn verify_file(
    path: &Path,
    public_key_text: &str,
    signature_b64: &str,
    expected_version: &Version,
) -> Result<(), VerifyError> {
    let key = decode_public_key(public_key_text)?;
    let signature = decode_signature_b64(signature_b64)?;
    let file = File::open(path).map_err(|_| VerifyError::Io)?;
    verify_reader(file, &key, &signature, expected_version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::Arc;

    const TEST_PUBLIC_KEY: &str = include_str!("testdata/test-public-key.txt");
    const TEST_SIGNATURE: &str = include_str!("testdata/test-signature.b64.txt");
    const TEST_INSTALLER: &[u8] = include_bytes!("testdata/test-installer.bin");

    fn test_key() -> PublicKey {
        decode_public_key(TEST_PUBLIC_KEY).expect("fixture public key decodes")
    }

    fn test_signature() -> Signature {
        decode_signature_b64(TEST_SIGNATURE.trim()).expect("fixture signature decodes")
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    /// Returns at most `chunk` bytes per read to prove the hasher sees the
    /// whole stream independent of transport chunk boundaries.
    struct Chunked<R> {
        inner: R,
        chunk: usize,
    }

    impl<R: Read> Read for Chunked<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let limit = self.chunk.min(buf.len());
            self.inner.read(&mut buf[..limit])
        }
    }

    #[test]
    fn production_key_is_the_embedded_old_tauri_key_and_still_decodes() {
        assert_eq!(
            PRODUCTION_PUBLIC_KEY_TEXT,
            "untrusted comment: minisign public key: 627893B4C1AF4C8E\n\
             RWSOTK/BtJN4Yqf6OJqqoUgTSv61Wef8lFp+HyKAjaX0GnfwoZGSFxIm\n"
        );
        let raw = STANDARD
            .decode("RWSOTK/BtJN4Yqf6OJqqoUgTSv61Wef8lFp+HyKAjaX0GnfwoZGSFxIm")
            .unwrap();
        assert_eq!(raw.len(), 42);
        assert_eq!(&raw[..2], b"Ed");
        // Minisign displays the binary key id little-endian, so the comment's
        // `627893B4C1AF4C8E` is the byte-reversed on-wire id.
        let key_id: String = raw[2..10]
            .iter()
            .rev()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        assert_eq!(key_id, "627893B4C1AF4C8E");
        assert!(decode_public_key(PRODUCTION_PUBLIC_KEY_TEXT).is_ok());
    }

    #[test]
    fn fixture_stream_verifies_and_authenticates_version_one_chunk_at_a_time() {
        let key = test_key();
        let signature = test_signature();
        assert_eq!(
            signature.trusted_comment(),
            "timestamp:1700000000\tfile:setup.exe\tversion:1.21.0"
        );
        assert_eq!(
            signed_version(signature.trusted_comment()).unwrap(),
            version("1.21.0")
        );
        verify_reader(
            Cursor::new(TEST_INSTALLER),
            &key,
            &signature,
            &version("1.21.0"),
        )
        .unwrap();
        // The fixture is larger than verify_reader's 64 KiB buffer and is also
        // fed in small slices here.
        assert!(TEST_INSTALLER.len() > 64 * 1024);
        let chunked = Chunked {
            inner: Cursor::new(TEST_INSTALLER),
            chunk: 997,
        };
        verify_reader(chunked, &key, &signature, &version("1.21.0")).unwrap();
    }

    #[test]
    fn tampered_or_truncated_bytes_never_verify() {
        let key = test_key();
        let signature = test_signature();
        let expected = version("1.21.0");
        let mut tampered = TEST_INSTALLER.to_vec();
        tampered[12345] ^= 0x01;
        assert_eq!(
            verify_reader(Cursor::new(tampered), &key, &signature, &expected).err(),
            Some(VerifyError::Stream)
        );
        assert_eq!(
            verify_reader(
                Cursor::new(&TEST_INSTALLER[..TEST_INSTALLER.len() - 1]),
                &key,
                &signature,
                &expected,
            )
            .err(),
            Some(VerifyError::Stream)
        );
        // Appending is also detected even though the original stream's
        // signature covers the same prefix.
        let mut extended = TEST_INSTALLER.to_vec();
        extended.push(0);
        assert_eq!(
            verify_reader(Cursor::new(extended), &key, &signature, &expected).err(),
            Some(VerifyError::Stream)
        );
    }

    #[test]
    fn another_key_or_another_expected_version_is_rejected() {
        let signature = test_signature();
        let wrong_key = decode_public_key(PRODUCTION_PUBLIC_KEY_TEXT).unwrap();
        assert_eq!(
            verify_reader(
                Cursor::new(TEST_INSTALLER),
                &wrong_key,
                &signature,
                &version("1.21.0")
            )
            .err(),
            Some(VerifyError::Stream)
        );
        let key = test_key();
        assert_eq!(
            verify_reader(
                Cursor::new(TEST_INSTALLER),
                &key,
                &signature,
                &version("1.22.0")
            )
            .err(),
            Some(VerifyError::VersionMismatch)
        );
    }

    #[test]
    fn signed_version_requires_exactly_one_strict_version_field() {
        assert_eq!(
            signed_version("timestamp:1\tfile:setup.exe\tversion:1.21.0\tprogram:test").unwrap(),
            version("1.21.0")
        );
        assert_eq!(signed_version("version:1.21.0").unwrap(), version("1.21.0"));
        for bad in [
            "",
            "timestamp:1\tfile:setup.exe",
            "version:",
            "version:v1.21.0",
            "version:1.21.0-beta.1",
            "version:1.21.0+build",
            "version:1.21.0 ",
            " version:1.21.0",
            "version:1.21.0\tversion:1.21.0",
            "version:1.21.0\x00",
            "version:01.21.0",
        ] {
            assert_eq!(
                signed_version(bad).err(),
                Some(VerifyError::InvalidSignedVersion),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn legacy_non_prehashed_signatures_are_not_a_fallback() {
        let decoded = STANDARD.decode(TEST_SIGNATURE.trim()).unwrap();
        let text = String::from_utf8(decoded).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut signature_bin = STANDARD.decode(lines[1]).unwrap();
        assert_eq!(&signature_bin[..2], b"ED");
        signature_bin[0] = b'E';
        signature_bin[1] = b'd';
        let legacy_text = format!(
            "{}\n{}\n{}\n{}\n",
            lines[0],
            STANDARD.encode(signature_bin),
            lines[2],
            lines[3]
        );
        let legacy_b64 = STANDARD.encode(legacy_text.as_bytes());
        let signature = decode_signature_b64(&legacy_b64).unwrap();
        assert_eq!(
            verify_reader(
                Cursor::new(TEST_INSTALLER),
                &test_key(),
                &signature,
                &version("1.21.0")
            )
            .err(),
            Some(VerifyError::Stream)
        );
    }

    #[test]
    fn signature_envelope_decoding_is_bounded_and_strict() {
        assert!(decode_signature_b64("").is_err());
        assert!(decode_signature_b64("not base64").is_err());
        assert_eq!(
            decode_signature_b64(&STANDARD.encode(b"just some text")).err(),
            Some(VerifyError::SignatureFormat)
        );
        assert_eq!(
            decode_signature_b64(&"A".repeat(MAX_SIGNATURE_LEN + 4)).err(),
            Some(VerifyError::SignatureTooLarge)
        );
        assert!(decode_public_key("not a public key").is_err());
    }

    #[test]
    fn verify_file_opens_a_real_file_and_does_not_accept_a_missing_path() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("setup.exe");
        std::fs::write(&path, TEST_INSTALLER).unwrap();
        verify_file(
            &path,
            TEST_PUBLIC_KEY,
            TEST_SIGNATURE.trim(),
            &version("1.21.0"),
        )
        .unwrap();
        assert_eq!(
            verify_file(
                &path,
                TEST_PUBLIC_KEY,
                TEST_SIGNATURE.trim(),
                &version("1.21.1")
            )
            .err(),
            Some(VerifyError::VersionMismatch)
        );
        assert_eq!(
            verify_file(
                &root.path().join("missing.exe"),
                TEST_PUBLIC_KEY,
                TEST_SIGNATURE.trim(),
                &version("1.21.0")
            )
            .err(),
            Some(VerifyError::Io)
        );
    }

    #[test]
    fn shared_arc_reader_does_not_change_stream_verification() {
        // std::fs::File is not Clone; reading from a shared byte slice also
        // proves verify_reader accepts any Read implementation.
        let data: Arc<[u8]> = Arc::from(TEST_INSTALLER);
        let cursor = Cursor::new(data);
        verify_reader(cursor, &test_key(), &test_signature(), &version("1.21.0")).unwrap();
    }
}
