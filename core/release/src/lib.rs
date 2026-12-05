//! Signed release packages (plan section 11, SE-05).
//!
//! A release is built in CI from a tagged commit and packed into a folder:
//!
//! ```text
//! skywin-gcs-1.0.0/
//!   manifest.json   version, commit, time, every file with its size and SHA-256
//!   manifest.sig    Ed25519 signature of manifest.json, hex
//!   files/...       the files themselves; CHANGELOG.md and TEST-REPORT.txt are required
//! ```
//!
//! A station verifies the signature against the release keys it trusts, then every file
//! against the manifest, before anything is installed. Nothing unlisted is installed. See
//! [`install`] for how versions sit side by side so the previous one stays for rollback.

pub mod install;

use ring::signature::{self, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

pub const FORMAT: &str = "skywin-release";
pub const FORMAT_VERSION: u32 = 1;
pub const MANIFEST: &str = "manifest.json";
pub const SIGNATURE: &str = "manifest.sig";
pub const FILES: &str = "files";
pub const CHANGELOG: &str = "CHANGELOG.md";
pub const TEST_REPORT: &str = "TEST-REPORT.txt";

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("{0}")]
    Io(String),
    #[error("the release signature does not match any trusted release key: do not install this package")]
    BadSignature,
    #[error("the package does not match its signed manifest: {0}")]
    Tampered(String),
    #[error("{0}")]
    Invalid(String),
}

