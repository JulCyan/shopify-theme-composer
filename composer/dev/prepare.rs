use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::composition::materialize::{
    MaterializationError, MaterializationOutcome, materialize_preserving,
};
use crate::composition::plan::{
    CompositionPlan, CompositionPurpose, inspect_composition_with_review_intent,
};
use crate::project::{ProjectStore, resolve_project_store};

use super::theme_toml::sanitize_environment_name;
use super::worktree_port::resolve_worktree_context;
use super::{
    DevError, DevOptions, DevPlan, DevPlanInput, DevWarning, HydrationPlan, ProvenComposition,
    ThemeEnvironment, run_prepare_phase_validation, upsert_theme_environment,
};

const DEFAULT_HOST: &str = "127.0.0.1";

pub fn plan_runtime_hydration(options: &DevOptions) -> Result<HydrationPlan, DevError> {
    Ok(plan_runtime_context(options)?.hydration)
}

pub(super) struct HydrationContext {
    pub(super) project_root: PathBuf,
    pub(super) shopify_store: String,
    pub(super) runtime_root: PathBuf,
    pub(super) hydration: HydrationPlan,
}

pub(super) fn plan_runtime_context(options: &DevOptions) -> Result<HydrationContext, DevError> {
    let options = options.clone().validate_semantics()?;
    let resolved = resolve_local_inputs(&options)?;
    Ok(HydrationContext {
        project_root: resolved.root,
        shopify_store: resolved.project.store.shopify_store,
        runtime_root: resolved.runtime_root,
        hydration: resolved.hydration,
    })
}

pub fn prepare(options: DevOptions) -> Result<DevPlan, DevError> {
    prepare_with_materializer(options, |plan, path| materialize_preserving(plan, path))
}

fn prepare_with_materializer<F>(options: DevOptions, materializer: F) -> Result<DevPlan, DevError>
where
    F: FnOnce(&CompositionPlan, &Path) -> Result<MaterializationOutcome, MaterializationError>,
{
    let mut options = options.validate_semantics()?;
    let resolved = resolve_local_inputs(&options)?;
    options.root = resolved.root.clone();
    options.out = resolved.runtime_root.clone();

    let composition = run_prepare_phase_validation(&options, || {
        let review_intent = (!options.overlay_review_intent.is_empty())
            .then_some(options.overlay_review_intent.as_str());
        let immutable = inspect_composition_with_review_intent(
            &resolved.root,
            &options.store,
            CompositionPurpose::Dev,
            review_intent,
        )
        .map_err(|error| DevError::new(error.category(), error.to_string()))?;

        if options.dry_run && resolved.hydration.is_required() {
            return Ok(ProvenComposition::from_composition(&immutable));
        }

        let (outcome, warning) =
            consume_materialization(materializer(&immutable, &resolved.runtime_root))?;
        Ok(ProvenComposition::from_materialization(
            &immutable, &outcome, warning,
        ))
    })?;

    let worktree = if options.worktree_dev {
        Some(resolve_worktree_context(
            &resolved.root,
            &options.store,
            options.port,
            resolved.project.worktree_base_port,
        )?)
    } else {
        None
    };
    let port = match worktree.as_ref() {
        Some(context) => context.port,
        None => options.normal_port()?,
    };
    let environment = match worktree.as_ref() {
        Some(context) => context.environment.clone(),
        None => {
            let requested = if options.environment.is_empty() {
                format!("dev-{}", options.store)
            } else {
                options.environment.clone()
            };
            sanitize_environment_name(&requested)
        }
    };
    let toml_path = resolved.root.join("shopify.theme.toml");
    upsert_theme_environment(
        &toml_path,
        &ThemeEnvironment {
            name: environment.clone(),
            shopify_store: resolved.project.store.shopify_store.clone(),
            theme: options.theme.clone(),
            port,
            host: DEFAULT_HOST.to_owned(),
            live_reload: options.live_reload.clone(),
        },
    )?;

    let development_theme_command = worktree
        .as_ref()
        .map(|context| {
            vec![
                "theme".to_owned(),
                "push".to_owned(),
                "--environment".to_owned(),
                environment.clone(),
                "--path".to_owned(),
                resolved.runtime_root.display().to_string(),
                "--development".to_owned(),
                "--development-context".to_owned(),
                context.development_context.clone(),
                "--nodelete".to_owned(),
                "--json".to_owned(),
                "--no-color".to_owned(),
            ]
        })
        .unwrap_or_default();
    let development_context = worktree
        .as_ref()
        .map(|context| context.development_context.clone());
    let worktree_identity = worktree.as_ref().map(|context| context.identity.clone());

    Ok(DevPlan::from_input(DevPlanInput {
        options,
        shopify_store: resolved.project.store.shopify_store,
        runtime_root: resolved.runtime_root,
        environment,
        port,
        toml_path,
        development_theme_command,
        development_context,
        worktree_identity,
        hydration: resolved.hydration,
        composition,
    }))
}

