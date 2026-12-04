//! `skywin-release`: the release tools used in CI and by whoever holds the release key.
//! Installing on a station is `skywin-core update`, run by an admin there.

use clap::{Parser, Subcommand};
use skywin_release::{pack, trusted_keys, verify, SigningKey};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "skywin-release", version, about = "Skywin GCS signed release packages (SE-05)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Make a release key pair. Keep the private key in CI's secret store or offline; put the
    /// public key in each station's config/release-keys folder.
    Keygen {
        /// Private key file to write (PKCS#8, hex).
        #[arg(long)]
        private: PathBuf,
        /// Public key file to write (hex).
        #[arg(long)]
        public: PathBuf,
    },
    /// Pack and sign a built station folder (which must hold CHANGELOG.md and TEST-REPORT.txt).
    Pack {
        #[arg(long)]
        from: PathBuf,
        #[arg(long)]
        version: String,
        #[arg(long)]
        commit: Option<String>,
        /// Private key file; or set SKYWIN_RELEASE_KEY to its contents.
        #[arg(long)]
        key: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
    /// Check a package's signature and files.
    Verify {
        package: PathBuf,
        /// Folder of trusted public keys (*.pub).
        #[arg(long, default_value = "config/release-keys")]
        keys: PathBuf,
    },
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().cmd {
        Cmd::Keygen { private, public } => {
            for p in [&private, &public] {
                if p.exists() {
                    anyhow::bail!("{} already exists", p.display());
                }
            }
            let (key, der) = SigningKey::generate()?;
            std::fs::write(&private, hex::encode(der))?;
            let pubkey = key.public();
            std::fs::write(&public, format!("# Skywin GCS release key {}\n{}\n", pubkey.id(), pubkey.to_hex()))?;
            println!("release key {} written; keep {} secret", pubkey.id(), private.display());
        }
        Cmd::Pack { from, version, commit, key, out } => {
            let text = match key {
                Some(p) => std::fs::read_to_string(&p)?,
                None => std::env::var("SKYWIN_RELEASE_KEY").map_err(|_| anyhow::anyhow!("give --key or set SKYWIN_RELEASE_KEY"))?,
            };
            let key = SigningKey::from_hex(&text)?;
            let m = pack(&from, &version, commit.as_deref(), &key, &out, skywin_release_now())?;
            println!("packed {} ({} files), signed by release key {}", m.version, m.files.len(), m.key_id);
        }
        Cmd::Verify { package, keys } => {
            let m = verify(&package, &trusted_keys(&keys)?)?;
            println!("{} verified: {} files, signed by release key {}, commit {}", m.version, m.files.len(), m.key_id, m.commit.as_deref().unwrap_or("—"));
        }
    }
    Ok(())
}

fn skywin_release_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