fn io(what: impl std::fmt::Display, e: std::io::Error) -> ReleaseError {
    ReleaseError::Io(format!("{what}: {e}"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileEntry {
    /// Relative path with forward slashes, inside `files/`.
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub format: String,
    pub format_version: u32,
    pub version: String,
    /// The commit the release was built from.
    pub commit: Option<String>,
    pub created_utc_ms: u64,
    /// Id of the key that signed it ([`key_id`]).
    pub key_id: String,
    pub files: Vec<FileEntry>,
}

/// A release signing key pair. The private half lives in CI's secret store (or offline), never
/// on a station.
pub struct SigningKey {
    pair: Ed25519KeyPair,
}

impl SigningKey {
    /// A new key pair; returns it with its PKCS#8 encoding, to be stored as a secret.
    pub fn generate() -> Result<(Self, Vec<u8>), ReleaseError> {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| ReleaseError::Invalid("cannot generate a key".into()))?;
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| ReleaseError::Invalid("cannot read the new key".into()))?;
        Ok((Self { pair }, pkcs8.as_ref().to_vec()))
    }

    pub fn from_pkcs8(der: &[u8]) -> Result<Self, ReleaseError> {
        Ed25519KeyPair::from_pkcs8(der).map(|pair| Self { pair }).map_err(|_| ReleaseError::Invalid("not an Ed25519 PKCS#8 private key".into()))
    }

    /// The private key file holds the PKCS#8 bytes in hex, one line.
    pub fn from_hex(text: &str) -> Result<Self, ReleaseError> {
        let der = hex::decode(text.trim()).map_err(|_| ReleaseError::Invalid("the private key file is not hex".into()))?;
        Self::from_pkcs8(&der)
    }

    pub fn public(&self) -> PublicKey {
        PublicKey(self.pair.public_key().as_ref().try_into().expect("Ed25519 public keys are 32 bytes"))
    }

    fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.pair.sign(msg).as_ref().to_vec()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKey(pub [u8; 32]);

impl PublicKey {
    /// A trusted key file holds the 32-byte public key in hex, one line (comments with `#`).
    pub fn from_hex(text: &str) -> Result<Self, ReleaseError> {
        let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
        let b = hex::decode(line).map_err(|_| ReleaseError::Invalid("a release public key is 64 hex digits".into()))?;
        Ok(Self(b.try_into().map_err(|_| ReleaseError::Invalid("a release public key is 64 hex digits".into()))?))
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn id(&self) -> String {
        key_id(&self.0)
    }

    fn verifies(&self, msg: &[u8], sig: &[u8]) -> bool {
        UnparsedPublicKey::new(&signature::ED25519, &self.0).verify(msg, sig).is_ok()
    }
}

/// First 8 bytes of SHA-256 of the public key, hex: names a key in manifests and logs.
pub fn key_id(public: &[u8; 32]) -> String {
    hex::encode(&Sha256::digest(public)[..8])
}

/// Every `*.pub` file in a folder: the release keys a station trusts.
pub fn trusted_keys(dir: &Path) -> Result<Vec<PublicKey>, ReleaseError> {
    let rd = std::fs::read_dir(dir).map_err(|e| io(format!("release keys folder {}", dir.display()), e))?;
    let mut keys = vec![];
    for e in rd {
        let p = e.map_err(|e| io(dir.display(), e))?.path();
        if p.extension().is_some_and(|x| x == "pub") {
            let text = std::fs::read_to_string(&p).map_err(|e| io(p.display(), e))?;
            keys.push(PublicKey::from_hex(&text).map_err(|e| ReleaseError::Invalid(format!("{}: {e}", p.display())))?);
        }
    }
    if keys.is_empty() {
        return Err(ReleaseError::Invalid(format!("no release keys (*.pub) in {}", dir.display())));
    }
    Ok(keys)
}

fn sha256_file(p: &Path) -> Result<(u64, String), ReleaseError> {
    let mut f = std::fs::File::open(p).map_err(|e| io(p.display(), e))?;
    let mut h = Sha256::new();
    let n = std::io::copy(&mut f, &mut h).map_err(|e| io(p.display(), e))?;
    Ok((n, hex::encode(h.finalize())))
}

/// Every regular file under `dir`, as sorted relative paths with forward slashes.
pub(crate) fn walk(dir: &Path) -> Result<Vec<String>, ReleaseError> {
    fn go(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), ReleaseError> {
        for e in std::fs::read_dir(dir).map_err(|e| io(dir.display(), e))? {
            let e = e.map_err(|e| io(dir.display(), e))?;
            let t = e.file_type().map_err(|e| io(e.to_string(), e))?;
            let p = e.path();
            if t.is_dir() {
                go(root, &p, out)?;
            } else if t.is_file() {
                let rel = p.strip_prefix(root).expect("under root");
                let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                out.push(parts.join("/"));
            } else {
                return Err(ReleaseError::Invalid(format!("{}: links are not allowed in a release", p.display())));
            }
        }
        Ok(())
    }
    let mut out = vec![];
    go(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// A manifest path is relative, with no `..`, no drive or root, and only plain names.
pub(crate) fn safe_path(root: &Path, rel: &str) -> Result<PathBuf, ReleaseError> {
    let bad = || ReleaseError::Tampered(format!("unsafe path {rel:?}"));
    if rel.is_empty() || rel.contains('\\') || rel.contains(':') {
        return Err(bad());
    }
    let p = Path::new(rel);
    if !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(bad());
    }
    Ok(root.join(p))
}

/// Version numbers are `MAJOR.MINOR.PATCH`, optionally `-suffix`; compared numerically.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.split('-').next()?;
    let mut it = core.split('.').map(|n| n.parse::<u64>().ok());
    let r = (it.next()??, it.next()??, it.next()??);
    if it.next().is_some() || v.contains(['/', '\\', ' ']) || v.contains("..") {
        return None;
    }
    Some(r)
}

/// Pack `src` (the built station files, including CHANGELOG.md and TEST-REPORT.txt) into a
/// signed release at `out`, which must not exist yet.
pub fn pack(src: &Path, version: &str, commit: Option<&str>, key: &SigningKey, out: &Path, now_utc_ms: u64) -> Result<Manifest, ReleaseError> {
    pack_as(FORMAT, &[CHANGELOG, TEST_REPORT], src, version, commit, key, out, now_utc_ms)
}

/// [`pack`] for another kind of signed package (offline maps use `skywin-map`), with the files
/// that kind requires at the top of `src`. A package of one format never verifies as another.
#[allow(clippy::too_many_arguments)]
pub fn pack_as(
    format: &str,
    required_files: &[&str],
    src: &Path,
    version: &str,
    commit: Option<&str>,
    key: &SigningKey,
    out: &Path,
    now_utc_ms: u64,
) -> Result<Manifest, ReleaseError> {
    if parse_version(version).is_none() {
        return Err(ReleaseError::Invalid(format!("version {version:?} is not MAJOR.MINOR.PATCH")));
    }
    if out.exists() {
        return Err(ReleaseError::Invalid(format!("{} already exists", out.display())));
    }
    let names = walk(src)?;
    for required in required_files {
        if !names.iter().any(|n| n == required) {
            return Err(ReleaseError::Invalid(format!("a release needs {required} at the top of {}", src.display())));
        }
    }
    let files_dir = out.join(FILES);
    let mut files = vec![];
    for n in &names {
        let from = safe_path(src, n)?;
        let to = safe_path(&files_dir, n)?;
        std::fs::create_dir_all(to.parent().expect("has a parent")).map_err(|e| io(to.display(), e))?;
        std::fs::copy(&from, &to).map_err(|e| io(from.display(), e))?;
        let (size, sha256) = sha256_file(&to)?;
        files.push(FileEntry { path: n.clone(), size, sha256 });
    }
    let m = Manifest {
        format: format.into(),
        format_version: FORMAT_VERSION,
        version: version.into(),
        commit: commit.map(str::to_string),
        created_utc_ms: now_utc_ms,
        key_id: key.public().id(),
        files,
    };
    let text = serde_json::to_vec_pretty(&m).expect("serialisable");
    std::fs::write(out.join(MANIFEST), &text).map_err(|e| io(MANIFEST, e))?;
    std::fs::write(out.join(SIGNATURE), hex::encode(key.sign(&text))).map_err(|e| io(SIGNATURE, e))?;
    Ok(m)
}

/// Check a package: the manifest's signature by one of `trusted`, then every file's size and
/// hash, and no file that the manifest does not list.
pub fn verify(pkg: &Path, trusted: &[PublicKey]) -> Result<Manifest, ReleaseError> {
    verify_as(FORMAT, pkg, trusted)
}

/// [`verify`] for a package of the given format.
pub fn verify_as(format: &str, pkg: &Path, trusted: &[PublicKey]) -> Result<Manifest, ReleaseError> {
    let text = std::fs::read(pkg.join(MANIFEST)).map_err(|e| io(pkg.join(MANIFEST).display(), e))?;
    let sig_text = std::fs::read_to_string(pkg.join(SIGNATURE)).map_err(|e| io(pkg.join(SIGNATURE).display(), e))?;
    let sig = hex::decode(sig_text.trim()).map_err(|_| ReleaseError::BadSignature)?;
    if !trusted.iter().any(|k| k.verifies(&text, &sig)) {
        return Err(ReleaseError::BadSignature);
    }
    // Only now is the manifest's content trusted enough to read.
    let m: Manifest = serde_json::from_slice(&text).map_err(|e| ReleaseError::Invalid(format!("manifest: {e}")))?;
    if m.format != format || m.format_version != FORMAT_VERSION {
        return Err(ReleaseError::Invalid(format!("unsupported package format {} {}", m.format, m.format_version)));
    }
    if parse_version(&m.version).is_none() {
        return Err(ReleaseError::Invalid(format!("bad version {:?}", m.version)));
    }
    check_files(&pkg.join(FILES), &m)?;
    Ok(m)
}

/// Every listed file present with its size and hash, nothing else.
pub(crate) fn check_files(dir: &Path, m: &Manifest) -> Result<(), ReleaseError> {
    let present = walk(dir)?;
    let listed: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    if let Some(extra) = present.iter().find(|p| !listed.contains(&p.as_str())) {
        return Err(ReleaseError::Tampered(format!("{extra} is not in the manifest")));
    }
    for f in &m.files {
        let p = safe_path(dir, &f.path)?;
        if !p.is_file() {
            return Err(ReleaseError::Tampered(format!("{} is missing", f.path)));
        }
        let (size, sha) = sha256_file(&p)?;
        if size != f.size || sha != f.sha256 {
            return Err(ReleaseError::Tampered(format!("{} has changed", f.path)));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("skywin-release-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A built station: a binary, a web folder, the changelog and the test report.
    pub fn build(dir: &Path, version: &str) {
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("web/assets")).unwrap();
        std::fs::write(dir.join("bin/skywin-core.exe"), format!("core {version}")).unwrap();
        std::fs::write(dir.join("web/index.html"), "<html></html>").unwrap();
        std::fs::write(dir.join("web/assets/app.js"), "x()").unwrap();
        std::fs::write(dir.join(CHANGELOG), format!("## {version}\n- things\n")).unwrap();
        std::fs::write(dir.join(TEST_REPORT), "all passed\n").unwrap();
    }

    pub fn release(version: &str, key: &SigningKey) -> PathBuf {
        let src = tmp("src");
        build(&src, version);
        let out = tmp("out").join(format!("skywin-gcs-{version}"));
        pack(&src, version, Some("abc123"), key, &out, 1_700_000_000_000).unwrap();
        out
    }

    #[test]
    fn a_package_never_verifies_or_installs_as_another_format() {
        let (key, _) = SigningKey::generate().unwrap();
        let trusted = [key.public()];
        let software = release("1.0.0", &key);
        assert!(matches!(verify_as("skywin-map", &software, &trusted), Err(ReleaseError::Invalid(_))));

        let src = tmp("map-src");
        std::fs::write(src.join("map.json"), "{}").unwrap();
        let map = tmp("map-out").join("area-1.0.0");
        // The map format's own required files, not the release's.
        pack_as("skywin-map", &["map.json"], &src, "1.0.0", None, &key, &map, 1).unwrap();
        assert!(matches!(verify(&map, &trusted), Err(ReleaseError::Invalid(_))), "a map is not a software release");
        assert_eq!(verify_as("skywin-map", &map, &trusted).unwrap().format, "skywin-map");

        let root = tmp("root");
        assert!(install::Installer::new(&root, None).install(&map, &trusted, "admin", false, 1).is_err());
        let maps = install::Installer::new(&root, None).for_format("skywin-map");
        maps.install(&map, &trusted, "admin", false, 1).unwrap();
        assert_eq!(maps.current(&trusted).unwrap().0.version, "1.0.0");
        assert!(install::Installer::new(&root, None).current(&trusted).is_err());
    }

    #[test]
    fn a_packed_release_verifies() {
        let (key, der) = SigningKey::generate().unwrap();
        let pkg = release("1.0.0", &key);
        let m = verify(&pkg, &[key.public()]).unwrap();
        assert_eq!(m.version, "1.0.0");
        assert_eq!(m.key_id, key.public().id());
        assert_eq!(m.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["CHANGELOG.md", "TEST-REPORT.txt", "bin/skywin-core.exe", "web/assets/app.js", "web/index.html"]);
        // The key survives its hex file form.
        let again = SigningKey::from_hex(&hex::encode(der)).unwrap();
        assert_eq!(again.public(), key.public());
        assert_eq!(PublicKey::from_hex(&format!("# release key\n{}\n", key.public().to_hex())).unwrap(), key.public());
    }

    #[test]
    fn an_untrusted_key_or_any_change_is_refused() {
        let (key, _) = SigningKey::generate().unwrap();
        let (other, _) = SigningKey::generate().unwrap();
        let pkg = release("1.0.0", &key);
        assert!(matches!(verify(&pkg, &[other.public()]), Err(ReleaseError::BadSignature)));
        // A changed file.
        std::fs::write(pkg.join("files/bin/skywin-core.exe"), "evil").unwrap();
        assert!(matches!(verify(&pkg, &[key.public()]), Err(ReleaseError::Tampered(_))));
        std::fs::write(pkg.join("files/bin/skywin-core.exe"), "core 1.0.0").unwrap();
        verify(&pkg, &[key.public()]).unwrap();
        // An added file.
        std::fs::write(pkg.join("files/bin/extra.dll"), "x").unwrap();
        let e = verify(&pkg, &[key.public()]).unwrap_err().to_string();
        assert!(e.contains("extra.dll"), "{e}");
        std::fs::remove_file(pkg.join("files/bin/extra.dll")).unwrap();
        // A removed file.
        std::fs::remove_file(pkg.join("files/web/index.html")).unwrap();
        assert!(verify(&pkg, &[key.public()]).unwrap_err().to_string().contains("missing"));
        std::fs::write(pkg.join("files/web/index.html"), "<html></html>").unwrap();
        // An edited manifest (a hash swapped for the evil file's) breaks the signature.
        let text = std::fs::read_to_string(pkg.join(MANIFEST)).unwrap().replace("1.0.0", "9.0.0");
        std::fs::write(pkg.join(MANIFEST), text).unwrap();
        assert!(matches!(verify(&pkg, &[key.public()]), Err(ReleaseError::BadSignature)));
    }

    #[test]
    fn a_release_needs_its_changelog_test_report_and_a_version() {
        let (key, _) = SigningKey::generate().unwrap();
        let src = tmp("src");
        build(&src, "1.0.0");
        std::fs::remove_file(src.join(TEST_REPORT)).unwrap();
        let e = pack(&src, "1.0.0", None, &key, &tmp("o").join("p"), 0).unwrap_err().to_string();
        assert!(e.contains(TEST_REPORT), "{e}");
        build(&src, "1.0.0");
        for bad in ["1.0", "v1.0.0", "1.0.0.0", "../1.0.0", "1.x.0"] {
            assert!(pack(&src, bad, None, &key, &tmp("o").join("p"), 0).is_err(), "{bad}");
        }
        assert_eq!(parse_version("1.2.3-rc1"), Some((1, 2, 3)));
    }

    #[test]
    fn manifest_paths_cannot_escape() {
        let root = Path::new("root");
        for bad in ["../x", "/etc/passwd", "a/../../x", "C:/x", "a\\b", "", "./a"] {
            assert!(safe_path(root, bad).is_err(), "{bad}");
        }
        assert_eq!(safe_path(root, "web/index.html").unwrap(), root.join("web").join("index.html"));
    }
}
