use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use shopify_theme_composer::deploy::readback::{
    PullOptions, ReadbackFilesystem, ReadbackMetadata, ShopifyProcessError,
    SystemReadbackFilesystem, ThemePullCommand, ThemePullRunner, clean_readback_path,
    compare_readback_bytes, go_duration_string, result_from_target, shopify_json_source_bytes,
    verify_theme_pull_with,
};
use shopify_theme_composer::deploy::target::{Target, TargetProcessContext};

const ROOT: &str = "/synthetic/readback-root";
const DIST: &str = "/synthetic/dist";

fn files(values: &[(&str, &[u8])]) -> BTreeMap<String, Vec<u8>> {
    values
        .iter()
        .map(|(path, body)| ((*path).to_owned(), body.to_vec()))
        .collect()
}

fn options(paths: &[&str]) -> PullOptions {
    PullOptions {
        store: "example.myshopify.com".to_owned(),
        theme_id: "100000000001".to_owned(),
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        dist_root: None,
        expected_files: None,
        expected_missing_paths: Vec::new(),
    }
}

#[derive(Clone, Debug)]
enum Entry {
    Directory,
    Bytes(Vec<u8>),
    Unreadable,
}

#[derive(Default)]
struct FakeFilesystem {
    entries: BTreeMap<PathBuf, Entry>,
    events: Vec<String>,
    create_error: bool,
    cleanup_error: bool,
    temp_root_present: bool,
}

impl FakeFilesystem {
    fn pulled(mut self, path: &str, body: &[u8]) -> Self {
        self.entries
            .insert(Path::new(ROOT).join(path), Entry::Bytes(body.to_vec()));
        self
    }

    fn dist(mut self, path: &str, body: &[u8]) -> Self {
        self.entries
            .insert(Path::new(DIST).join(path), Entry::Bytes(body.to_vec()));
        self
    }

    fn directory(mut self, path: &str) -> Self {
        self.entries
            .insert(Path::new(ROOT).join(path), Entry::Directory);
        self
    }

    fn unreadable(mut self, path: impl Into<PathBuf>) -> Self {
        self.entries.insert(path.into(), Entry::Unreadable);
        self
    }
}

impl ReadbackFilesystem for FakeFilesystem {
    fn create_temp_root(&mut self) -> io::Result<PathBuf> {
        self.events.push("temp:create".to_owned());
        if self.create_error {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
        } else {
            self.temp_root_present = true;
            Ok(PathBuf::from(ROOT))
        }
    }

    fn remove_temp_root(&mut self, path: &Path) -> io::Result<()> {
        self.events.push(format!("temp:cleanup:{}", path.display()));
        if self.cleanup_error {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
        } else {
            self.temp_root_present = false;
            Ok(())
        }
    }

    fn metadata(&mut self, path: &Path) -> io::Result<ReadbackMetadata> {
        self.events.push(format!("stat:{}", path.display()));
        match self.entries.get(path) {
            Some(Entry::Directory) => Ok(ReadbackMetadata::directory()),
            Some(Entry::Bytes(_) | Entry::Unreadable) => Ok(ReadbackMetadata::non_directory()),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "missing")),
        }
    }

    fn read(&mut self, path: &Path) -> io::Result<Vec<u8>> {
        self.events.push(format!("read:{}", path.display()));
        match self.entries.get(path) {
            Some(Entry::Bytes(body)) => Ok(body.clone()),
            Some(Entry::Unreadable) => {
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
            }
            Some(Entry::Directory) => Err(io::Error::new(io::ErrorKind::IsADirectory, "directory")),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "missing")),
        }
    }
}

#[derive(Default)]
struct FakeRunner {
    calls: Vec<ThemePullCommand>,
    error: Option<ShopifyProcessError>,
}

impl ThemePullRunner for FakeRunner {
    fn run_theme_pull(
        &mut self,
        _context: &TargetProcessContext,
        command: &ThemePullCommand,
    ) -> Result<Vec<u8>, ShopifyProcessError> {
        self.calls.push(command.clone());
        self.error.map_or_else(|| Ok(Vec::new()), Err)
    }
}

fn verify(
    options: PullOptions,
    runner: &mut FakeRunner,
    filesystem: &mut FakeFilesystem,
) -> Result<Vec<String>, String> {
    verify_theme_pull_with(
        options,
        &TargetProcessContext::background(),
        runner,
        filesystem,
    )
    .map_err(|error| error.to_string())
}

