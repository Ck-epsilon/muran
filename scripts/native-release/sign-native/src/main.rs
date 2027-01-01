//! Release-only signer for the native updater.
//!
//! It accepts the existing base64-encoded minisign secret key and password
//! from the release environment, signs a file with a trusted comment that
//! binds its filename and package version, and writes the same base64
//! minisign `.sig` encoding the native updater verifies.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use minisign::{sign, SecretKey, SecretKeyBox};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

const UNTRUSTED_COMMENT: &str = "signature from the Muran native updater key";
const MAX_SIGNATURE_BYTES: usize = 8 * 1024;

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("SIGN FAILED: {message}");
    process::exit(1);
}

fn strict_stable_version(raw: &str) -> Result<&str, String> {
    let mut parts = raw.split('.');
    let (major, minor, patch) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(major), Some(minor), Some(patch), None) => (major, minor, patch),
        _ => return Err(format!("not stable MAJOR.MINOR.PATCH: {raw:?}")),
    };
    for part in [major, minor, patch] {
        if part.is_empty() || part.len() > 12 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("not stable MAJOR.MINOR.PATCH: {raw:?}"));
        }
        if part.len() > 1 && part.starts_with('0') {
            return Err(format!("version component has a leading zero: {raw:?}"));
        }
    }
    Ok(raw)
}

fn decode_secret_key(base64_key: &str, password: &str) -> Result<SecretKey, String> {
    let decoded = STANDARD
        .decode(base64_key.trim().as_bytes())
        .map_err(|error| format!("signing key is not standard base64: {error}"))?;
    let text = String::from_utf8(decoded).map_err(|_| "signing key is not UTF-8".to_string())?;
    let key_box = SecretKeyBox::from_string(&text)
        .map_err(|error| format!("signing key is not a minisign secret key: {error}"))?;
    key_box
        .into_secret_key(Some(password.to_string()))
        .map_err(|error| {
            format!("signing key password is incorrect or the key is damaged: {error}")
        })
}

fn sign_path(
    path: &Path,
    version: &str,
    secret_key: &SecretKey,
) -> Result<(PathBuf, Vec<u8>), String> {
    strict_stable_version(version)?;
    if !path.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} has no UTF-8 file name", path.display()))?;
    if file_name.contains(['\t', '\r', '\n']) {
        return Err(format!(
            "{} cannot be signed because its name contains a tab or newline",
            path.display()
        ));
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("system clock is before the Unix epoch: {error}"))?
        .as_secs();
    let trusted_comment = format!("timestamp:{timestamp}\tfile:{file_name}\tversion:{version}");
    let reader = BufReader::new(
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?,
    );
    let signature_box = sign(
        None,
        secret_key,
        reader,
        Some(&trusted_comment),
        Some(UNTRUSTED_COMMENT),
    )
    .map_err(|error| format!("signing {} failed: {error}", path.display()))?;
    let encoded = STANDARD.encode(signature_box.to_string());
    if encoded.is_empty()
        || encoded.len() > MAX_SIGNATURE_BYTES
        || encoded.len() % 4 != 0
        || !encoded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
    {
        return Err("the signed output is not a bounded standard-base64 signature".to_string());
    }
    let mut signature_path = path.as_os_str().to_os_string();
    signature_path.push(".sig");
    Ok((PathBuf::from(signature_path), encoded.into_bytes()))
}

fn parse_arguments() -> (String, PathBuf) {
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    if arguments.len() != 3 || arguments[0] != "--version" {
        fail("usage: muran-native-release-signer --version <MAJOR.MINOR.PATCH> <file>");
    }
    let version = arguments[1]
        .to_str()
        .unwrap_or_else(|| fail("version must be UTF-8"))
        .to_string();
    (version, PathBuf::from(&arguments[2]))
}

