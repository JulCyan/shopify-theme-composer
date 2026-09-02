use std::io::Write;
use std::path::{Path, PathBuf};

use crate::external::shopify::{PullCommand, run_pull};

use super::hydration_root::{
    create_hydration_root, retained_runtime_error, validate_hydrated_runtime,
};
use super::prepare::plan_runtime_context;
use super::{DevError, DevOptions, DevPlan, DevWarning};

pub(super) struct HydrationInvocation {
    pub(super) project_root: PathBuf,
    pub(super) shopify_store: String,
    pub(super) runtime_root: PathBuf,
    #[cfg(test)]
    pub(super) command: Vec<String>,
}

pub(crate) fn run(
    options: DevOptions,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> Result<DevPlan, DevError> {
    run_with(options, stdout, stderr, super::prepare, |invocation| {
        let status = run_pull(&PullCommand::new(
            &invocation.project_root,
            &invocation.shopify_store,
            &invocation.runtime_root,
        ))
        .map_err(|error| {
            DevError::new(
                "dev-runtime-hydration-start-failed",
                format!("start Shopify theme pull: {error}"),
            )
        })?;
        Ok(status.code().unwrap_or(1))
    })
}

pub(super) fn run_with<O, E, P, H>(
    options: DevOptions,
    stdout: &mut O,
    stderr: &mut E,
    mut prepare: P,
    mut hydrate: H,
) -> Result<DevPlan, DevError>
where
    O: Write,
    E: Write,
    P: FnMut(DevOptions) -> Result<DevPlan, DevError>,
    H: FnMut(&HydrationInvocation) -> Result<i32, DevError>,
{
    let initial = plan_runtime_context(&options)?;
    let pulled = initial.hydration.is_required() && !options.dry_run;

    if pulled {
        let mut preliminary_options = options.clone();
        preliminary_options.dry_run = true;
        preliminary_options.json = false;
        let preliminary = prepare(preliminary_options)?;
        write_warning(preliminary.warning(), stderr)?;
        write_hydration_declaration(stdout, &options.store, &initial.runtime_root)?;

        let invocation = HydrationInvocation {
            project_root: initial.project_root.clone(),
            shopify_store: initial.shopify_store.clone(),
            runtime_root: initial.runtime_root.clone(),
            #[cfg(test)]
            command: initial.hydration.command().to_vec(),
        };
        let hydration_root = create_hydration_root(&initial.project_root, &initial.runtime_root)?;
        hydration_root.verify_empty_before_pull()?;
        match hydrate(&invocation) {
            Ok(0) => {}
            Ok(status) => {
                return Err(retained_runtime_error(
                    "dev-runtime-hydration-failed",
                    &initial.runtime_root,
                    format!("Shopify theme pull exited with status {status}"),
                )
                .with_exit_code(status));
            }
            Err(error) => {
                return Err(error.with_context(format!(
                    "partial local state at {} was retained; manually clean that runtime and retry",
                    initial.runtime_root.display()
                )));
            }
        }
        validate_hydrated_runtime(&hydration_root)?;
    }

    let mut final_plan = prepare(options).map_err(|error| {
        if pulled {
            error.with_context(format!(
                "pulled runtime {} and preliminary local artifacts were retained; manually inspect or clean that runtime and retry",
                initial.runtime_root.display()
            ))
        } else {
            error
        }
    })?;
    final_plan.retain_initial_hydration(&initial.hydration);
    write_warning(final_plan.warning(), stderr)?;
    Ok(final_plan)
}

fn write_hydration_declaration(
    output: &mut impl Write,
    store: &str,
    runtime_root: &Path,
) -> Result<(), DevError> {
    let declaration = format!(
        "runtime hydration: store={store} runtime={} required=true remote_read=true theme_selection=shopify-cli publish=false\n",
        runtime_root.display()
    );
    output.write_all(declaration.as_bytes()).map_err(|error| {
        DevError::new(
            "dev-output-failed",
            format!("write runtime hydration declaration: {error}"),
        )
    })?;
    output.flush().map_err(|error| {
        DevError::new(
            "dev-output-failed",
            format!("flush runtime hydration declaration: {error}"),
        )
    })
}

fn write_warning(warning: Option<&DevWarning>, output: &mut impl Write) -> Result<(), DevError> {
    let Some(warning) = warning else {
        return Ok(());
    };
    let recovery = warning
        .recovery_paths()
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(
        output,
        "warning: {}: {}; guidance={}; recovery_paths={recovery}",
        warning.category(),
        warning.context(),
        warning.guidance(),
    )
    .and_then(|()| output.flush())
    .map_err(|error| {
        DevError::new(
            "dev-output-failed",
            format!("write or flush dev warning: {error}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::io::{self, Write};
    use std::os::unix::fs::{FileTypeExt as _, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::rc::Rc;

    use serde_json::Value;

    use super::*;
    use crate::composition::materialize::materialize_preserving;
    use crate::composition::plan::{CompositionPurpose, inspect_composition_for_purpose};
    use crate::composition::tree::{TreeKind, freeze_tree};
    use crate::dev::{DevOptions, DevWarning, prepare, render_dev_plan_json};

    struct ProjectFixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
    }

    impl ProjectFixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("create orchestration fixture");
            let root = temp.path().canonicalize().expect("canonical fixture root");
            write(
                &root,
                "src/config/settings_schema.json",
                br#"[{"name":"theme_info","theme_name":"Synthetic Theme One","theme_author":"Synthetic Author","theme_version":"1.0.0"}]"#,
            );
            write(&root, "src/layout/theme.liquid", b"managed-before\n");
            write(
                &root,
                "stores/alpha-store/templates/product.json",
                br#"{"store":"alpha"}"#,
            );
            write(
                &root,
                "overlays/manifest.json",
                br#"{"version":2,"id":"synthetic-runtime","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
            );
            write(
                &root,
                "overlays/patches.json",
                br#"{"version":2,"patches":[]}"#,
            );
            write_registry(&root, "example.myshopify.com");
            let initialized = Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&root)
                .status()
                .expect("launch local git init");
            assert!(initialized.success(), "local git init must succeed");
            Self { _temp: temp, root }
        }

        fn options(&self, dry_run: bool) -> DevOptions {
            let mut options = DevOptions::try_parse_from([
                "dev",
                "--root",
                self.root.to_str().expect("UTF-8 fixture root"),
                "--store",
                "alpha-store",
            ])
            .expect("parse orchestration fixture options");
            options.dry_run = dry_run;
            options
        }

        fn runtime(&self) -> PathBuf {
            self.root.join(".runtime/shopify/alpha-store")
        }

        fn toml(&self) -> PathBuf {
            self.root.join("shopify.theme.toml")
        }
    }

    struct TraceWriter {
        bytes: Vec<u8>,
        wrote: bool,
        flushed: Rc<Cell<bool>>,
        events: Rc<RefCell<Vec<&'static str>>>,
        write_event: &'static str,
        flush_event: &'static str,
    }

    impl TraceWriter {
        fn new(flushed: Rc<Cell<bool>>, events: Rc<RefCell<Vec<&'static str>>>) -> Self {
            Self::named(flushed, events, "declaration-write", "declaration-flush")
        }

        fn named(
            flushed: Rc<Cell<bool>>,
            events: Rc<RefCell<Vec<&'static str>>>,
            write_event: &'static str,
            flush_event: &'static str,
        ) -> Self {
            Self {
                bytes: Vec::new(),
                wrote: false,
                flushed,
                events,
                write_event,
                flush_event,
            }
        }
    }

    impl Write for TraceWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if !self.wrote {
                self.events.borrow_mut().push(self.write_event);
                self.wrote = true;
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.events.borrow_mut().push(self.flush_event);
            self.flushed.set(true);
            Ok(())
        }
    }

    fn write(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture parent");
        fs::write(path, bytes).expect("write fixture file");
    }

    fn write_registry(root: &Path, shopify_store: &str) {
        write(
            root,
            "stores-config.yaml",
            format!(
                "meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/shopify\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: {shopify_store}\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n"
            )
            .as_bytes(),
        );
    }

    #[test]
    fn missing_live_creates_exact_empty_runtime_before_pull() {
        use std::os::unix::fs::PermissionsExt as _;

        let fixture = ProjectFixture::new();
        let runtime = fixture.runtime();
        assert!(!runtime.exists(), "fixture runtime unexpectedly exists");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        run_with(fixture.options(false), &mut stdout, &mut stderr, prepare, {
            let runtime = runtime.clone();
            move |invocation| {
                assert_eq!(invocation.runtime_root, runtime);
                let metadata = fs::symlink_metadata(&runtime)
                    .expect("Composer must create the exact runtime before pull");
                assert!(
                    metadata.file_type().is_dir(),
                    "pull did not receive a real directory"
                );
                assert_eq!(
                    metadata.permissions().mode() & 0o777,
                    0o755,
                    "runtime creation mode drifted"
                );
                assert_eq!(
                    fs::read_dir(&runtime).unwrap().count(),
                    0,
                    "pull did not receive an empty runtime"
                );
                for directory in [
                    runtime.parent().unwrap().parent().unwrap(),
                    runtime.parent().unwrap(),
                    runtime.as_path(),
                ] {
                    assert_eq!(
                        fs::symlink_metadata(directory)
                            .unwrap()
                            .permissions()
                            .mode()
                            & 0o777,
                        0o755,
                        "created directory mode drifted: {}",
                        directory.display()
                    );
                }
                write(&runtime, "assets/pulled.js", b"pulled\n");
                Ok(0)
            }
        })
        .expect("hydration into the Composer-created root should complete");

        assert_eq!(
            fs::read(runtime.join("assets/pulled.js")).unwrap(),
            b"pulled\n"
        );
    }

    #[test]
    fn runtime_occupied_after_preliminary_prepare_stops_before_pull() {
        let fixture = ProjectFixture::new();
        let runtime = fixture.runtime();
        let pull_calls = Rc::new(Cell::new(0));
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        let error = run_with(
            fixture.options(false),
            &mut stdout,
            &mut stderr,
            {
                let runtime = runtime.clone();
                move |options| {
                    let preliminary = options.dry_run;
                    let plan = prepare(options)?;
                    if preliminary {
                        fs::create_dir_all(&runtime)
                            .expect("occupy initially missing runtime after preliminary Prepare");
                    }
                    Ok(plan)
                }
            },
            {
                let pull_calls = pull_calls.clone();
                move |_| {
                    pull_calls.set(pull_calls.get() + 1);
                    Ok(0)
                }
            },
        )
        .expect_err("a raced final runtime path must stop before Shopify");

        assert_eq!(error.category(), "dev-runtime-hydration-path-raced");
        assert_eq!(pull_calls.get(), 0);
        assert!(runtime.is_dir(), "raced path was destructively cleaned");
    }

    #[test]
    fn unsafe_ancestor_installed_after_preliminary_prepare_stops_before_pull() {
        let fixture = ProjectFixture::new();
        let external = fixture.root.join("external-runtime-target");
        fs::create_dir(&external).unwrap();
        let runtime_ancestor = fixture.root.join(".runtime");
        let pull_calls = Rc::new(Cell::new(0));
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        let error = run_with(
            fixture.options(false),
            &mut stdout,
            &mut stderr,
            {
                let runtime_ancestor = runtime_ancestor.clone();
                let external = external.clone();
                move |options| {
                    let preliminary = options.dry_run;
                    let plan = prepare(options)?;
                    if preliminary {
                        symlink(&external, &runtime_ancestor)
                            .expect("install unsafe runtime ancestor after preliminary Prepare");
                    }
                    Ok(plan)
                }
            },
            {
                let pull_calls = pull_calls.clone();
                move |_| {
                    pull_calls.set(pull_calls.get() + 1);
                    Ok(0)
                }
            },
        )
        .expect_err("a late symlink ancestor must stop before Shopify");

        assert_eq!(error.category(), "dev-runtime-hydration-path-unsafe");
        assert_eq!(pull_calls.get(), 0);
        assert!(
            fs::symlink_metadata(&runtime_ancestor)
                .unwrap()
                .file_type()
                .is_symlink(),
            "unsafe ancestor was destructively replaced"
        );
        assert!(fs::read_dir(&external).unwrap().next().is_none());
    }

    #[test]
    fn missing_live_uses_two_independent_prepares_and_final_state_except_initial_hydration() {
        let fixture = ProjectFixture::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let prepare_calls = Rc::new(RefCell::new(Vec::new()));
        let flushed = Rc::new(Cell::new(false));
        let mut stdout = TraceWriter::new(flushed.clone(), events.clone());
        let mut stderr = Vec::new();

        let plan = run_with(
            fixture.options(false),
            &mut stdout,
            &mut stderr,
            {
                let events = events.clone();
                let prepare_calls = prepare_calls.clone();
                move |options: DevOptions| {
                    events.borrow_mut().push(if options.dry_run {
                        "prepare-dry"
                    } else {
                        "prepare-live"
                    });
                    prepare_calls.borrow_mut().push(options.dry_run);
                    prepare(options)
                }
            },
            {
                let events = events.clone();
                let root = fixture.root.clone();
                let runtime = fixture.runtime();
                move |invocation: &HydrationInvocation| {
                    assert!(flushed.get(), "pull started before declaration flush");
                    events.borrow_mut().push("pull");
                    assert_eq!(invocation.project_root, root);
                    assert_eq!(invocation.runtime_root, runtime);
                    assert_eq!(
                        invocation.command,
                        [
                            "theme",
                            "pull",
                            "--store",
                            "example.myshopify.com",
                            "--path",
                            runtime.to_str().unwrap(),
                            "--no-color",
                        ]
                    );
                    write(&runtime, "assets/unmanaged.js", b"pulled-unmanaged\n");
                    write(&runtime, "layout/theme.liquid", b"pulled-stale\n");
                    write(&root, "src/layout/theme.liquid", b"managed-after\n");
                    write(
                        &root,
                        "src/config/settings_schema.json",
                        br#"[{"name":"theme_info","theme_name":"Synthetic Theme Two","theme_author":"Synthetic Author","theme_version":"1.0.0"}]"#,
                    );
                    write_registry(&root, "EXAMPLE.MYSHOPIFY.COM");
                    Ok(0)
                }
            },
        )
        .expect("fake status-zero pull should reach final Prepare");

        assert_eq!(*prepare_calls.borrow(), [true, false]);
        assert_eq!(
            *events.borrow(),
            [
                "prepare-dry",
                "declaration-write",
                "declaration-flush",
                "pull",
                "prepare-live",
            ]
        );
        assert_eq!(
            stdout.bytes,
            format!(
                "runtime hydration: store=alpha-store runtime={} required=true remote_read=true theme_selection=shopify-cli publish=false\n",
                fixture.runtime().display()
            )
            .as_bytes()
        );
        assert!(stderr.is_empty());
        assert!(fixture.toml().is_file(), "preliminary Prepare omitted TOML");
        assert_eq!(
            fs::read(fixture.runtime().join("layout/theme.liquid")).unwrap(),
            b"managed-after\n"
        );
        assert_eq!(
            fs::read(fixture.runtime().join("assets/unmanaged.js")).unwrap(),
            b"pulled-unmanaged\n"
        );

        let json: Value = serde_json::from_str(
            &render_dev_plan_json(&plan).expect("render final orchestration Plan"),
        )
        .expect("parse final orchestration Plan");
        assert_eq!(json["shopify_store"], "EXAMPLE.MYSHOPIFY.COM");
        assert_eq!(
            json["overlay_evaluation"]["themeIdentity"]["name"],
            "Synthetic Theme Two"
        );
        assert_eq!(json["runtime_hydration_required"], true);
        assert_eq!(json["runtime_hydration_remote_read"], true);
        assert_eq!(
            json["runtime_hydration_command"],
            serde_json::json!([
                "theme",
                "pull",
                "--store",
                "example.myshopify.com",
                "--path",
                fixture.runtime(),
                "--no-color",
            ])
        );
        let merged = freeze_tree(&fixture.runtime(), TreeKind::Store)
            .expect("freeze final hydrated runtime");
        assert_eq!(
            json["materialized_root_sha256"],
            merged.root_sha256.expect("merged runtime root hash")
        );
        assert_eq!(
            json["overlay_evaluation"]["materializedRootSha256"],
            json["materialized_root_sha256"]
        );
    }

    #[test]
    fn preliminary_cleanup_warning_is_flushed_before_declaration_and_pull_then_discarded() {
        let fixture = ProjectFixture::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let prepare_calls = Rc::new(RefCell::new(Vec::new()));
        let warning_flushed = Rc::new(Cell::new(false));
        let declaration_flushed = Rc::new(Cell::new(false));
        let mut stdout = TraceWriter::new(declaration_flushed.clone(), events.clone());
        let mut stderr = TraceWriter::named(
            warning_flushed.clone(),
            events.clone(),
            "warning-write",
            "warning-flush",
        );
        let recovery = fixture.root.join(".runtime/shopify/warning-cleanup-proof");
        let warning_runtime = fixture.root.join(".runtime/warning-authority/alpha-store");

        let plan = run_with(
            fixture.options(false),
            &mut stdout,
            &mut stderr,
            {
                let prepare_calls = prepare_calls.clone();
                let root = fixture.root.clone();
                let recovery = recovery.clone();
                let warning_runtime = warning_runtime.clone();
                move |options: DevOptions| {
                    prepare_calls.borrow_mut().push(options.dry_run);
                    let inject_preliminary_warning = options.dry_run;
                    let mut plan = prepare(options)?;
                    if inject_preliminary_warning {
                        let immutable = inspect_composition_for_purpose(
                            &root,
                            "alpha-store",
                            CompositionPurpose::Dev,
                        )
                        .expect("inspect preliminary warning authority");
                        let outcome = materialize_preserving(&immutable, &warning_runtime)
                            .expect("construct committed preliminary warning outcome");
                        plan.warning = Some(DevWarning::published_cleanup(
                            outcome,
                            "synthetic preliminary cleanup context".to_owned(),
                            "inspect preliminary cleanup proof".to_owned(),
                            vec![recovery.clone()],
                        ));
                    }
                    Ok(plan)
                }
            },
            {
                let events = events.clone();
                let runtime = fixture.runtime();
                move |_| {
                    assert!(
                        warning_flushed.get(),
                        "pull started before preliminary warning flush"
                    );
                    assert!(
                        declaration_flushed.get(),
                        "pull started before hydration declaration flush"
                    );
                    assert_eq!(
                        *events.borrow(),
                        [
                            "warning-write",
                            "warning-flush",
                            "declaration-write",
                            "declaration-flush",
                        ]
                    );
                    events.borrow_mut().push("pull");
                    write(&runtime, "assets/pulled.js", b"pulled\n");
                    Ok(0)
                }
            },
        )
        .expect("preliminary cleanup warning must not stop hydration");

        assert_eq!(*prepare_calls.borrow(), [true, false]);
        assert_eq!(
            *events.borrow(),
            [
                "warning-write",
                "warning-flush",
                "declaration-write",
                "declaration-flush",
                "pull",
            ]
        );
        assert!(
            plan.warning().is_none(),
            "discarded preliminary warning leaked into final Plan"
        );
        let warning = String::from_utf8(stderr.bytes).unwrap();
        for expected in [
            "dev-runtime-published-cleanup",
            "synthetic preliminary cleanup context",
            "inspect preliminary cleanup proof",
            recovery.to_str().unwrap(),
        ] {
            assert!(warning.contains(expected), "warning={warning:?}");
        }
    }

    #[test]
    fn pull_start_and_nonzero_status_failures_retain_partial_state_and_skip_final_prepare() {
        for (label, expected) in [
            ("start", "synthetic start cause"),
            ("status-23", "status 23"),
            ("status-47", "status 47"),
        ] {
            let fixture = ProjectFixture::new();
            let prepare_calls = Rc::new(RefCell::new(Vec::new()));
            let flushed = Rc::new(Cell::new(false));
            let mut stdout = TraceWriter::new(flushed.clone(), Rc::new(RefCell::new(Vec::new())));
            let mut stderr = Vec::new();
            let runtime = fixture.runtime();

            let error = run_with(
                fixture.options(false),
                &mut stdout,
                &mut stderr,
                {
                    let prepare_calls = prepare_calls.clone();
                    move |options: DevOptions| {
                        prepare_calls.borrow_mut().push(options.dry_run);
                        prepare(options)
                    }
                },
                move |_| {
                    assert!(flushed.get(), "{label}: pull preceded declaration flush");
                    write(&runtime, "assets/partial.js", label.as_bytes());
                    match label {
                        "start" => Err(DevError::new(
                            "dev-runtime-hydration-start-failed",
                            "synthetic start cause",
                        )),
                        "status-23" => Ok(23),
                        "status-47" => Ok(47),
                        _ => unreachable!("literal test case"),
                    }
                },
            )
            .expect_err("failed pull must stop before final Prepare");

            assert_eq!(*prepare_calls.borrow(), [true], "{label}");
            assert!(
                fixture.toml().is_file(),
                "{label}: preliminary TOML missing"
            );
            assert_eq!(
                fs::read(fixture.runtime().join("assets/partial.js")).unwrap(),
                label.as_bytes(),
                "{label}: partial pull output was cleaned"
            );
            assert!(error.context().contains(expected), "{label}: {error}");
            assert!(
                error
                    .context()
                    .contains(fixture.runtime().to_str().unwrap()),
                "{label}: {error}"
            );
            assert!(error.context().contains("retained"), "{label}: {error}");
            assert!(
                error.context().contains("manually clean"),
                "{label}: {error}"
            );
            assert!(error.context().contains("retry"), "{label}: {error}");
        }
    }

    #[test]
    fn status_zero_requires_the_created_identity_and_a_regular_theme_file() {
        for kind in [
            "missing",
            "empty",
            "file",
            "symlink",
            "fifo",
            "replaced-directory",
        ] {
            let fixture = ProjectFixture::new();
            let prepare_calls = Rc::new(RefCell::new(Vec::new()));
            let runtime = fixture.runtime();
            let root = fixture.root.clone();
            let flushed = Rc::new(Cell::new(false));
            let mut stdout = TraceWriter::new(flushed.clone(), Rc::new(RefCell::new(Vec::new())));
            let mut stderr = Vec::new();

            let error = run_with(
                fixture.options(false),
                &mut stdout,
                &mut stderr,
                {
                    let prepare_calls = prepare_calls.clone();
                    move |options: DevOptions| {
                        prepare_calls.borrow_mut().push(options.dry_run);
                        prepare(options)
                    }
                },
                move |_| {
                    assert!(flushed.get(), "{kind}: pull preceded declaration flush");
                    assert!(runtime.is_dir(), "{kind}: Composer did not create runtime");
                    match kind {
                        "missing" => fs::remove_dir(&runtime).unwrap(),
                        "empty" => {}
                        "file" => {
                            fs::remove_dir(&runtime).unwrap();
                            write(&root, ".runtime/shopify/alpha-store", b"file");
                        }
                        "symlink" => {
                            let target = root.join("synthetic-pulled-target");
                            fs::create_dir(&target).unwrap();
                            fs::remove_dir(&runtime).unwrap();
                            symlink(target, &runtime).unwrap();
                        }
                        "fifo" => {
                            fs::remove_dir(&runtime).unwrap();
                            create_fifo(&runtime);
                        }
                        "replaced-directory" => {
                            fs::remove_dir(&runtime).unwrap();
                            fs::create_dir(&runtime).unwrap();
                            write(&runtime, "assets/replacement.js", b"replacement\n");
                        }
                        _ => unreachable!("literal test case"),
                    }
                    Ok(0)
                },
            )
            .expect_err("status-zero invalid runtime must fail before final Prepare");

            assert_eq!(*prepare_calls.borrow(), [true], "{kind}");
            assert!(fixture.toml().is_file(), "{kind}: preliminary TOML missing");
            assert_eq!(error.category(), "dev-runtime-hydration-invalid", "{kind}");
            assert!(
                error
                    .context()
                    .contains(fixture.runtime().to_str().unwrap()),
                "{kind}: {error}"
            );
            assert!(error.context().contains("retained"), "{kind}: {error}");
            assert!(
                error.context().contains("manually clean"),
                "{kind}: {error}"
            );
            assert!(error.context().contains("retry"), "{kind}: {error}");
            match kind {
                "missing" => assert!(!fixture.runtime().exists()),
                "empty" => assert!(
                    fixture.runtime().is_dir()
                        && fs::read_dir(fixture.runtime()).unwrap().next().is_none()
                ),
                "file" => assert!(fixture.runtime().is_file()),
                "symlink" => assert!(
                    fs::symlink_metadata(fixture.runtime())
                        .unwrap()
                        .file_type()
                        .is_symlink()
                ),
                "fifo" => assert!(
                    fs::symlink_metadata(fixture.runtime())
                        .unwrap()
                        .file_type()
                        .is_fifo()
                ),
                "replaced-directory" => assert_eq!(
                    fs::read(fixture.runtime().join("assets/replacement.js")).unwrap(),
                    b"replacement\n"
                ),
                _ => unreachable!("literal test case"),
            }
        }
    }

    #[cfg(target_vendor = "apple")]
    fn create_fifo(path: &Path) {
        use std::ffi::CString;
        use std::os::raw::c_int;
        use std::os::unix::ffi::OsStrExt as _;

        unsafe extern "C" {
            fn mkfifo(path: *const i8, mode: u16) -> c_int;
        }

        let path = CString::new(path.as_os_str().as_bytes()).expect("FIFO path without NUL");
        // SAFETY: `path` is a live NUL-terminated pathname and the mode value is valid.
        let status = unsafe { mkfifo(path.as_ptr(), 0o600) };
        assert_eq!(
            status,
            0,
            "create FIFO fixture: {}",
            io::Error::last_os_error()
        );
    }

    #[cfg(not(target_vendor = "apple"))]
    fn create_fifo(path: &Path) {
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            path,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .expect("create FIFO fixture");
    }

    #[test]
    fn final_prepare_failure_retains_pulled_tree_and_preliminary_toml_with_retry_context() {
        let fixture = ProjectFixture::new();
        let prepare_calls = Rc::new(RefCell::new(Vec::new()));
        let runtime = fixture.runtime();
        let flushed = Rc::new(Cell::new(false));
        let mut stdout = TraceWriter::new(flushed.clone(), Rc::new(RefCell::new(Vec::new())));
        let mut stderr = Vec::new();

        let error = run_with(
            fixture.options(false),
            &mut stdout,
            &mut stderr,
            {
                let prepare_calls = prepare_calls.clone();
                move |options: DevOptions| {
                    prepare_calls.borrow_mut().push(options.dry_run);
                    if options.dry_run {
                        prepare(options)
                    } else {
                        Err(crate::dev::DevError::new(
                            "synthetic-final-failure",
                            "final composition failed",
                        ))
                    }
                }
            },
            move |_| {
                assert!(flushed.get(), "pull preceded declaration flush");
                write(&runtime, "assets/pulled.js", b"pulled\n");
                Ok(0)
            },
        )
        .expect_err("final Prepare error must remain terminal for this invocation");

        assert_eq!(*prepare_calls.borrow(), [true, false]);
        assert_eq!(error.category(), "synthetic-final-failure");
        assert!(error.context().contains("final composition failed"));
        assert!(
            error
                .context()
                .contains(fixture.runtime().to_str().unwrap()),
            "{error}"
        );
        assert!(error.context().contains("retained"), "{error}");
        assert!(error.context().contains("manually"), "{error}");
        assert!(error.context().contains("retry"), "{error}");
        assert!(fixture.toml().is_file(), "preliminary TOML was removed");
        assert_eq!(
            fs::read(fixture.runtime().join("assets/pulled.js")).unwrap(),
            b"pulled\n"
        );
    }

    #[test]
    fn wrong_store_suffix_is_rejected_only_after_toml_pull_and_retained_tree() {
        let fixture = ProjectFixture::new();
        let wrong_runtime = fixture.root.join(".runtime/shopify/not-the-store");
        let mut options = fixture.options(false);
        options.out = wrong_runtime.clone();
        let pull_calls = Rc::new(Cell::new(0));
        let flushed = Rc::new(Cell::new(false));
        let mut stdout = TraceWriter::new(flushed.clone(), Rc::new(RefCell::new(Vec::new())));
        let mut stderr = Vec::new();

        let error = run_with(options, &mut stdout, &mut stderr, prepare, {
            let pull_calls = pull_calls.clone();
            let wrong_runtime = wrong_runtime.clone();
            move |_| {
                assert!(flushed.get(), "pull preceded declaration flush");
                pull_calls.set(pull_calls.get() + 1);
                write(&wrong_runtime, "assets/pulled.js", b"pulled\n");
                Ok(0)
            }
        })
        .expect_err("final preserving Prepare must enforce the store suffix");

        assert_eq!(pull_calls.get(), 1);
        assert!(
            fixture.toml().is_file(),
            "preliminary TOML was not retained"
        );
        assert_eq!(
            fs::read(wrong_runtime.join("assets/pulled.js")).unwrap(),
            b"pulled\n"
        );
        assert!(
            error
                .context()
                .contains("output must end with the evaluated store"),
            "{error}"
        );
        assert!(
            error.context().contains(wrong_runtime.to_str().unwrap()),
            "{error}"
        );
        assert!(error.context().contains("retained"), "{error}");
        assert!(error.context().contains("manually"), "{error}");
        assert!(error.context().contains("retry"), "{error}");
    }

    #[test]
    fn dry_and_existing_runtime_matrix_calls_one_final_prepare_and_zero_pull() {
        for (label, dry_run, existing) in [
            ("missing-dry", true, false),
            ("existing-dry", true, true),
            ("existing-live", false, true),
        ] {
            let fixture = ProjectFixture::new();
            if existing {
                write(&fixture.runtime(), "assets/unmanaged.js", label.as_bytes());
            }
            let prepare_calls = Rc::new(RefCell::new(Vec::new()));
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();

            let plan = run_with(
                fixture.options(dry_run),
                &mut stdout,
                &mut stderr,
                {
                    let prepare_calls = prepare_calls.clone();
                    move |options: DevOptions| {
                        prepare_calls.borrow_mut().push(options.dry_run);
                        prepare(options)
                    }
                },
                |_| panic!("{label}: pull must not be invoked"),
            )
            .expect("matrix row must complete local orchestration");

            assert_eq!(*prepare_calls.borrow(), [dry_run], "{label}");
            assert!(
                stdout.is_empty(),
                "{label}: unexpected hydration declaration"
            );
            assert!(stderr.is_empty(), "{label}: unexpected warning");
            assert!(fixture.toml().is_file(), "{label}: TOML missing");
            let json: Value = serde_json::from_str(&render_dev_plan_json(&plan).unwrap()).unwrap();
            assert_eq!(json["runtime_hydration_required"], !existing, "{label}");
            assert_eq!(json["runtime_hydration_remote_read"], false, "{label}");
            assert_eq!(json["remote_write"], !dry_run, "{label}");
            if existing {
                assert_eq!(
                    fs::read(fixture.runtime().join("assets/unmanaged.js")).unwrap(),
                    label.as_bytes(),
                    "{label}: unmanaged bytes changed"
                );
            } else {
                assert!(
                    !fixture.runtime().exists(),
                    "{label}: missing dry-run wrote runtime"
                );
            }
        }
    }

    #[test]
    fn final_toml_symlink_stops_preliminary_prepare_before_declaration_and_pull() {
        let fixture = ProjectFixture::new();
        let target = fixture.root.join("synthetic-theme-environments.toml");
        fs::write(&target, "target = true\n").unwrap();
        symlink(&target, fixture.toml()).unwrap();
        let pull_calls = Rc::new(Cell::new(0));
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        let error = run_with(fixture.options(false), &mut stdout, &mut stderr, prepare, {
            let pull_calls = pull_calls.clone();
            move |_| {
                pull_calls.set(pull_calls.get() + 1);
                Ok(0)
            }
        })
        .expect_err("unsafe TOML must fail in preliminary Prepare");

        assert_eq!(error.category(), "dev-toml-path-unsafe");
        assert_eq!(pull_calls.get(), 0);
        assert!(
            stdout.is_empty(),
            "unsafe TOML emitted hydration declaration"
        );
        assert!(stderr.is_empty());
        assert_eq!(fs::read(&target).unwrap(), b"target = true\n");
        assert!(!fixture.runtime().exists());
    }

    #[test]
    fn retry_after_partial_failure_replans_from_fresh_runtime_lstat() {
        let fixture = ProjectFixture::new();
        let runtime = fixture.runtime();
        let mut first_stdout = Vec::new();
        let mut first_stderr = Vec::new();
        let first = run_with(
            fixture.options(false),
            &mut first_stdout,
            &mut first_stderr,
            prepare,
            {
                let runtime = runtime.clone();
                move |_| {
                    write(&runtime, "assets/partial.js", b"partial\n");
                    Ok(29)
                }
            },
        )
        .expect_err("first pull must fail");
        assert!(first.context().contains("status 29"));

        let prepare_calls = Rc::new(Cell::new(0));
        let mut retry_stdout = Vec::new();
        let mut retry_stderr = Vec::new();
        let plan = run_with(
            fixture.options(false),
            &mut retry_stdout,
            &mut retry_stderr,
            {
                let prepare_calls = prepare_calls.clone();
                move |options| {
                    prepare_calls.set(prepare_calls.get() + 1);
                    prepare(options)
                }
            },
            |_| panic!("fresh retry saw existing directory but attempted another pull"),
        )
        .expect("fresh retry should preserve and publish into partial directory");

        assert_eq!(prepare_calls.get(), 1);
        assert!(retry_stdout.is_empty());
        assert_eq!(
            fs::read(fixture.runtime().join("assets/partial.js")).unwrap(),
            b"partial\n"
        );
        let json: Value = serde_json::from_str(&render_dev_plan_json(&plan).unwrap()).unwrap();
        assert_eq!(json["runtime_hydration_required"], false);
        assert_eq!(json["runtime_hydration_remote_read"], false);
    }

    #[test]
    fn committed_cleanup_warning_is_flushed_to_stderr_and_successful_plan_continues() {
        let fixture = ProjectFixture::new();
        write(&fixture.runtime(), "assets/unmanaged.js", b"unmanaged\n");
        let recovery = fixture.root.join(".runtime/shopify/cleanup-proof");
        let warning_flushed = Rc::new(Cell::new(false));
        let mut stdout = Vec::new();
        let mut stderr =
            TraceWriter::new(warning_flushed.clone(), Rc::new(RefCell::new(Vec::new())));

        let plan = run_with(
            fixture.options(true),
            &mut stdout,
            &mut stderr,
            {
                let root = fixture.root.clone();
                let runtime = fixture.runtime();
                let recovery = recovery.clone();
                move |options| {
                    let mut plan = prepare(options)?;
                    let immutable = inspect_composition_for_purpose(
                        &root,
                        "alpha-store",
                        CompositionPurpose::Dev,
                    )
                    .expect("inspect warning outcome authority");
                    let outcome = materialize_preserving(&immutable, &runtime)
                        .expect("construct committed outcome for warning");
                    plan.warning = Some(DevWarning::published_cleanup(
                        outcome,
                        "synthetic cleanup context".to_owned(),
                        "inspect cleanup proof".to_owned(),
                        vec![recovery.clone()],
                    ));
                    Ok(plan)
                }
            },
            |_| panic!("dry-run warning path invoked pull"),
        )
        .expect("committed cleanup warning must not fail orchestration");

        assert!(plan.warning().is_some());
        assert!(warning_flushed.get(), "warning stderr was not flushed");
        let warning = String::from_utf8(stderr.bytes).unwrap();
        for expected in [
            "dev-runtime-published-cleanup",
            "synthetic cleanup context",
            "inspect cleanup proof",
            recovery.to_str().unwrap(),
        ] {
            assert!(warning.contains(expected), "warning={warning:?}");
        }
        assert!(stdout.is_empty());
    }
}