#[test]
fn validation_order_places_expected_missing_before_temp_and_requested_paths_after_temp() {
    let mut invalid_expected = options(&["assets/theme.js"]);
    invalid_expected.expected_missing_paths = vec!["../unsafe".to_owned()];
    let mut runner = FakeRunner::default();
    let mut filesystem = FakeFilesystem::default();
    let error = verify(invalid_expected, &mut runner, &mut filesystem)
        .expect_err("invalid expected missing path must fail");
    assert!(error.contains("unsafe readback path"));
    assert!(filesystem.events.is_empty());
    assert!(runner.calls.is_empty());

    let mut invalid_requested = options(&["../unsafe"]);
    invalid_requested.expected_files = Some(BTreeMap::new());
    let mut filesystem = FakeFilesystem::default();
    let error = verify(invalid_requested, &mut runner, &mut filesystem)
        .expect_err("invalid requested path must fail");
    assert!(error.contains("unsafe readback path"));
    assert_eq!(
        filesystem.events,
        ["temp:create", "temp:cleanup:/synthetic/readback-root"]
    );
    assert!(runner.calls.is_empty());

    let mut create_failure = FakeFilesystem {
        create_error: true,
        ..FakeFilesystem::default()
    };
    let error = verify(
        options(&["assets/theme.js"]),
        &mut runner,
        &mut create_failure,
    )
    .expect_err("temp creation failure must not register cleanup or start a child");
    assert!(error.contains("create readback temporary directory"));
    assert_eq!(create_failure.events, ["temp:create"]);
    assert!(runner.calls.is_empty());
}

#[test]
fn scalar_paths_authority_and_expected_missing_fail_in_the_source_order() {
    let mut runner = FakeRunner::default();
    let mut filesystem = FakeFilesystem::default();

    let mut all_invalid = options(&[]);
    all_invalid.store.clear();
    all_invalid.theme_id.clear();
    all_invalid.dist_root = Some(PathBuf::from(DIST));
    all_invalid.expected_files = Some(BTreeMap::new());
    assert_eq!(
        verify(all_invalid, &mut runner, &mut filesystem)
            .expect_err("store is first")
            .as_str(),
        "store is required"
    );

    let mut theme_before_paths = options(&[]);
    theme_before_paths.theme_id.clear();
    assert_eq!(
        verify(theme_before_paths, &mut runner, &mut filesystem)
            .expect_err("theme is second")
            .as_str(),
        "theme id is required"
    );

    let mut paths_before_authority = options(&[]);
    paths_before_authority.dist_root = Some(PathBuf::from(DIST));
    paths_before_authority.expected_files = Some(BTreeMap::new());
    assert_eq!(
        verify(paths_before_authority, &mut runner, &mut filesystem)
            .expect_err("paths are third")
            .as_str(),
        "at least one readback path is required"
    );

    let mut authority_before_expected = options(&["../requested"]);
    authority_before_expected.dist_root = Some(PathBuf::from(DIST));
    authority_before_expected.expected_files = Some(BTreeMap::new());
    authority_before_expected.expected_missing_paths = vec!["../missing".to_owned()];
    assert!(
        verify(authority_before_expected, &mut runner, &mut filesystem)
            .expect_err("authority is fourth")
            .contains("either dist root or frozen files")
    );
    assert!(runner.calls.is_empty());
    assert!(filesystem.events.is_empty());
}

#[test]
fn paths_clean_late_batch_once_and_preserve_present_duplicates() {
    let mut options = options(&[" assets//./theme.js ", "assets/./theme.js"]);
    options.expected_files = Some(files(&[("assets/theme.js", b"exact\n")]));
    let mut runner = FakeRunner::default();
    let mut filesystem = FakeFilesystem::default().pulled("assets/theme.js", b"exact\n");

    let verified = verify(options, &mut runner, &mut filesystem).expect("verify duplicate paths");

    assert_eq!(verified, ["assets/theme.js", "assets/theme.js"]);
    assert_eq!(runner.calls.len(), 1);
    assert_eq!(
        runner.calls[0].paths,
        ["assets/theme.js", "assets/theme.js"]
    );
    assert_eq!(
        runner.calls[0].argv(),
        [
            "theme",
            "pull",
            "--store",
            "example.myshopify.com",
            "--theme",
            "100000000001",
            "--only",
            "assets/theme.js",
            "--only",
            "assets/theme.js",
            "--path",
            ROOT,
            "--force",
        ]
    );
    assert_eq!(
        filesystem
            .events
            .iter()
            .filter(|event| event.starts_with("stat:"))
            .count(),
        2
    );
    assert_eq!(
        filesystem
            .events
            .iter()
            .filter(|event| event.starts_with("read:"))
            .count(),
        2
    );
}

#[test]
fn governed_missing_duplicate_fails_on_second_requested_occurrence() {
    let mut options = options(&["blocks/retired.liquid", "blocks/./retired.liquid"]);
    options.expected_files = Some(BTreeMap::new());
    options.expected_missing_paths = vec!["blocks/retired.liquid".to_owned()];
    let mut runner = FakeRunner::default();
    let mut filesystem = FakeFilesystem::default();

    let error = verify(options, &mut runner, &mut filesystem)
        .expect_err("second missing occurrence must be treated as present");

    assert!(error.contains("readback file missing"));
    assert_eq!(runner.calls.len(), 1);
    assert_eq!(
        filesystem
            .events
            .iter()
            .filter(|event| event.starts_with("stat:"))
            .count(),
        2
    );
}