struct ResolvedLocalInputs {
    root: PathBuf,
    project: ProjectStore,
    runtime_root: PathBuf,
    hydration: HydrationPlan,
}

fn resolve_local_inputs(options: &DevOptions) -> Result<ResolvedLocalInputs, DevError> {
    let root = absolute_clean(&options.root).map_err(|error| {
        DevError::new(
            "dev-project-root-invalid",
            format!("resolve project root: {error}"),
        )
    })?;
    let project = resolve_project_store(&root, &options.store)
        .map_err(|error| DevError::new("store-registry-invalid", error.to_string()))?;
    let runtime_base = absolute_clean(&project.runtime_base).map_err(|error| {
        DevError::new(
            "dev-runtime-output-invalid",
            format!("resolve configured runtime base: {error}"),
        )
    })?;
    let runtime_root = if options.out.as_os_str().is_empty() {
        absolute_clean(&runtime_base.join(&project.store.id))
    } else {
        absolute_clean(&options.out)
    }
    .map_err(|error| {
        DevError::new(
            "dev-runtime-output-invalid",
            format!("resolve runtime root: {error}"),
        )
    })?;

    validate_runtime_output(&root, &runtime_base, &runtime_root)?;
    let hydration = inspect_runtime_root(
        &runtime_root,
        &project.store.shopify_store,
        !options.dry_run,
    )?;
    Ok(ResolvedLocalInputs {
        root,
        project,
        runtime_root,
        hydration,
    })
}

fn absolute_clean(path: &Path) -> std::io::Result<PathBuf> {
    let joined = if path.as_os_str().is_empty() {
        std::env::current_dir()?
    } else if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut clean = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::Prefix(prefix) => clean.push(prefix.as_os_str()),
            Component::RootDir => clean.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            Component::Normal(segment) => clean.push(segment),
        }
    }
    Ok(clean)
}

fn validate_runtime_output(
    project_root: &Path,
    runtime_base: &Path,
    runtime_root: &Path,
) -> Result<(), DevError> {
    let relative = runtime_root.strip_prefix(runtime_base).map_err(|_| {
        DevError::new(
            "dev-runtime-output-invalid",
            format!(
                "runtime output {} must stay inside {} under project {}",
                runtime_root.display(),
                runtime_base.display(),
                project_root.display()
            ),
        )
    })?;
    if relative.as_os_str().is_empty() {
        return Err(DevError::new(
            "dev-runtime-output-invalid",
            format!(
                "runtime output {} must be a strict descendant of {}",
                runtime_root.display(),
                runtime_base.display()
            ),
        ));
    }
    reject_symlink_ancestors(project_root, runtime_base)?;
    reject_symlink_ancestors(project_root, runtime_root)
}

fn reject_symlink_ancestors(project_root: &Path, selected: &Path) -> Result<(), DevError> {
    let relative = selected.strip_prefix(project_root).map_err(|_| {
        DevError::new(
            "dev-runtime-output-invalid",
            format!(
                "runtime path {} is outside selected project {}",
                selected.display(),
                project_root.display()
            ),
        )
    })?;
    let components = relative.components().collect::<Vec<_>>();
    let mut current = project_root.to_path_buf();
    for component in components.iter().take(components.len().saturating_sub(1)) {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(DevError::new(
                    "dev-runtime-output-invalid",
                    format!(
                        "runtime ancestor {} must not be a symlink",
                        current.display()
                    ),
                ));
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(DevError::new(
                    "dev-runtime-output-invalid",
                    format!("runtime ancestor {} must be a directory", current.display()),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(DevError::new(
                    "dev-runtime-output-invalid",
                    format!("inspect runtime ancestor {}: {error}", current.display()),
                ));
            }
        }
    }
    Ok(())
}

