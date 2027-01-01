//! Strict parsing of the release feed. The manifest is only a hint: its
//! `version`, `url` and `signature` become actionable only after the installer
//! stream verifies against the embedded public key and its signed version
//! comment equals this version.

use super::{
    url_allowed, verify, MAX_MANIFEST_BYTES, MAX_SIGNATURE_LEN, MAX_URL_LEN, MAX_VERSION_LEN,
    UPDATE_TARGET,
};
use reqwest::Url;
use semver::Version;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManifestError {
    TooLarge,
    InvalidJson,
    InvalidVersion,
    MissingTarget,
    InvalidTarget,
    InvalidUrl,
    InvalidSignature,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    pub_date: Option<String>,
    platforms: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTarget {
    url: String,
    signature: String,
}

pub(crate) struct Manifest {
    version: Version,
    platforms: BTreeMap<String, serde_json::Value>,
}

pub(crate) struct UpdateCandidate {
    pub(crate) version: Version,
    pub(crate) url: Url,
    pub(crate) signature_b64: String,
}

/// Stable `MAJOR.MINOR.PATCH` only: no leading `v`, prerelease, build metadata,
/// whitespace or alternate spelling. The canonical round-trip check keeps the
/// manifest version, the signed comment and the UI text byte-identical.
pub(crate) fn parse_stable_version(raw: &str) -> Option<Version> {
    if raw.is_empty() || raw.len() > MAX_VERSION_LEN {
        return None;
    }
    let version = Version::parse(raw).ok()?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return None;
    }
    if version.to_string() != raw {
        return None;
    }
    Some(version)
}

pub(crate) fn parse_manifest(bytes: &[u8]) -> Result<Manifest, ManifestError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge);
    }
    let raw: RawManifest = serde_json::from_slice(bytes).map_err(|_| ManifestError::InvalidJson)?;
    let version = parse_stable_version(&raw.version).ok_or(ManifestError::InvalidVersion)?;
    Ok(Manifest {
        version,
        platforms: raw.platforms,
    })
}

impl Manifest {
    /// `Ok(None)` means the feed is not newer than this build; in that case the
    /// target entry is deliberately not interpreted at all. For a newer version
    /// the exact native target key is required.
    pub(crate) fn candidate_for(
        &self,
        current: &Version,
        allow_loopback_http: bool,
    ) -> Result<Option<UpdateCandidate>, ManifestError> {
        if self.version <= *current {
            return Ok(None);
        }
        let raw_target = self
            .platforms
            .get(UPDATE_TARGET)
            .ok_or(ManifestError::MissingTarget)?;
        let target: RawTarget =
            serde_json::from_value(raw_target.clone()).map_err(|_| ManifestError::InvalidTarget)?;
        let url = validate_release_url(&target.url, allow_loopback_http)?;
        if target.signature.is_empty() || target.signature.len() > MAX_SIGNATURE_LEN {
            return Err(ManifestError::InvalidSignature);
        }
        verify::decode_signature_b64(&target.signature)
            .map_err(|_| ManifestError::InvalidSignature)?;
        Ok(Some(UpdateCandidate {
            version: self.version.clone(),
            url,
            signature_b64: target.signature,
        }))
    }
}