#[test]
fn expected_missing_is_cleaned_rejects_duplicates_and_conflicts_with_raw_content_key() {
    let mut duplicate = options(&["blocks/a.liquid"]);
    duplicate.expected_missing_paths = vec![
        "blocks/a.liquid".to_owned(),
        " blocks/./a.liquid ".to_owned(),
    ];
    let mut runner = FakeRunner::default();
    let mut filesystem = FakeFilesystem::default();
    let error = verify(duplicate, &mut runner, &mut filesystem)
        .expect_err("cleaned missing duplicates must fail");
    assert!(error.contains("duplicate expected missing"));
    assert!(filesystem.events.is_empty());

    let mut conflict = options(&["blocks/a.liquid"]);
    conflict.expected_files = Some(files(&[("blocks/a.liquid", b"body")]));
    conflict.expected_missing_paths = vec![" blocks/./a.liquid ".to_owned()];
    let error = verify(conflict, &mut runner, &mut filesystem)
        .expect_err("cleaned missing path must conflict with exact raw content key");
    assert!(error.contains("both content and absence"));
    assert!(filesystem.events.is_empty());
}

#[test]
fn expected_files_presence_and_leftover_missing_are_intentionally_asymmetric() {
    let mut runner = FakeRunner::default();

    let mut no_authority_fs = FakeFilesystem::default().pulled("assets/b.js", b"remote");
    let verified = verify(options(&["assets/b.js"]), &mut runner, &mut no_authority_fs)
        .expect("None authority only checks non-directory existence");
    assert_eq!(verified, ["assets/b.js"]);
    assert_eq!(
        no_authority_fs
            .events
            .iter()
            .filter(|event| event.starts_with("read:"))
            .count(),
        0
    );

    let mut empty = options(&["assets/b.js"]);
    empty.expected_files = Some(BTreeMap::new());
    let mut empty_fs = FakeFilesystem::default().pulled("assets/b.js", b"remote");
    let error = verify(empty, &mut runner, &mut empty_fs)
        .expect_err("Some(empty) must require frozen content after pull");
    assert!(error.contains("frozen readback content missing"));

    let mut conflict = options(&["assets/b.js"]);
    conflict.dist_root = Some(PathBuf::from(DIST));
    conflict.expected_files = Some(BTreeMap::new());
    let mut conflict_fs = FakeFilesystem::default();
    let calls_before = runner.calls.len();
    let error = verify(conflict, &mut runner, &mut conflict_fs)
        .expect_err("dist and present frozen map must conflict even when empty");
    assert!(error.contains("either dist root or frozen files"));
    assert!(conflict_fs.events.is_empty());
    assert_eq!(runner.calls.len(), calls_before);

    let mut extra_present = options(&["assets/b.js"]);
    extra_present.expected_files = Some(files(&[
        ("assets/b.js", b"exact"),
        ("assets/c.js", b"ignored"),
    ]));
    let mut extra_present_fs = FakeFilesystem::default().pulled("assets/b.js", b"exact");
    assert_eq!(
        verify(extra_present, &mut runner, &mut extra_present_fs)
            .expect("extra expected present key is ignored"),
        ["assets/b.js"]
    );

    let mut leftover = options(&["assets/b.js"]);
    leftover.expected_files = Some(files(&[("assets/b.js", b"exact")]));
    leftover.expected_missing_paths = vec!["snippets/z.liquid".to_owned()];
    let mut leftover_fs = FakeFilesystem::default().pulled("assets/b.js", b"exact");
    let error = verify(leftover, &mut runner, &mut leftover_fs)
        .expect_err("unrequested expected missing path must fail after child and verification");
    assert!(error.contains("snippets/z.liquid"));
    assert!(
        leftover_fs
            .events
            .iter()
            .any(|event| event.starts_with("read:"))
    );
    assert_eq!(
        leftover_fs.events.last().map(String::as_str),
        Some("temp:cleanup:/synthetic/readback-root")
    );

    let mut sorted_leftover = options(&["assets/b.js"]);
    sorted_leftover.expected_files = Some(files(&[("assets/b.js", b"exact")]));
    sorted_leftover.expected_missing_paths =
        vec!["snippets/z.liquid".to_owned(), "blocks/a.liquid".to_owned()];
    let mut sorted_fs = FakeFilesystem::default().pulled("assets/b.js", b"exact");
    let error = verify(sorted_leftover, &mut runner, &mut sorted_fs)
        .expect_err("pending missing keys must be sorted after requested verification");
    assert!(error.ends_with("blocks/a.liquid, snippets/z.liquid"));
}

#[test]
fn frozen_present_keys_remain_raw_and_lookup_uses_cleaned_requested_path_late() {
    let mut options = options(&["assets/./theme.js"]);
    options.expected_files = Some(files(&[("assets/./theme.js", b"exact")]));
    let mut runner = FakeRunner::default();
    let mut filesystem = FakeFilesystem::default().pulled("assets/theme.js", b"exact");

    let error = verify(options, &mut runner, &mut filesystem)
        .expect_err("raw expected key must not be normalized before lookup");

    assert!(error.contains("frozen readback content missing for assets/theme.js"));
    assert_eq!(runner.calls.len(), 1);
}

