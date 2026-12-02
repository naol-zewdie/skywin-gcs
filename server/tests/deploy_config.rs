//! The container configuration (deploy/server.yaml) must stay loadable as the server changes.

use skywin_server::Config;
use std::path::Path;

#[test]
fn deploy_config_loads_and_takes_the_database_url_from_the_environment() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy/server.yaml");
    // SAFETY: this test binary runs only this test, so no other thread reads the environment.
    unsafe { std::env::set_var("SKYWIN_DATABASE_URL", "postgres://skywin:secret@db:5432/skywin") };
    let cfg = Config::load(&path).unwrap();
    assert_eq!(cfg.database_url, "postgres://skywin:secret@db:5432/skywin");
    assert!(cfg.tls.is_some(), "listens beyond localhost, so it needs tls");
    assert_eq!(cfg.flightlens.as_ref().unwrap().url, "http://flightlens:8000");
    assert_eq!(cfg.web_dir.as_deref(), Some(Path::new("/usr/share/skywin/ops")));
}