fn inspect_runtime_root(
    runtime_root: &Path,
    shopify_store: &str,
    remote_read: bool,
) -> Result<HydrationPlan, DevError> {
    match fs::symlink_metadata(runtime_root) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(HydrationPlan::not_required()),
        Ok(_) => Err(DevError::new(
            "dev-runtime-root-invalid",
            format!(
                "runtime root must be a real directory: {}",
                runtime_root.display()
            ),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(HydrationPlan::required(
            shopify_store,
            runtime_root.to_path_buf(),
            remote_read,
        )),
        Err(error) => Err(DevError::new(
            "dev-runtime-root-inspection-failed",
            format!("inspect runtime root {}: {error}", runtime_root.display()),
        )),
    }
}

fn map_materialization_error(error: MaterializationError) -> DevError {
    let category = if error.committed() {
        "dev-runtime-published-cleanup"
    } else {
        "dev-runtime-materialization-failed"
    };
    let recovery = error
        .recovery_paths()
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let context = if recovery.is_empty() {
        format!("{error}; {}", error.guidance())
    } else {
        format!("{error}; recovery paths: {recovery}; {}", error.guidance())
    };
    DevError::from_materialization(category, context, error)
}

fn consume_materialization(
    result: Result<MaterializationOutcome, MaterializationError>,
) -> Result<(MaterializationOutcome, Option<DevWarning>), DevError> {
    match result {
        Ok(outcome) => Ok((outcome, None)),
        Err(MaterializationError::PublishedCleanup {
            outcome,
            context,
            guidance,
            recovery_paths,
        }) => {
            let outcome = *outcome;
            let warning =
                DevWarning::published_cleanup(outcome.clone(), context, guidance, recovery_paths);
            Ok((outcome, Some(warning)))
        }
        Err(error) => Err(map_materialization_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::materialize::{MaterializationStage, materialize};
    use crate::composition::plan::inspect_composition_for_purpose;
    use crate::composition::plan::tests::review_only_plan_fixture;
    use crate::dev::render_dev_plan_json;
    use serde_json::Value;
    use std::process::Command;

    struct PrepareFixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
    }

    impl PrepareFixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("create prepare fixture");
            let root = temp.path().canonicalize().expect("canonical fixture root");
            write_fixture(
                &root,
                "src/config/settings_schema.json",
                br#"[{"name":"theme_info","theme_name":"Neutral Theme","theme_author":"Example Author","theme_version":"1.0.0"}]"#,
            );
            write_fixture(&root, "src/layout/theme.liquid", b"managed-theme\n");
            write_fixture(
                &root,
                "stores/alpha-store/templates/product.json",
                br#"{"store":"alpha"}"#,
            );
            write_fixture(
                &root,
                "overlays/manifest.json",
                br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
            );
            write_fixture(
                &root,
                "overlays/patches.json",
                br#"{"version":2,"patches":[]}"#,
            );
            write_fixture(
                &root,
                "stores-config.yaml",
                br#"meta:
  version: 1
defaults:
  sourcePath: src
  runtimePath: .runtime/shopify
  distPath: dist
stores:
  - id: alpha-store
    label: Alpha Store
    shopifyStore: example.myshopify.com
    enabled: true
    golden: true
    overlayPath: stores/alpha-store
    rolloutStatus: baseline-imported
"#,
            );
            let initialized = Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&root)
                .status()
                .expect("launch local git init");
            assert!(initialized.success(), "local git init must succeed");
            Self { _temp: temp, root }
        }

        fn options(&self) -> DevOptions {
            let mut options = DevOptions::try_parse_from([
                "dev",
                "--root",
                self.root.to_str().expect("UTF-8 fixture root"),
                "--store",
                "alpha-store",
            ])
            .expect("parse prepare fixture options");
            options.dry_run = true;
            options
        }

        fn runtime(&self) -> PathBuf {
            self.root.join(".runtime/shopify/alpha-store")
        }

        fn toml(&self) -> PathBuf {
            self.root.join("shopify.theme.toml")
        }
    }

    fn write_fixture(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("fixture path parent"))
            .expect("create fixture parent");
        fs::write(path, bytes).expect("write fixture file");
    }

    #[test]
    fn committed_cleanup_mapping_retains_the_typed_successful_outcome() {
        let (_fixture, plan) = review_only_plan_fixture();
        let output = plan
            .repository()
            .project_root
            .join(".runtime/review/alpha-store");
        let outcome = materialize(&plan, &output).expect("publish neutral review runtime");
        let error = MaterializationError::PublishedCleanup {
            outcome: Box::new(outcome),
            context: "injected cleanup failure".to_owned(),
            guidance: "inspect proven cleanup residue".to_owned(),
            recovery_paths: Vec::new(),
        };

        let mapped = map_materialization_error(error);

        let retained = mapped
            .materialization_error()
            .expect("mapped error retains typed materialization source");
        assert!(retained.committed());
        assert!(retained.committed_outcome().is_some());
    }

    #[test]
    fn committed_cleanup_continues_prepare_with_actual_outcome_and_typed_warning() {
        let fixture = PrepareFixture::new();
        write_fixture(&fixture.runtime(), "assets/unmanaged.js", b"unmanaged\n");
        let immutable =
            inspect_composition_for_purpose(&fixture.root, "alpha-store", CompositionPurpose::Dev)
                .expect("inspect immutable authority before injected cleanup warning");
        let recovery_path = fixture.root.join(".runtime/shopify/cleanup-proof");

        let plan = prepare_with_materializer(fixture.options(), |plan, runtime| {
            let outcome = materialize_preserving(plan, runtime)
                .expect("install preserving runtime before injected cleanup warning");
            Err(MaterializationError::PublishedCleanup {
                outcome: Box::new(outcome),
                context: "injected committed cleanup context".to_owned(),
                guidance: "inspect the proven cleanup path".to_owned(),
                recovery_paths: vec![recovery_path.clone()],
            })
        })
        .expect("committed cleanup must continue as a successful Plan");

        assert_eq!(
            fs::read(fixture.runtime().join("layout/theme.liquid")).unwrap(),
            b"managed-theme\n"
        );
        assert_eq!(
            fs::read(fixture.runtime().join("assets/unmanaged.js")).unwrap(),
            b"unmanaged\n"
        );
        assert!(fixture.toml().is_file(), "continued Prepare omitted TOML");

        let warning = plan.warning().expect("typed cleanup warning was dropped");
        assert_eq!(warning.category(), "dev-runtime-published-cleanup");
        assert_eq!(warning.context(), "injected committed cleanup context");
        assert_eq!(warning.guidance(), "inspect the proven cleanup path");
        assert_eq!(warning.recovery_paths(), [recovery_path.as_path()]);
        assert!(warning.committed_outcome().committed());
        assert_eq!(plan.runtime_owners(), warning.committed_outcome().owners());

        let json = render_dev_plan_json(&plan).expect("render warning-bearing Plan");
        let value: Value = serde_json::from_str(&json).expect("parse warning-bearing Plan JSON");
        assert!(!value.as_object().unwrap().contains_key("warning"));
        assert_eq!(
            value["materialized_root_sha256"],
            warning.committed_outcome().root_sha256()
        );
        assert_ne!(
            warning.committed_outcome().root_sha256(),
            immutable.root_sha256(),
            "committed full merged hash collapsed to immutable managed-only hash"
        );
        let mut without_warning = plan.clone();
        without_warning.warning = None;
        assert_eq!(
            json,
            render_dev_plan_json(&without_warning).expect("render warning-free Plan clone")
        );
    }

    #[test]
    fn ordinary_and_rollback_materialization_errors_still_fail_prepare() {
        for (label, injected) in [
            (
                "ordinary",
                MaterializationError::Failed {
                    stage: MaterializationStage::StageWrite,
                    context: "injected ordinary failure".to_owned(),
                    guidance: "retry after inspection".to_owned(),
                },
            ),
            (
                "rollback",
                MaterializationError::RollbackFailed {
                    stage: MaterializationStage::Publish,
                    context: "injected rollback uncertainty".to_owned(),
                    guidance: "preserve recovery evidence".to_owned(),
                    recovery_paths: Vec::new(),
                },
            ),
        ] {
            let fixture = PrepareFixture::new();
            fs::create_dir_all(fixture.runtime()).expect("create existing runtime");

            let error = prepare_with_materializer(fixture.options(), move |_, _| Err(injected))
                .expect_err("ordinary or rollback error returned a successful Plan");

            assert_eq!(
                error.category(),
                "dev-runtime-materialization-failed",
                "{label}"
            );
            assert!(!fixture.toml().exists(), "{label} failure wrote TOML");
        }
    }
}