#[test]
fn pull_scalar_gates_trim_only_for_blank_and_preserve_nonblank_raw_argv() {
    for (field, value) in [("store", "\u{3000}"), ("theme", "\u{00a0}")] {
        let mut options = options(&["assets/theme.js"]);
        if field == "store" {
            options.store = value.to_owned();
        } else {
            options.theme_id = value.to_owned();
        }
        let mut runner = FakeRunner::default();
        let mut filesystem = FakeFilesystem::default();
        let error = verify(options, &mut runner, &mut filesystem)
            .expect_err("Unicode whitespace-only scalar must fail before temp");
        assert!(error.contains("required"));
        assert!(runner.calls.is_empty());
        assert!(filesystem.events.is_empty());
    }

    let mut options = options(&["assets/theme.js"]);
    options.store = "\u{3000}example.myshopify.com\u{00a0}".to_owned();
    options.theme_id = "\u{2002}100000000001\u{2003}".to_owned();
    let mut runner = FakeRunner::default();
    let mut filesystem = FakeFilesystem::default().pulled("assets/theme.js", b"exists");
    verify(options.clone(), &mut runner, &mut filesystem).expect("spaced nonblank scalars pass");
    assert_eq!(runner.calls[0].store, options.store);
    assert_eq!(runner.calls[0].theme_id, options.theme_id);
}

#[test]
fn requested_nul_reaches_exactly_one_process_start_attempt() {
    let mut runner = FakeRunner {
        calls: Vec::new(),
        error: Some(ShopifyProcessError::Start),
    };
    let mut filesystem = FakeFilesystem::default();
    let error = verify(options(&["assets/nul\0.js"]), &mut runner, &mut filesystem)
        .expect_err("NUL must fail at process start boundary");
    assert!(error.contains("shopify-cli-start-failed"));
    assert_eq!(runner.calls.len(), 1);
    assert_eq!(
        filesystem.events,
        ["temp:create", "temp:cleanup:/synthetic/readback-root"]
    );
}

#[test]
fn comparator_is_byte_exact_and_accepts_only_source_compatible_shopify_json_header() {
    let expected = b"{\"current\":{\"enabled\":true}}\n";
    assert!(compare_readback_bytes("assets/theme.js", expected, expected).is_ok());
    assert!(compare_readback_bytes("assets/theme.js", expected, b"different").is_err());

    let mut header = b"/* ------------------------------------------------------------\n".to_vec();
    header.extend_from_slice(b"IMPORTANT: The contents of this file are auto-generated. */\n\t");
    header.extend_from_slice(expected);
    for path in [
        "config/settings.json",
        "config/settings.JSON",
        "config/settings.Json",
        "config/settings.j\u{017f}on",
    ] {
        compare_readback_bytes(path, expected, &header)
            .expect("Unicode 15 EqualFold JSON extension uses header normalization");
    }
    assert!(compare_readback_bytes("config/settings.jzon", expected, &header).is_err());

    assert!(
        compare_readback_bytes(
            "templates/index.json",
            b"{\"a\":1,\"b\":2}",
            b"{\"b\":2,\"a\":1}",
        )
        .is_err()
    );
    assert!(
        shopify_json_source_bytes(b"/* operator note */{\"a\":1}").is_err(),
        "arbitrary comments are not transport headers"
    );
}

#[test]
fn go_json_valid_compatibility_preserves_duplicate_invalid_utf8_and_lone_surrogate_bytes() {
    let cases: [&[u8]; 3] = [
        br#"{"a":1,"a":2}"#,
        b"{\"raw\":\"\xff\"}",
        br#"{"surrogate":"\uD800"}"#,
    ];
    for bytes in cases {
        assert_eq!(
            shopify_json_source_bytes(bytes).expect("Go json.Valid-compatible input"),
            bytes
        );
        compare_readback_bytes("templates/value.json", bytes, bytes)
            .expect("same unusual valid bytes must compare exactly");
    }
    for invalid in [
        br#"{"a":1}{"b":2}"#.as_slice(),
        br#"{"a":1} trailing"#.as_slice(),
        br#"{"a":01}"#.as_slice(),
    ] {
        assert!(shopify_json_source_bytes(invalid).is_err());
    }
}

