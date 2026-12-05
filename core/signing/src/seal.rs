//! Keys are stored encrypted on stations (plan section 11, SE-03).
//!
//! - `os`: Windows data protection (DPAPI) for the account the core runs under. A copy of the
//!   key file is useless on another machine or account. The default on Windows.
//! - `passphrase`: a passphrase from an environment variable, stretched with Argon2id, and
//!   ChaCha20-Poly1305. For Linux stations and tests; the passphrase must not be stored next
//!   to the key file.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SealError {
    #[error("the signing keys cannot be opened: wrong passphrase, another machine or account, or a damaged key file")]
    Open,
    #[error("{0}")]
    Unavailable(String),
}

/// How keys are protected at rest.
pub enum Sealer {
    Os,
    Passphrase { key: Zeroizing<[u8; 32]> },
}

impl std::fmt::Debug for Sealer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Sealer::Os => "Sealer::Os",
            Sealer::Passphrase { .. } => "Sealer::Passphrase",
        })
    }
}

/// Argon2id parameters for the passphrase: 64 MiB, 3 passes.
fn stretch(passphrase: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, SealError> {
    let params = argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| SealError::Unavailable(e.to_string()))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    a.hash_password_into(passphrase.as_bytes(), salt, out.as_mut()).map_err(|e| SealError::Unavailable(e.to_string()))?;
    Ok(out)
}

impl Sealer {
    pub fn passphrase(passphrase: &str, salt: &[u8]) -> Result<Self, SealError> {
        if passphrase.chars().count() < 12 {
            return Err(SealError::Unavailable("the signing key passphrase must be at least 12 characters".into()));
        }
        Ok(Self::Passphrase { key: stretch(passphrase, salt)? })
    }

    pub fn os() -> Result<Self, SealError> {
        if cfg!(windows) {
            Ok(Self::Os)
        } else {
            Err(SealError::Unavailable("signing keys protected by the OS need Windows; use passphrase_env on this station".into()))
        }
    }

    pub fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, SealError> {
        match self {
            Sealer::Passphrase { key } => {
                let mut nonce = [0u8; 12];
                getrandom::getrandom(&mut nonce).map_err(|e| SealError::Unavailable(e.to_string()))?;
                let c = ChaCha20Poly1305::new(key.as_ref().into());
                let mut out = nonce.to_vec();
                out.extend(c.encrypt(Nonce::from_slice(&nonce), plain).map_err(|_| SealError::Open)?);
                Ok(out)
            }
            Sealer::Os => os::protect(plain),
        }
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, SealError> {
        match self {
            Sealer::Passphrase { key } => {
                if sealed.len() < 12 + 16 {
                    return Err(SealError::Open);
                }
                let c = ChaCha20Poly1305::new(key.as_ref().into());
                c.decrypt(Nonce::from_slice(&sealed[..12]), &sealed[12..]).map(Zeroizing::new).map_err(|_| SealError::Open)
            }
            Sealer::Os => os::unprotect(sealed),
        }
    }
}

#[cfg(windows)]
mod os {
    use super::SealError;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    use zeroize::Zeroizing;

    /// Bound to this purpose: another program's DPAPI data does not open as ours.
    const ENTROPY: &[u8] = b"skywin-gcs mavlink signing keys v1";

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 }
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, SealError> {
        let (input, entropy) = (blob(plain), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: the input blobs point at live slices for the call; DPAPI allocates `out`,
        // which is copied and then freed with LocalFree as documented.
        let ok = unsafe {
            CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return Err(SealError::Unavailable(format!("Windows data protection failed: {}", std::io::Error::last_os_error())));
        }
        // SAFETY: on success `out` holds cbData bytes allocated by DPAPI.
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
        unsafe { LocalFree(out.pbData as _) };
        Ok(v)
    }

    pub fn unprotect(sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, SealError> {
        let (input, entropy) = (blob(sealed), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: as in `protect`.
        let ok = unsafe {
            CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return Err(SealError::Open);
        }
        // SAFETY: on success `out` holds cbData bytes allocated by DPAPI; wipe before freeing.
        let v = unsafe {
            let s = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let v = Zeroizing::new(s.to_vec());
            zeroize::Zeroize::zeroize(s);
            LocalFree(out.pbData as _);
            v
        };
        Ok(v)
    }
}

#[cfg(not(windows))]
mod os {
    use super::SealError;
    pub fn protect(_: &[u8]) -> Result<Vec<u8>, SealError> {
        Err(SealError::Unavailable("OS key protection needs Windows".into()))
    }
    pub fn unprotect(_: &[u8]) -> Result<zeroize::Zeroizing<Vec<u8>>, SealError> {
        Err(SealError::Unavailable("OS key protection needs Windows".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passphrase_round_trip_and_wrong_passphrase() {
        let s = Sealer::passphrase("correct horse battery", b"salt-salt-salt-1").unwrap();
        let sealed = s.seal(b"secret key bytes").unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"secret"), "the plain text is not in the sealed bytes");
        assert_eq!(s.open(&sealed).unwrap().as_slice(), b"secret key bytes");
        let wrong = Sealer::passphrase("wrong horse battery", b"salt-salt-salt-1").unwrap();
        assert_eq!(wrong.open(&sealed).unwrap_err(), SealError::Open);
        let other_salt = Sealer::passphrase("correct horse battery", b"salt-salt-salt-2").unwrap();
        assert_eq!(other_salt.open(&sealed).unwrap_err(), SealError::Open);
        let mut damaged = sealed.clone();
        damaged[20] ^= 1;
        assert_eq!(s.open(&damaged).unwrap_err(), SealError::Open);
        assert!(Sealer::passphrase("short", b"salt").is_err(), "short passphrases are refused");
    }

    #[cfg(windows)]
    #[test]
    fn os_protection_round_trip() {
        let s = Sealer::os().unwrap();
        let sealed = s.seal(b"secret key bytes").unwrap();
        assert_eq!(s.open(&sealed).unwrap().as_slice(), b"secret key bytes");
        let mut damaged = sealed.clone();
        let n = damaged.len();
        damaged[n - 5] ^= 1;
        assert_eq!(s.open(&damaged).unwrap_err(), SealError::Open);
    }
}