fn main() {
    let (version, path) = parse_arguments();
    let version = strict_stable_version(&version).unwrap_or_else(|error| fail(error));
    let private_key = env::var("TAURI_SIGNING_PRIVATE_KEY")
        .unwrap_or_else(|_| fail("TAURI_SIGNING_PRIVATE_KEY is not set"));
    let password = env::var("TAURI_SIGNING_PRIVATE_KEY_PASSWORD").unwrap_or_default();
    let secret_key = decode_secret_key(&private_key, &password).unwrap_or_else(|error| fail(error));
    let (signature_path, signature) =
        sign_path(&path, version, &secret_key).unwrap_or_else(|error| fail(error));
    fs::write(&signature_path, &signature).unwrap_or_else(|error| {
        fail(format!(
            "cannot write {}: {error}",
            signature_path.display()
        ))
    });
    println!(
        "SIGNED {} bytes={} version={} signature={} bytes={}",
        path.display(),
        fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0),
        version,
        signature_path.display(),
        signature.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::{KeyPair, PublicKeyBox, SignatureBox};
    use std::io::Read;

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "muran-native-signer-{label}-{}-{nanos}",
            process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn accepts_only_canonical_stable_versions() {
        for valid in ["0.0.0", "1.2.3", "21.6.10", "1.21.6"] {
            assert_eq!(strict_stable_version(valid), Ok(valid));
        }
        for invalid in [
            "",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "1.2.3-rc.1",
            "1.2.3+meta",
            " 1.2.3",
            "1.2.3 ",
            "1.2.x",
            "v1.2.3",
        ] {
            assert!(strict_stable_version(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn signs_with_generated_encrypted_key_and_roundtrips() {
        let KeyPair { pk, sk } = KeyPair::generate_encrypted_keypair(Some("test-password".into()))
            .expect("generate an ephemeral encrypted signing key");
        let sk_box = sk.to_box(None).expect("encode the ephemeral secret key");
        let key_text = sk_box.to_string();
        let key_base64 = STANDARD.encode(key_text.as_bytes());
        let secret_key = decode_secret_key(&key_base64, "test-password").unwrap();
        assert!(decode_secret_key(&key_base64, "wrong-password").is_err());

        let dir = temp_dir("roundtrip");
        let path = dir.join("Muran-Native_1.2.3_x64-setup.exe");
        fs::write(&path, b"ephemeral installer bytes").unwrap();
        let (signature_path, signature) = sign_path(&path, "1.2.3", &secret_key).unwrap();
        assert_eq!(
            signature_path,
            dir.join("Muran-Native_1.2.3_x64-setup.exe.sig")
        );
        fs::write(&signature_path, &signature).unwrap();

        let signature_text = String::from_utf8(signature.clone()).unwrap();
        let decoded = STANDARD.decode(signature_text.as_bytes()).unwrap();
        let signature_box =
            SignatureBox::from_string(&String::from_utf8(decoded).unwrap()).unwrap();
        let trusted = signature_box.trusted_comment().unwrap_or_default();
        assert!(trusted.contains("file:Muran-Native_1.2.3_x64-setup.exe"));
        assert!(trusted.ends_with("\tversion:1.2.3"));

        let public_key_text = pk.to_box().unwrap().to_string();
        let public_key = PublicKeyBox::from_string(&public_key_text)
            .unwrap()
            .into_public_key()
            .unwrap();
        let reader = BufReader::new(File::open(&path).unwrap());
        minisign::verify(&public_key, &signature_box, reader, true, false, false)
            .expect("the generated signature verifies under the generated public key");

        // The updater uses minisign-verify 0.3.2, not the signing crate. Prove
        // the emitted encoding and trusted comment verify through that exact
        // streaming verifier before the signer is allowed into the workflow.
        let updater_key = minisign_verify::PublicKey::decode(&public_key_text).unwrap();
        let updater_signature =
            minisign_verify::Signature::decode(&signature_box.to_string()).unwrap();
        let mut verifier = updater_key.verify_stream(&updater_signature).unwrap();
        verifier.update(&fs::read(&path).unwrap());
        verifier
            .finalize()
            .expect("the updater's pinned verifier accepts the generated signature");

        let mut changed = File::open(&path).unwrap();
        let mut bytes = Vec::new();
        changed.read_to_end(&mut bytes).unwrap();
        bytes[0] ^= 0xff;
        let tampered = dir.join("tampered.exe");
        fs::write(&tampered, bytes).unwrap();
        let reader = BufReader::new(File::open(&tampered).unwrap());
        assert!(minisign::verify(&public_key, &signature_box, reader, true, false, false).is_err());

        fs::remove_dir_all(&dir).unwrap();
    }
}