#[test]
fn shopify_json_header_and_exact_lexeme_matrix_rejects_every_broadened_form() {
    let body = b"{\"number\":1,\"enabled\":true}\n";
    let header = |prefix: &[u8], markers: &[u8], separator: &[u8], body: &[u8]| {
        let mut value = prefix.to_vec();
        value.extend_from_slice(b"/* ");
        value.extend_from_slice(markers);
        value.extend_from_slice(b" */");
        value.extend_from_slice(separator);
        value.extend_from_slice(body);
        value
    };
    let markers = b"------------------------------------------------------------ IMPORTANT: The contents of this file are auto-generated.";
    let accepted = header(b" \n", markers, b"\r\n\t ", body);
    assert_eq!(
        shopify_json_source_bytes(&accepted).expect("exact dual-marker first header"),
        body
    );

    let only_hyphens = header(
        b"",
        b"------------------------------------------------------------",
        b"\n",
        body,
    );
    let only_generated = header(
        b"",
        b"IMPORTANT: The contents of this file are auto-generated.",
        b"\n",
        body,
    );
    let non_first = header(b"x", markers, b"\n", body);
    let no_body = header(b"", markers, b"\n", b"");
    let vertical_tab_separator = header(b"", markers, b"\x0b", body);
    let mut repeated = header(b"", markers, b"\n", b"");
    repeated.extend_from_slice(&header(b"", markers, b"\n", body));
    for invalid in [
        only_hyphens,
        only_generated,
        non_first,
        no_body,
        vertical_tab_separator,
        repeated,
    ] {
        assert!(shopify_json_source_bytes(&invalid).is_err());
    }

    assert!(
        compare_readback_bytes(
            "templates/value.json",
            b"{\"number\":1}",
            b"{\"number\":1.0}",
        )
        .is_err()
    );
    assert!(
        compare_readback_bytes(
            "templates/value.json",
            b"{\"number\":1}\n",
            b" {\"number\":1}\n",
        )
        .is_err()
    );
    assert!(shopify_json_source_bytes(b"\x0b{\"number\":1}").is_err());

    let expected = b"{\"raw\":\"\xff\"}";
    let pulled = b"{\"raw\":\"\xfe\"}";
    assert!(compare_readback_bytes("templates/raw.json", expected, pulled).is_err());
}

#[test]
fn filesystem_order_is_stat_then_authority_reads_then_json_parse() {
    let mut frozen_options = options(&["templates/index.json"]);
    frozen_options.expected_files = Some(files(&[("templates/index.json", b"invalid")]));
    let mut runner = FakeRunner::default();
    let pulled = Path::new(ROOT).join("templates/index.json");
    let mut filesystem = FakeFilesystem::default().unreadable(pulled.clone());
    let error = verify(frozen_options, &mut runner, &mut filesystem)
        .expect_err("unreadable pulled file wins over invalid expected JSON");
    assert!(error.contains("read pulled file"));
    assert_eq!(
        filesystem.events,
        [
            "temp:create".to_owned(),
            format!("stat:{}", pulled.display()),
            format!("read:{}", pulled.display()),
            "temp:cleanup:/synthetic/readback-root".to_owned(),
        ]
    );

    let mut dist_options = options(&["templates/index.json"]);
    dist_options.dist_root = Some(PathBuf::from(DIST));
    let dist = Path::new(DIST).join("templates/index.json");
    let mut filesystem = FakeFilesystem::default()
        .unreadable(dist.clone())
        .unreadable(pulled.clone());
    let error = verify(dist_options, &mut runner, &mut filesystem)
        .expect_err("unreadable dist wins before pulled read");
    assert!(error.contains("read dist file"));
    assert_eq!(
        filesystem.events,
        [
            "temp:create".to_owned(),
            format!("stat:{}", pulled.display()),
            format!("read:{}", dist.display()),
            "temp:cleanup:/synthetic/readback-root".to_owned(),
        ]
    );
}

#[test]
fn directory_and_missing_contracts_are_distinct_and_cleanup_error_never_rewrites_outcome() {
    let mut runner = FakeRunner::default();
    let mut directory_fs = FakeFilesystem::default().directory("assets/theme.js");
    let error = verify(
        options(&["assets/theme.js"]),
        &mut runner,
        &mut directory_fs,
    )
    .expect_err("directory must fail present readback");
    assert!(error.contains("path is a directory"));
    assert!(
        !directory_fs.temp_root_present,
        "successful cleanup must clear the readback temp root state"
    );

    let mut deletion = options(&["blocks/retired.liquid"]);
    deletion.expected_files = Some(BTreeMap::new());
    deletion.expected_missing_paths = vec!["blocks/retired.liquid".to_owned()];
    let mut cleanup_error_fs = FakeFilesystem {
        cleanup_error: true,
        ..FakeFilesystem::default()
    };
    let verified = verify(deletion, &mut runner, &mut cleanup_error_fs)
        .expect("governed missing path passes even when best-effort cleanup fails");
    assert_eq!(verified, ["blocks/retired.liquid"]);
    assert!(
        cleanup_error_fs.temp_root_present,
        "ignored cleanup error may leave the readback temp root"
    );
    assert_eq!(
        cleanup_error_fs.events.last().map(String::as_str),
        Some("temp:cleanup:/synthetic/readback-root")
    );
}

#[test]
fn cleanup_error_does_not_rewrite_start_nonzero_or_cancelled_process_outcomes() {
    for (process, expected) in [
        (ShopifyProcessError::Start, "shopify-cli-start-failed"),
        (ShopifyProcessError::Exit(Some(29)), "status 29"),
        (ShopifyProcessError::Cancelled, "shopify-cli-cancelled"),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            error: Some(process),
        };
        let mut filesystem = FakeFilesystem {
            cleanup_error: true,
            ..FakeFilesystem::default()
        };
        let error = verify(options(&["assets/theme.js"]), &mut runner, &mut filesystem)
            .expect_err("process failure remains the operation result");
        assert!(error.contains(expected));
        assert_eq!(runner.calls.len(), 1);
        assert!(
            filesystem.temp_root_present,
            "cleanup failure must not be modeled as zero residue"
        );
        assert_eq!(
            filesystem.events,
            ["temp:create", "temp:cleanup:/synthetic/readback-root"]
        );
    }
}

