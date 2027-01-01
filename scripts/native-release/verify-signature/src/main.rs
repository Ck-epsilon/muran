//! Release-only cryptographic check of the exact updater signature encoding.
//! This is deliberately separate from the application binary, but uses the
//! same pinned minisign-verify and base64 crates as the native updater.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use std::fs::{self, File};
use std::io::Read;

const EXPECTED_KEY_ID: &str = "627893B4C1AF4C8E";
const MAX_SIGNATURE_LEN: usize = 8 * 1024;

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("VERIFY FAILED: {message}");
    std::process::exit(1);
}

fn strict_stable_version(raw: &str) -> Result<Version, String> {
    let version = Version::parse(raw).map_err(|_| format!("not semver: {raw:?}"))?;
    if !version.pre.is_empty() || !version.build.is_empty() || version.to_string() != raw {
        return Err(format!("not canonical stable MAJOR.MINOR.PATCH: {raw:?}"));
    }
    Ok(version)
}

fn key_id(public_key_text: &str) -> Result<String, String> {
    let encoded = public_key_text
        .lines()
        .nth(1)
        .ok_or("public key text has no base64 key line")?
        .trim();
    let raw = STANDARD
        .decode(encoded.as_bytes())
        .map_err(|_| "public key line is not standard base64")?;
    if raw.len() != 42 || &raw[..2] != b"Ed" {
        return Err("public key is not a 42-byte Ed25519 minisign key".to_string());
    }
    let mut id = String::with_capacity(16);
    for byte in raw[2..10].iter().rev() {
        use std::fmt::Write as _;
        write!(&mut id, "{byte:02X}").expect("writing to a String cannot fail");
    }
    Ok(id)
}

fn authenticate_and_check(
    public_key: &PublicKey,
    signature: &Signature,
    installer: &std::path::Path,
    expected: &Version,
) -> Result<u64, String> {
    let mut verifier = public_key
        .verify_stream(signature)
        .map_err(|error| format!("signature initialization failed: {error}"))?;
    let mut file = File::open(installer)
        .map_err(|error| format!("cannot open installer {}: {error}", installer.display()))?;
    let mut buffer = [0u8; 64 * 1024];
    let mut bytes_read = 0u64;
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("cannot read installer {}: {error}", installer.display()))?;
        if count == 0 {
            break;
        }
        verifier.update(&buffer[..count]);
        bytes_read = bytes_read
            .checked_add(count as u64)
            .ok_or("installer size overflow")?;
    }
    verifier
        .finalize()
        .map_err(|error| format!("installer bytes do not match the signature: {error}"))?;

    // Trust the trusted comment only after the file and global signature pass.
    let mut signed = None;
    for field in signature.trusted_comment().split('\t') {
        if let Some(raw) = field.strip_prefix("version:") {
            if signed.is_some() {
                return Err("trusted comment contains more than one version field".to_string());
            }
            signed = Some(strict_stable_version(raw)?);
        }
    }
    let signed = signed.ok_or("trusted comment has no version field")?;
    if &signed != expected {
        return Err(format!(
            "signed version {signed} does not equal manifest version {expected}"
        ));
    }
    Ok(bytes_read)
}

fn run() -> Result<(), String> {
    let mut public_key_path: Option<String> = None;
    let mut signature_path: Option<String> = None;
    let mut installer_path: Option<String> = None;
    let mut expected_version: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        let slot = match flag.as_str() {
            "--public-key" => &mut public_key_path,
            "--signature" => &mut signature_path,
            "--installer" => &mut installer_path,
            "--version" => &mut expected_version,
            _ => {
                return Err(format!(
                    "unknown argument {flag:?}; expected --public-key --signature --installer --version"
                ))
            }
        };
        if slot.replace(value).is_some() {
            return Err(format!("{flag} was supplied more than once"));
        }
    }
    let public_key_path =
        public_key_path.ok_or("missing --public-key <minisign-public-key-text>")?;
    let signature_path = signature_path.ok_or("missing --signature <updater-.sig-base64-file>")?;
    let installer_path = installer_path.ok_or("missing --installer <installer.exe>")?;
    let expected_raw = expected_version.ok_or("missing --version <MAJOR.MINOR.PATCH>")?;
    let expected = strict_stable_version(&expected_raw)?;

    let public_key_text = fs::read_to_string(&public_key_path)
        .map_err(|error| format!("cannot read public key {public_key_path}: {error}"))?;
    let actual_key_id = key_id(&public_key_text)?;
    if actual_key_id != EXPECTED_KEY_ID {
        return Err(format!(
            "public key id {actual_key_id} is not the native updater's {EXPECTED_KEY_ID}"
        ));
    }
    let public_key = PublicKey::decode(&public_key_text)
        .map_err(|error| format!("cannot decode minisign public key: {error}"))?;

    let signature_text = fs::read_to_string(&signature_path)
        .map_err(|error| format!("cannot read signature {signature_path}: {error}"))?;
    let signature_b64 = signature_text.trim();
    if signature_b64.is_empty() || signature_b64.len() > MAX_SIGNATURE_LEN {
        return Err("signature .sig text is empty or exceeds the updater's 8192-byte limit".into());
    }
    let decoded = STANDARD.decode(signature_b64.as_bytes()).map_err(|_| {
        "signature .sig is not standard base64 (the native updater signature asset format)"
    })?;
    let minisign_text = std::str::from_utf8(&decoded)
        .map_err(|_| "base64-decoded signature is not UTF-8 minisign text")?;
    let signature = Signature::decode(minisign_text)
        .map_err(|error| format!("cannot decode the base64-decoded minisign signature: {error}"))?;

    let installer = std::path::Path::new(&installer_path);
    let bytes = authenticate_and_check(&public_key, &signature, installer, &expected)?;
    println!(
        "VERIFIED installer={installer_path} bytes={bytes} version={expected} key_id={actual_key_id}"
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        fail(error);
    }
}