fn validate_release_url(raw: &str, allow_loopback_http: bool) -> Result<Url, ManifestError> {
    if raw.is_empty() || raw.len() > MAX_URL_LEN {
        return Err(ManifestError::InvalidUrl);
    }
    if raw
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(ManifestError::InvalidUrl);
    }
    let url = Url::parse(raw).map_err(|_| ManifestError::InvalidUrl)?;
    if !url_allowed(&url, allow_loopback_http) {
        return Err(ManifestError::InvalidUrl);
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn signature() -> &'static str {
        include_str!("testdata/test-signature.b64.txt").trim()
    }

    fn manifest_value(version: &str, platforms: serde_json::Value) -> serde_json::Value {
        json!({
            "version": version,
            "notes": "Native build notes are not shown by the updater v1.",
            "pub_date": "2026-01-01T00:00:00Z",
            "platforms": platforms,
        })
    }

    fn target(url: &str, signature: &str) -> serde_json::Value {
        json!({ "url": url, "signature": signature })
    }

    fn valid_url() -> &'static str {
        "https://github.com/Ck-epsilon/aura-muran/releases/download/native-v1.21.0/Muran-Native_1.21.0_x64-setup.exe"
    }

    fn parse(value: &serde_json::Value) -> Result<Manifest, ManifestError> {
        parse_manifest(value.to_string().as_bytes())
    }

    fn valid_manifest() -> Manifest {
        let value = manifest_value(
            "1.21.0",
            json!({ UPDATE_TARGET: target(valid_url(), signature()) }),
        );
        parse(&value).expect("fixture manifest is valid")
    }

    fn current() -> Version {
        Version::parse("1.20.0").unwrap()
    }

    #[test]
    fn standard_manifest_shape_yields_the_exact_native_candidate() {
        let manifest = valid_manifest();
        let candidate = manifest
            .candidate_for(&current(), false)
            .unwrap()
            .expect("newer version is a candidate");
        assert_eq!(candidate.version, Version::parse("1.21.0").unwrap());
        assert_eq!(candidate.url.host_str(), Some("github.com"));
        assert_eq!(candidate.signature_b64, signature());
    }

    #[test]
    fn unrelated_platform_entries_are_never_read_or_used_as_fallback() {
        let value = manifest_value(
            "1.21.0",
            json!({
                "windows-x86_64": { "url": "not even a url", "signature": 17 },
                "darwin-aarch64": null,
                UPDATE_TARGET: target(valid_url(), signature()),
            }),
        );
        let candidate = parse(&value)
            .unwrap()
            .candidate_for(&current(), false)
            .unwrap()
            .expect("exact native target is valid");
        assert_eq!(candidate.version, Version::parse("1.21.0").unwrap());

        let only_legacy = manifest_value(
            "1.21.0",
            json!({ "windows-x86_64": target(valid_url(), signature()) }),
        );
        assert_eq!(
            parse(&only_legacy)
                .unwrap()
                .candidate_for(&current(), false)
                .err(),
            Some(ManifestError::MissingTarget)
        );
    }

    #[test]
    fn equal_and_older_versions_are_up_to_date_without_reading_the_target() {
        for remote in ["1.20.0", "1.19.9", "1.9.0"] {
            for platforms in [json!({}), json!({ "windows-x86_64": "garbage" })] {
                let manifest = parse(&manifest_value(remote, platforms)).unwrap();
                assert!(manifest.candidate_for(&current(), false).unwrap().is_none());
            }
        }
        // Semver precedence is numeric, not lexicographic: 1.9.0 is older than
        // 1.20.0, while 1.20.0 is newer than 1.9.0.
        let older = parse(&manifest_value("1.9.0", json!({}))).unwrap();
        assert!(older.candidate_for(&current(), false).unwrap().is_none());
        let newer = valid_manifest();
        assert!(newer
            .candidate_for(&Version::parse("1.9.0").unwrap(), false)
            .unwrap()
            .is_some());
        assert!(newer
            .candidate_for(&Version::parse("1.21.0").unwrap(), false)
            .unwrap()
            .is_none());
    }

    #[test]
    fn version_must_be_canonical_stable_semver() {
        let cases = [
            "v1.21.0",
            "1.21",
            "1",
            "1.21.0-beta.1",
            "1.21.0+build",
            "1.21.0 ",
            " 1.21.0",
            "01.21.0",
            "1.021.0",
            "",
        ];
        for version in cases {
            let value = manifest_value(version, json!({}));
            assert_eq!(
                parse(&value).err(),
                Some(ManifestError::InvalidVersion),
                "version {version:?}"
            );
        }
        let too_long = format!("1.21.{}", "0".repeat(MAX_VERSION_LEN));
        let value = manifest_value(&too_long, json!({}));
        assert_eq!(parse(&value).err(), Some(ManifestError::InvalidVersion));
    }

    #[test]
    fn malformed_shapes_and_unknown_top_level_fields_are_rejected() {
        assert_eq!(parse_manifest(b"{").err(), Some(ManifestError::InvalidJson));
        assert_eq!(
            parse_manifest(b"{\"version\":\"1.21.0\",\"platforms\":{},\"extra\":1}").err(),
            Some(ManifestError::InvalidJson)
        );
        assert_eq!(
            parse_manifest(b"{\"version\":\"1.21.0\",\"platforms\":[]}").err(),
            Some(ManifestError::InvalidJson)
        );
        assert_eq!(
            parse_manifest(b"{\"version\":\"1.21.0\"}").err(),
            Some(ManifestError::InvalidJson)
        );
        let value = json!({ "version": 121, "platforms": {} });
        assert_eq!(parse(&value).err(), Some(ManifestError::InvalidJson));
        let value = json!({
            "version": "1.21.0", "notes": 17, "platforms": {}
        });
        assert_eq!(parse(&value).err(), Some(ManifestError::InvalidJson));
        let with_trailing = format!("{}}}", manifest_value("1.21.0", json!({})));
        assert_eq!(
            parse_manifest(with_trailing.as_bytes()).err(),
            Some(ManifestError::InvalidJson)
        );
        // notes and pub_date are optional.
        let minimal = b"{\"version\":\"1.21.0\",\"platforms\":{}}";
        assert!(parse_manifest(minimal).is_ok());
    }

    #[test]
    fn oversized_manifest_body_is_rejected_before_json_parsing() {
        let mut body = vec![b' '; MAX_MANIFEST_BYTES + 1];
        assert_eq!(parse_manifest(&body).err(), Some(ManifestError::TooLarge));
        body.truncate(MAX_MANIFEST_BYTES);
        assert_eq!(
            parse_manifest(&body).err(),
            Some(ManifestError::InvalidJson)
        );
    }

    #[test]
    fn missing_or_malformed_target_does_not_fall_back() {
        let only_other = manifest_value("1.21.0", json!({ "windows-x86_64": "anything" }));
        assert_eq!(
            parse(&only_other)
                .unwrap()
                .candidate_for(&current(), false)
                .err(),
            Some(ManifestError::MissingTarget)
        );
        let wrong_shape = manifest_value("1.21.0", json!({ UPDATE_TARGET: "nope" }));
        assert_eq!(
            parse(&wrong_shape)
                .unwrap()
                .candidate_for(&current(), false)
                .err(),
            Some(ManifestError::InvalidTarget)
        );
        let missing_signature =
            manifest_value("1.21.0", json!({ UPDATE_TARGET: { "url": valid_url() } }));
        assert_eq!(
            parse(&missing_signature)
                .unwrap()
                .candidate_for(&current(), false)
                .err(),
            Some(ManifestError::InvalidTarget)
        );
        let extra_field = manifest_value(
            "1.21.0",
            json!({ UPDATE_TARGET: { "url": valid_url(), "signature": signature(), "size": 1 } }),
        );
        assert_eq!(
            parse(&extra_field)
                .unwrap()
                .candidate_for(&current(), false)
                .err(),
            Some(ManifestError::InvalidTarget)
        );
        let wrong_url_type = manifest_value(
            "1.21.0",
            json!({ UPDATE_TARGET: { "url": 1, "signature": signature() } }),
        );
        assert_eq!(
            parse(&wrong_url_type)
                .unwrap()
                .candidate_for(&current(), false)
                .err(),
            Some(ManifestError::InvalidTarget)
        );
    }

    #[test]
    fn release_urls_are_https_only_without_userinfo_or_whitespace() {
        let cases = [
            "http://github.com/installer.exe",
            "file:///C:/installer.exe",
            "ftp://github.com/installer.exe",
            "https://user:pass@github.com/installer.exe",
            "https://user@github.com/installer.exe",
            "https://github.com/installer .exe",
            "https://github.com/\tinstaller.exe",
            "https://github.com/a\nb",
            "//github.com/installer.exe",
            "releases/installer.exe",
            "",
        ];
        for url in cases {
            assert_eq!(
                validate_release_url(url, false).err(),
                Some(ManifestError::InvalidUrl),
                "{url:?}"
            );
        }
        let too_long = format!("https://github.com/{}", "a".repeat(MAX_URL_LEN));
        assert_eq!(
            validate_release_url(&too_long, false).err(),
            Some(ManifestError::InvalidUrl)
        );
        let missing_host = "https://";
        assert_eq!(
            validate_release_url(missing_host, false).err(),
            Some(ManifestError::InvalidUrl)
        );
        assert!(validate_release_url(valid_url(), false).is_ok());
    }

    #[test]
    fn loopback_http_is_only_accepted_by_the_test_configuration() {
        assert!(validate_release_url("http://127.0.0.1:4321/setup.exe", true).is_ok());
        assert!(validate_release_url("http://127.8.9.10/setup.exe", true).is_ok());
        assert!(validate_release_url("http://[::1]:4321/setup.exe", true).is_ok());
        for url in [
            "http://localhost:4321/setup.exe",
            "http://10.0.0.5/setup.exe",
            "http://192.0.2.1/setup.exe",
        ] {
            assert!(
                validate_release_url(url, true).is_err(),
                "only explicit loopback HTTP is relaxed, {url:?} must fail"
            );
        }
        // HTTPS is accepted for every host, including loopback; the loopback
        // relaxation only adds plain HTTP for IP literals.
        assert!(validate_release_url("https://127.0.0.1:4321/setup.exe", true).is_ok());
        assert!(validate_release_url("https://127.0.0.1:4321/setup.exe", false).is_ok());
        assert!(validate_release_url("http://127.0.0.1:4321/setup.exe", false).is_err());
    }

    #[test]
    fn the_signature_field_must_be_a_bounded_base64_minisign_envelope() {
        for bad in ["", "not base64 !!!", "AAAA"] {
            let value =
                manifest_value("1.21.0", json!({ UPDATE_TARGET: target(valid_url(), bad) }));
            assert_eq!(
                parse(&value)
                    .unwrap()
                    .candidate_for(&current(), false)
                    .err(),
                Some(ManifestError::InvalidSignature),
                "{bad:?}"
            );
        }
        let oversized = "A".repeat(MAX_SIGNATURE_LEN + 4);
        let value = manifest_value(
            "1.21.0",
            json!({ UPDATE_TARGET: target(valid_url(), &oversized) }),
        );
        assert_eq!(
            parse(&value)
                .unwrap()
                .candidate_for(&current(), false)
                .err(),
            Some(ManifestError::InvalidSignature)
        );
    }
}