#[test]
fn dist_readback_reads_dist_before_pulled_and_compares_exact_bytes() {
    let mut options = options(&["sections/header.liquid"]);
    options.dist_root = Some(PathBuf::from(DIST));
    let mut runner = FakeRunner::default();
    let mut filesystem = FakeFilesystem::default()
        .dist("sections/header.liquid", b"exact")
        .pulled("sections/header.liquid", b"exact");

    assert_eq!(
        verify(options, &mut runner, &mut filesystem).expect("dist seam exact bytes"),
        ["sections/header.liquid"]
    );
    let reads: Vec<_> = filesystem
        .events
        .iter()
        .filter(|event| event.starts_with("read:"))
        .cloned()
        .collect();
    assert_eq!(
        reads,
        [
            "read:/synthetic/dist/sections/header.liquid",
            "read:/synthetic/readback-root/sections/header.liquid",
        ]
    );
}

#[test]
fn result_from_target_uses_exact_empty_gates_and_preserves_whitespace() {
    let target = Target {
        store: "alpha-store".to_owned(),
        store_label: "Alpha".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        theme_id: " \t".to_owned(),
        theme_name: "\u{3000}".to_owned(),
        expected_name: String::new(),
        role: "unpublished".to_owned(),
        connected_branch: "deploy/dev/alpha-store".to_owned(),
        binding_matched: false,
        preview_url: " \n".to_owned(),
        editor_url: "\u{00a0}".to_owned(),
    };
    let result = result_from_target(&target, &["assets/theme.js".to_owned()])
        .expect("whitespace-only target evidence is not exact empty");
    assert_eq!(result.theme_id, target.theme_id);
    assert_eq!(result.theme_name, target.theme_name);
    assert_eq!(result.preview_url, target.preview_url);
    assert_eq!(result.editor_url, target.editor_url);

    let mut empty = target;
    empty.theme_id.clear();
    assert!(result_from_target(&empty, &["assets/theme.js".to_owned()]).is_err());
    assert!(result_from_target(&empty, &[]).is_err());
}

#[test]
fn readback_differential_child_entry() {
    let Some(root) = std::env::var_os("SHOPIFY_THEME_COMPOSER_READBACK_DIFF_INPUT") else {
        return;
    };
    let root = PathBuf::from(root);
    let paths = [
        "",
        ".",
        "./",
        " assets//./theme.js ",
        "blocks/../assets/theme.js",
        "../unsafe",
        "a/../../b",
        "/absolute/path",
        "assets/nul\0.js",
        "assets/back\\slash.js",
        "\u{3000}sections/header.liquid\u{00a0}",
    ];
    let path_results: Vec<_> = paths
        .iter()
        .map(|path| match clean_readback_path(path) {
            Ok(value) => serde_json::json!({"ok": true, "value": value}),
            Err(_) => serde_json::json!({"ok": false}),
        })
        .collect();
    let compare_paths = [
        "templates/duplicate.json",
        "templates/raw-invalid.json",
        "config/header.json",
        "templates/reordered.json",
        "templates/comment.json",
        "templates/both-invalid.json",
        "templates/pulled-invalid.json",
        "templates/fold.j\u{017f}on",
        "templates/control.jzon",
        "templates/surrogate.json",
        "templates/multiple.json",
    ];
    let comparisons: Vec<_> = compare_paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let expected = std::fs::read(root.join(format!("expected-{index}.bin")))
                .expect("read differential expected bytes");
            let pulled = std::fs::read(root.join(format!("pulled-{index}.bin")))
                .expect("read differential pulled bytes");
            match compare_readback_bytes(path, &expected, &pulled) {
                Ok(()) => serde_json::json!({"ok": true, "category": "passed"}),
                Err(error) => serde_json::json!({
                    "ok": false,
                    "category": readback_error_category(&error.to_string()),
                }),
            }
        })
        .collect();
    let durations = [
        0_i64,
        1,
        1_000,
        1_500,
        1_000_000,
        1_500_000,
        1_000_000_000,
        1_500_000_000,
        5_000_000_000,
        60_000_000_000,
        90_000_000_000,
        120_000_000_000,
        3_600_000_000_000,
    ]
    .map(go_duration_string);
    let result = serde_json::json!({
        "paths": path_results,
        "comparisons": comparisons,
        "durations": durations,
    });
    println!(
        "RUST_READBACK_MATRIX={}",
        serde_json::to_string(&result).expect("encode Rust readback matrix")
    );
}

