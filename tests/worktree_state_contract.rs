#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::Path;

use shopify_theme_composer::dev::{
    WORKTREE_STATE_RELATIVE_PATH, load_or_create_worktree_state, parse_worktree_state,
    render_worktree_state, write_worktree_state,
};
use tempfile::TempDir;

const IDENTITY: &str = "0123456789abcdef0123456789abcdef";
const FIXTURE: &[u8] = include_bytes!("fixtures/dev_contract/worktree_v2.json");

fn state_path(root: &Path) -> std::path::PathBuf {
    root.join(WORKTREE_STATE_RELATIVE_PATH)
}

#[test]
fn tracked_v2_fixture_parses_validates_and_renders_exact_bytes() {
    let state = parse_worktree_state(FIXTURE).expect("parse tracked v2 fixture");

    assert_eq!(state.version(), 2);
    assert_eq!(state.id(), IDENTITY);
    assert_eq!(state.identity_prefix(), "0123456789abcdef");
    assert_eq!(state.environment_prefix(), "0123456789ab");
    assert_eq!(state.context_prefix(), "012345");
    assert_eq!(
        state.development_context(),
        "Development (012345-alpha-host)"
    );
    assert_eq!(state.ports().get("alpha-store"), Some(&49_321));
    assert_eq!(
        render_worktree_state(&state).expect("render state"),
        FIXTURE
    );
}

#[test]
fn parser_accepts_unknown_fields_but_rejects_trailing_or_invalid_contracts() {
    let with_unknown = br#"{
  "version": 2,
  "id": "0123456789abcdef0123456789abcdef",
  "development_context": "Development (012345-alpha-host)",
  "future": {"accepted": true},
  "ports": null
}
"#;
    let parsed = parse_worktree_state(with_unknown).expect("unknown fields remain accepted");
    assert!(parsed.ports().is_empty());
    assert!(
        !render_worktree_state(&parsed)
            .expect("render normalized state")
            .windows(b"ports".len())
            .any(|window| window == b"ports")
    );

    for (label, bytes) in [
        (
            "trailing",
            br#"{"version":2,"id":"0123456789abcdef0123456789abcdef","development_context":"Development (012345-alpha-host)"} {}"#.as_slice(),
        ),
        (
            "version",
            br#"{"version":1,"id":"0123456789abcdef0123456789abcdef","development_context":"Development (012345-alpha-host)"}"#.as_slice(),
        ),
        (
            "uppercase-id",
            br#"{"version":2,"id":"0123456789abcdef0123456789abcdeF","development_context":"Development (012345-alpha-host)"}"#.as_slice(),
        ),
        (
            "short-id",
            br#"{"version":2,"id":"0123456789abcdef","development_context":"Development (012345-alpha-host)"}"#.as_slice(),
        ),
        (
            "wrong-context-prefix",
            br#"{"version":2,"id":"0123456789abcdef0123456789abcdef","development_context":"Development (abcdef-alpha-host)"}"#.as_slice(),
        ),
        (
            "zero-port",
            br#"{"version":2,"id":"0123456789abcdef0123456789abcdef","development_context":"Development (012345-alpha-host)","ports":{"alpha-store":0}}"#.as_slice(),
        ),
        (
            "unsafe-store",
            br#"{"version":2,"id":"0123456789abcdef0123456789abcdef","development_context":"Development (012345-alpha-host)","ports":{"../alpha":9292}}"#.as_slice(),
        ),
    ] {
        let error = parse_worktree_state(bytes).expect_err(label);
        assert_eq!(error.category(), "dev-worktree-state-invalid", "{label}");
    }
}

#[test]
fn updating_ports_matches_fixture_and_replaces_existing_0600_file_atomically() {
    let temp = TempDir::new().expect("temp root");
    let root = temp.path();
    let mut state = parse_worktree_state(
        b"{\"version\":2,\"id\":\"0123456789abcdef0123456789abcdef\",\"development_context\":\"Development (012345-alpha-host)\"}",
    )
    .expect("synthetic no-ports state");
    let path = state_path(root);
    write_worktree_state(root, &state).expect("seed state");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("seed 0600 mode");
    let before = fs::symlink_metadata(&path).expect("prior state metadata");

    state.set_port("alpha-store", 49_321).expect("set port");
    write_worktree_state(root, &state).expect("write updated state");

    let after = fs::symlink_metadata(&path).expect("updated state metadata");
    assert_eq!(fs::read(&path).expect("read updated state"), FIXTURE);
    assert_eq!(after.mode() & 0o7777, 0o644);
    assert_ne!((before.dev(), before.ino()), (after.dev(), after.ino()));
}

#[test]
fn existing_state_parent_modes_are_not_normalized_by_the_writer() {
    let temp = TempDir::new().expect("temp root");
    let runtime = temp.path().join(".runtime");
    let shopify = runtime.join("shopify");
    fs::create_dir_all(&shopify).expect("state parents");
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o701)).expect("runtime mode");
    fs::set_permissions(&shopify, fs::Permissions::from_mode(0o710)).expect("shopify mode");
    let state = parse_worktree_state(
        b"{\"version\":2,\"id\":\"0123456789abcdef0123456789abcdef\",\"development_context\":\"Development (012345-alpha-host)\"}",
    )
    .expect("synthetic state");

    write_worktree_state(temp.path(), &state).expect("write state");

    assert_eq!(
        fs::symlink_metadata(&runtime)
            .expect("runtime metadata")
            .mode()
            & 0o7777,
        0o701
    );
    assert_eq!(
        fs::symlink_metadata(&shopify)
            .expect("shopify metadata")
            .mode()
            & 0o7777,
        0o710
    );
}

#[test]
fn state_and_parent_symlinks_nonregular_objects_and_corruption_fail_closed() {
    let outside = TempDir::new().expect("outside root");

    let temp = TempDir::new().expect("temp root");
    symlink(outside.path(), temp.path().join(".runtime")).expect("runtime symlink");
    let error = load_or_create_worktree_state(temp.path()).expect_err("ancestor symlink must fail");
    assert_eq!(error.category(), "dev-worktree-state-path-unsafe");
    assert!(
        fs::read_dir(outside.path())
            .expect("outside listing")
            .next()
            .is_none()
    );

    let temp = TempDir::new().expect("temp root");
    fs::create_dir_all(temp.path().join(".runtime/shopify")).expect("state parent");
    fs::write(outside.path().join("state.json"), FIXTURE).expect("outside state");
    symlink(outside.path().join("state.json"), state_path(temp.path())).expect("state symlink");
    let error = load_or_create_worktree_state(temp.path()).expect_err("state symlink must fail");
    assert_eq!(error.category(), "dev-worktree-state-path-unsafe");

    let temp = TempDir::new().expect("temp root");
    fs::create_dir_all(state_path(temp.path())).expect("directory at state path");
    let error = load_or_create_worktree_state(temp.path()).expect_err("nonregular state must fail");
    assert_eq!(error.category(), "dev-worktree-state-path-unsafe");

    let temp = TempDir::new().expect("temp root");
    fs::create_dir_all(temp.path().join(".runtime/shopify")).expect("state parent");
    fs::write(state_path(temp.path()), b"not json\n").expect("corrupt state");
    let error = load_or_create_worktree_state(temp.path()).expect_err("corrupt state must fail");
    assert_eq!(error.category(), "dev-worktree-state-invalid");
}
