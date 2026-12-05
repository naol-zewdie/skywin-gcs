//! Phase 6 end-to-end: signed updates and rollback on a station (SE-05).

mod common;
use common::*;
use skywin_proto::api::LinkRole;
use skywin_release::{pack, SigningKey, CHANGELOG, TEST_REPORT};
use std::path::{Path, PathBuf};

fn built(version: &str) -> PathBuf {
    let dir = tmp_dir("release-src");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(dir.join("bin/skywin-core.exe"), format!("core {version}")).unwrap();
    std::fs::write(dir.join("web/index.html"), format!("<title>{version}</title>")).unwrap();
    std::fs::write(dir.join(CHANGELOG), format!("## {version}\n")).unwrap();
    std::fs::write(dir.join(TEST_REPORT), "cargo test --workspace: ok\n").unwrap();
    dir
}

fn package(version: &str, key: &SigningKey) -> PathBuf {
    let out = tmp_dir("release-out").join(format!("skywin-gcs-{version}"));
    pack(&built(version), version, Some("0123abcd"), key, &out, 1).unwrap();
    out
}

fn update_events(data: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(data.join("audit.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|e| e["kind"] == "update")
        .map(|e| e["detail"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signed_updates_install_only_with_the_core_stopped_and_roll_back() {
    let (key, _) = SigningKey::generate().unwrap();
    let (stranger, _) = SigningKey::generate().unwrap();
    let keys = tmp_dir("release-keys");
    std::fs::write(keys.join("ci.pub"), key.public().to_hex()).unwrap();
    let root = tmp_dir("install-root");
    let mut cfg = config("update", vec![("radio", LinkRole::Primary, free_udp_port())]);
    cfg.release_keys_dir = keys.clone();

    // Nothing is installed while the core runs.
    let core = skywin_core::start(cfg.clone(), users()).await.unwrap();
    let e = skywin_core::update::install(&cfg, &root, &package("1.0.0", &key), "admin", false).unwrap_err();
    assert!(format!("{e:#}").contains("core is running"), "{e:#}");
    assert!(skywin_core::update::status(&root).unwrap().current.is_none());
    drop(core);

    // A stopped station (another data folder: the test's core keeps running in the background).
    let mut cfg = config("update-stopped", vec![("radio", LinkRole::Primary, free_udp_port())]);
    cfg.release_keys_dir = keys;
    let data = cfg.data_dir.clone();

    // A package signed by a key the station does not trust is refused, and audited.
    let e = skywin_core::update::install(&cfg, &root, &package("1.0.0", &stranger), "admin", false).unwrap_err();
    assert!(format!("{e:#}").contains("does not match any trusted release key"), "{e:#}");
    assert!(skywin_core::update::status(&root).unwrap().current.is_none());

    skywin_core::update::install(&cfg, &root, &package("1.0.0", &key), "admin", false).unwrap();
    // A package changed after signing is refused.
    let tampered = package("1.1.0", &key);
    std::fs::write(tampered.join("files/bin/skywin-core.exe"), "not what was signed").unwrap();
    let e = skywin_core::update::install(&cfg, &root, &tampered, "admin", false).unwrap_err();
    assert!(format!("{e:#}").contains("does not match its signed manifest"), "{e:#}");

    skywin_core::update::install(&cfg, &root, &package("1.1.0", &key), "admin", false).unwrap();
    let st = skywin_core::update::status(&root).unwrap();
    assert_eq!((st.current.as_deref(), st.previous.as_deref()), (Some("1.1.0"), Some("1.0.0")));
    let installed = root.join("versions/1.1.0/files/bin/skywin-core.exe");
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), "core 1.1.0");
    assert_eq!(skywin_core::update::root_of_exe(&installed).as_deref(), Some(root.as_path()));

    // Roll back to 1.0.0, which was kept whole.
    assert_eq!(skywin_core::update::rollback(&cfg, &root, "admin").unwrap(), "1.0.0");
    assert_eq!(skywin_core::update::status(&root).unwrap().current.as_deref(), Some("1.0.0"));

    // The kept version changed on disk: rolling forward onto it is refused.
    std::fs::write(root.join("versions/1.1.0/files/web/index.html"), "changed").unwrap();
    let e = skywin_core::update::rollback(&cfg, &root, "admin").unwrap_err();
    assert!(format!("{e:#}").contains("web/index.html has changed"), "{e:#}");
    assert_eq!(skywin_core::update::status(&root).unwrap().current.as_deref(), Some("1.0.0"));

    // The audit log, still an intact chain, has every step.
    let events = update_events(&data);
    let kinds: Vec<&str> = events.iter().map(|e| e["event"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["install_refused", "installed", "install_refused", "installed", "rolled_back", "rollback_refused"]);
    assert_eq!(events[3]["version"], "1.1.0");
    assert_eq!(events[3]["from"], "1.0.0");
    assert_eq!(events[3]["release_key"], key.public().id());
    assert_eq!(events[4]["from"], "1.1.0");
    skywin_recorder::verify(&data.join("audit.jsonl")).unwrap();
}