fn readback_error_category(message: &str) -> &'static str {
    if message.contains("expected input is invalid") {
        "expected_invalid"
    } else if message.contains("pulled input is invalid") {
        "pulled_invalid"
    } else if message.contains("content mismatch") {
        "mismatch"
    } else {
        "other"
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
enum PostStatReplacement {
    InodeMatching,
    InodeUnreadable,
    AncestorMatching,
    AncestorUnreadable,
    SymlinkMatching,
    SymlinkUnreadable,
}

#[cfg(unix)]
impl PostStatReplacement {
    fn matching(self) -> bool {
        matches!(
            self,
            Self::InodeMatching | Self::AncestorMatching | Self::SymlinkMatching
        )
    }
}

#[cfg(unix)]
struct PostStatFilesystem {
    inner: SystemReadbackFilesystem,
    replacement: PostStatReplacement,
    root: Option<PathBuf>,
    replacements: usize,
}

#[cfg(unix)]
impl PostStatFilesystem {
    fn new(replacement: PostStatReplacement) -> Self {
        Self {
            inner: SystemReadbackFilesystem,
            replacement,
            root: None,
            replacements: 0,
        }
    }

    fn replace_after_stat(&mut self, pulled: &Path) -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let root = self.root.as_ref().expect("temp root exists before stat");
        match self.replacement {
            PostStatReplacement::InodeMatching | PostStatReplacement::InodeUnreadable => {
                std::fs::rename(pulled, root.join("detached-original"))?;
                if self.replacement.matching() {
                    std::fs::write(pulled, b"after-stat")?;
                } else {
                    std::fs::create_dir(pulled)?;
                }
            }
            PostStatReplacement::AncestorMatching | PostStatReplacement::AncestorUnreadable => {
                let ancestor = pulled.parent().expect("pulled path has an ancestor");
                std::fs::rename(ancestor, root.join("detached-ancestor"))?;
                std::fs::create_dir_all(ancestor)?;
                if self.replacement.matching() {
                    std::fs::write(pulled, b"after-stat")?;
                } else {
                    std::fs::create_dir(pulled)?;
                }
            }
            PostStatReplacement::SymlinkMatching | PostStatReplacement::SymlinkUnreadable => {
                std::fs::rename(pulled, root.join("detached-symlink-source"))?;
                let target = root.join("replacement-target");
                if self.replacement.matching() {
                    std::fs::write(&target, b"after-stat")?;
                }
                symlink(target, pulled)?;
            }
        }
        self.replacements += 1;
        Ok(())
    }
}

#[cfg(unix)]
impl ReadbackFilesystem for PostStatFilesystem {
    fn create_temp_root(&mut self) -> io::Result<PathBuf> {
        let root = self.inner.create_temp_root()?;
        self.root = Some(root.clone());
        Ok(root)
    }

    fn remove_temp_root(&mut self, path: &Path) -> io::Result<()> {
        self.inner.remove_temp_root(path)
    }

    fn metadata(&mut self, path: &Path) -> io::Result<ReadbackMetadata> {
        let metadata = self.inner.metadata(path)?;
        if self.replacements == 0 {
            self.replace_after_stat(path)?;
        }
        Ok(metadata)
    }

    fn read(&mut self, path: &Path) -> io::Result<Vec<u8>> {
        self.inner.read(path)
    }
}

#[cfg(unix)]
struct PostStatRunner;

#[cfg(unix)]
impl ThemePullRunner for PostStatRunner {
    fn run_theme_pull(
        &mut self,
        _context: &TargetProcessContext,
        command: &ThemePullCommand,
    ) -> Result<Vec<u8>, ShopifyProcessError> {
        let pulled = command.temp_root.join(&command.paths[0]);
        std::fs::create_dir_all(pulled.parent().expect("pulled path has a parent"))
            .expect("create pulled parent");
        std::fs::write(pulled, b"before-stat").expect("write original pulled file");
        Ok(Vec::new())
    }
}

#[cfg(unix)]
#[test]
fn successful_stat_does_not_bind_later_reads_to_the_observed_inode_ancestor_or_target() {
    for replacement in [
        PostStatReplacement::InodeMatching,
        PostStatReplacement::AncestorMatching,
        PostStatReplacement::SymlinkMatching,
        PostStatReplacement::InodeUnreadable,
        PostStatReplacement::AncestorUnreadable,
        PostStatReplacement::SymlinkUnreadable,
    ] {
        let mut configured = options(&["assets/theme.js"]);
        configured.expected_files = Some(files(&[("assets/theme.js", b"after-stat")]));
        let mut runner = PostStatRunner;
        let mut filesystem = PostStatFilesystem::new(replacement);
        let result = verify_theme_pull_with(
            configured,
            &TargetProcessContext::background(),
            &mut runner,
            &mut filesystem,
        );
        if replacement.matching() {
            assert_eq!(
                result.expect("matching post-stat replacement uses final read bytes"),
                ["assets/theme.js"]
            );
        } else {
            assert!(
                result
                    .expect_err("unreadable post-stat replacement must fail")
                    .to_string()
                    .contains("read pulled file")
            );
        }
        assert_eq!(filesystem.replacements, 1);
        assert!(
            !filesystem
                .root
                .as_ref()
                .expect("readback root was created")
                .exists()
        );
    }
}

#[cfg(unix)]
#[derive(Clone, Copy)]
enum HostMode {
    RegularSymlink,
    DanglingSymlink,
    Directory,
    DeviceSymlink,
    Missing,
    Cancelled,
}

