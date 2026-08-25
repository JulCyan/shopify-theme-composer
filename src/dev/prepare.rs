use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::composition::materialize::{MaterializationError, materialize_preserving};
use crate::composition::plan::{CompositionPurpose, inspect_composition_with_review_intent};
use crate::project::{ProjectStore, resolve_project_store};

use super::theme_toml::sanitize_environment_name;
use super::{
    DevError, DevOptions, DevPlan, DevPlanInput, HydrationPlan, ProvenComposition,
    ThemeEnvironment, run_prepare_phase_validation, upsert_theme_environment,
};

const DEFAULT_HOST: &str = "127.0.0.1";

pub fn plan_runtime_hydration(options: &DevOptions) -> Result<HydrationPlan, DevError> {
    let options = options.clone().validate_semantics()?;
    let resolved = resolve_local_inputs(&options)?;
    Ok(resolved.hydration)
}

pub fn prepare(options: DevOptions) -> Result<DevPlan, DevError> {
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

        let outcome = materialize_preserving(&immutable, &resolved.runtime_root)
            .map_err(map_materialization_error)?;
        Ok(ProvenComposition::from_composition_with_hash(
            &immutable,
            outcome.root_sha256(),
        ))
    })?;

    if options.worktree_dev {
        return Err(DevError::new(
            "dev-worktree-context-deferred",
            "worktree development context allocation remains deferred",
        ));
    }

    let port = options.normal_port()?;
    let requested_environment = if options.environment.is_empty() {
        format!("dev-{}", options.store)
    } else {
        options.environment.clone()
    };
    let environment = sanitize_environment_name(&requested_environment);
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

    Ok(DevPlan::from_input(DevPlanInput {
        options,
        shopify_store: resolved.project.store.shopify_store,
        runtime_root: resolved.runtime_root,
        environment,
        port,
        toml_path,
        development_theme_command: Vec::new(),
        development_context: None,
        worktree_identity: None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::materialize::materialize;
    use crate::composition::plan::tests::review_only_plan_fixture;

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
}