#[cfg(unix)]
struct HostRunner {
    mode: HostMode,
    root: Option<PathBuf>,
}

#[cfg(unix)]
impl HostRunner {
    fn new(mode: HostMode) -> Self {
        Self { mode, root: None }
    }
}

#[cfg(unix)]
impl ThemePullRunner for HostRunner {
    fn run_theme_pull(
        &mut self,
        _context: &TargetProcessContext,
        command: &ThemePullCommand,
    ) -> Result<Vec<u8>, ShopifyProcessError> {
        use std::os::unix::fs::symlink;

        self.root = Some(command.temp_root.clone());
        let pulled = command.temp_root.join(&command.paths[0]);
        fs_create_parent(&pulled);
        match self.mode {
            HostMode::RegularSymlink => {
                let target = command.temp_root.join("regular-target");
                std::fs::write(&target, b"exact").expect("write regular symlink target");
                symlink(target, pulled).expect("create pulled regular symlink");
            }
            HostMode::DanglingSymlink => {
                symlink(command.temp_root.join("absent-target"), pulled)
                    .expect("create dangling pulled symlink");
            }
            HostMode::Directory => {
                std::fs::create_dir(&pulled).expect("create pulled directory");
            }
            HostMode::DeviceSymlink => {
                symlink("/dev/null", pulled).expect("create pulled device symlink");
            }
            HostMode::Missing => {}
            HostMode::Cancelled => return Err(ShopifyProcessError::Cancelled),
        }
        Ok(Vec::new())
    }
}

#[cfg(unix)]
fn fs_create_parent(path: &Path) {
    std::fs::create_dir_all(path.parent().expect("pulled parent")).expect("create pulled parent");
}

#[cfg(unix)]
fn verify_host(options: PullOptions, mode: HostMode) -> (Result<Vec<String>, String>, HostRunner) {
    let mut runner = HostRunner::new(mode);
    let result = verify_theme_pull_with(
        options,
        &TargetProcessContext::background(),
        &mut runner,
        &mut SystemReadbackFilesystem,
    )
    .map_err(|error| error.to_string());
    (result, runner)
}

#[cfg(unix)]
#[test]
fn host_stat_follows_symlinks_accepts_readable_non_directory_and_treats_dangling_as_missing() {
    let mut present = options(&["assets/theme.js"]);
    present.expected_files = Some(files(&[("assets/theme.js", b"exact")]));
    let (result, runner) = verify_host(present, HostMode::RegularSymlink);
    assert_eq!(
        result.expect("regular symlink follows to exact bytes"),
        ["assets/theme.js"]
    );
    assert!(!runner.root.expect("regular root").exists());

    let mut device = options(&["assets/empty.bin"]);
    device.expected_files = Some(files(&[("assets/empty.bin", b"")]));
    let (result, runner) = verify_host(device, HostMode::DeviceSymlink);
    assert_eq!(
        result.expect("followed readable character device is non-directory"),
        ["assets/empty.bin"]
    );
    assert!(!runner.root.expect("device root").exists());

    let mut deletion = options(&["blocks/retired.liquid"]);
    deletion.expected_files = Some(BTreeMap::new());
    deletion.expected_missing_paths = vec!["blocks/retired.liquid".to_owned()];
    let (result, runner) = verify_host(deletion, HostMode::DanglingSymlink);
    assert_eq!(
        result.expect("followed dangling symlink is governed missing"),
        ["blocks/retired.liquid"]
    );
    assert!(!runner.root.expect("dangling root").exists());
}

#[cfg(unix)]
#[test]
fn host_directory_missing_present_deletion_and_cancel_fail_closed_then_cleanup() {
    let (directory, directory_runner) =
        verify_host(options(&["assets/theme.js"]), HostMode::Directory);
    assert!(
        directory
            .expect_err("directory must fail")
            .contains("path is a directory")
    );
    assert!(!directory_runner.root.expect("directory root").exists());

    let (missing, missing_runner) = verify_host(options(&["assets/theme.js"]), HostMode::Missing);
    assert!(
        missing
            .expect_err("missing present file must fail")
            .contains("readback file missing")
    );
    assert!(!missing_runner.root.expect("missing root").exists());

    let mut deletion = options(&["blocks/retired.liquid"]);
    deletion.expected_files = Some(BTreeMap::new());
    deletion.expected_missing_paths = vec!["blocks/retired.liquid".to_owned()];
    let (present_deletion, present_deletion_runner) =
        verify_host(deletion, HostMode::RegularSymlink);
    assert!(
        present_deletion
            .expect_err("present governed deletion must fail")
            .contains("expected remote deletion")
    );
    assert!(
        !present_deletion_runner
            .root
            .expect("present deletion root")
            .exists()
    );

    let (cancelled, cancelled_runner) =
        verify_host(options(&["assets/theme.js"]), HostMode::Cancelled);
    assert!(
        cancelled
            .expect_err("cancelled child must fail")
            .contains("shopify-cli-cancelled")
    );
    assert!(!cancelled_runner.root.expect("cancelled root").exists());
}
