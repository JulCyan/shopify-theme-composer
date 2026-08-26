//! Pure deploy plan construction and serialization contracts.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use super::target::{RequestedTarget, Resolution, ResolutionStatus, Target};
use super::unicode15::{simple_lower, trim_space};

pub const INITIAL_CANNOT_CLAIM: [&str; 7] = [
    "deploy branch push has not been executed",
    "Shopify Connector readback has not been executed",
    "Shopify theme push or publish has not been executed",
    "all configured store rollouts have not been completed",
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    "runtime path preflight does not bind subsequent directory creation or mutation to the validated root",
];

const DEFAULT_THEME_CHECK_CONFIG: &str = "config/theme-check.deploy.yml";
const UNRESOLVED_THEME_ID: &str = "<resolved-target-theme-id>";
const READBACK_PATHS_PLACEHOLDER: &str = "<deploy-merge-readback-paths>";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanError {
    context: String,
}

impl PlanError {
    fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
        }
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for PlanError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeCheckMode {
    None,
    Post,
    Pre,
}

impl ThemeCheckMode {
    pub fn parse(value: &str) -> Result<Self, PlanError> {
        match trim_space(value) {
            "" | "none" => Ok(Self::None),
            "post" => Ok(Self::Post),
            "pre" => Ok(Self::Pre),
            _ => Err(PlanError::new(
                "--theme-check-mode must be one of none, post, pre",
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceBranchGateStatus {
    Passed,
    WrongBranch,
    Dirty,
    Diverged,
    NeedsMainSync,
    Error,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SourceBranchGate {
    pub expected_branch: String,
    pub current_branch: String,
    pub origin_ref: String,
    pub head: String,
    pub origin_head: String,
    pub head_matches_origin: bool,
    pub worktree_clean: bool,
    pub ahead_count: i64,
    pub behind_count: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub main_origin_ref: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub main_head: String,
    pub main_ancestor: bool,
    pub status: SourceBranchGateStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StepId {
    DeployBranchSync,
    Artifact,
    ArtifactLineageMerge,
    ThemeCheck,
    Push,
    Readback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Pending,
    Running,
    Passed,
    Failed,
    Skipped,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Step {
    pub id: StepId,
    pub command: Vec<String>,
    pub remote_write: bool,
    pub required: bool,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<StepStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<serde_json::Value>,
}

#[derive(Clone, Eq, PartialEq)]
pub struct PlanOptions {
    pub root: PathBuf,
    pub store: String,
    pub source_class: String,
    pub feature_slug: String,
    pub feature_slug_source: String,
    pub deploy_branch: String,
    pub dist_root: PathBuf,
    pub connected_root: PathBuf,
    pub connected_origin: String,
    pub connected_push_urls: Vec<String>,
    pub deploy_ref: String,
    pub remote_write: bool,
    pub requires_confirm: bool,
    pub theme_check_mode: ThemeCheckMode,
    pub theme_check_config_path: String,
    pub requested_target: RequestedTarget,
    pub target_resolution: Option<Resolution>,
    pub target: Option<Target>,
    pub source_branch_gate: Option<SourceBranchGate>,
    pub run_id: String,
}

#[derive(Clone, Eq, PartialEq, Serialize)]
pub struct Plan {
    #[serde(skip)]
    pub project_root: PathBuf,
    pub store: String,
    pub source_class: String,
    pub feature_slug: String,
    pub feature_slug_source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_branch_gate: Option<SourceBranchGate>,
    pub deploy_branch: String,
    pub dist_root: String,
    pub connected_root: String,
    #[serde(skip)]
    pub connected_origin: String,
    #[serde(skip)]
    pub connected_push_urls: Vec<String>,
    pub theme_check_mode: ThemeCheckMode,
    pub theme_check_config_path: String,
    pub requested_target: RequestedTarget,
    pub target_resolution: Resolution,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    pub binding_matched: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub readback_paths: Vec<String>,
    pub steps: Vec<Step>,
    pub remote_write: bool,
    pub requires_confirm: bool,
    pub live_write: bool,
    pub publish_invoked: bool,
    pub cannot_claim: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub deploy_ref: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub remote_deploy_ref: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub connected_head_before: String,
    pub run_id: String,
}

impl fmt::Debug for Plan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Plan")
            .field("project_root", &self.project_root)
            .field("store", &self.store)
            .field("source_class", &self.source_class)
            .field("feature_slug", &self.feature_slug)
            .field("feature_slug_source", &self.feature_slug_source)
            .field("source_branch_gate", &self.source_branch_gate)
            .field("deploy_branch", &self.deploy_branch)
            .field("dist_root", &self.dist_root)
            .field("connected_root", &self.connected_root)
            .field("connected_origin", &"<redacted>")
            .field(
                "connected_push_urls",
                &format_args!("<redacted:{}>", self.connected_push_urls.len()),
            )
            .field("theme_check_mode", &self.theme_check_mode)
            .field("theme_check_config_path", &self.theme_check_config_path)
            .field("requested_target", &self.requested_target)
            .field("target_resolution", &self.target_resolution)
            .field("target", &self.target)
            .field("binding_matched", &self.binding_matched)
            .field("readback_paths", &self.readback_paths)
            .field("steps", &self.steps)
            .field("remote_write", &self.remote_write)
            .field("requires_confirm", &self.requires_confirm)
            .field("live_write", &self.live_write)
            .field("publish_invoked", &self.publish_invoked)
            .field("cannot_claim", &self.cannot_claim)
            .field("deploy_ref", &self.deploy_ref)
            .field("remote_deploy_ref", &self.remote_deploy_ref)
            .field("connected_head_before", &self.connected_head_before)
            .field("run_id", &self.run_id)
            .finish()
    }
}

impl Plan {
    pub fn to_json(&self) -> Result<String, PlanError> {
        let serialized = serde_json::to_string_pretty(self)
            .map_err(|_| PlanError::new("serialize deploy plan"))?;
        let mut serialized = go_escape_json_html(&serialized);
        serialized.push('\n');
        Ok(serialized)
    }
}

pub fn build_plan(options: PlanOptions) -> Result<Plan, PlanError> {
    let executable = std::env::current_exe()
        .ok()
        .and_then(|path| {
            let value = path.to_string_lossy().into_owned();
            (!trim_space(&value).is_empty()).then_some(value)
        })
        .unwrap_or_else(|| "shopify-theme-composer".to_owned());
    build_plan_with_executable(options, &executable)
}

pub fn build_plan_with_executable(
    options: PlanOptions,
    executable: &str,
) -> Result<Plan, PlanError> {
    let root = resolve_root(&options.root)?;
    if options.store.is_empty() {
        return Err(PlanError::new("store is required"));
    }
    let source_class = trim_space(&options.source_class).to_owned();
    if !matches!(source_class.as_str(), "dev" | "main" | "config" | "release") {
        return Err(PlanError::new(
            "source class must be dev, main, config, or release",
        ));
    }

    let requested_live = options
        .target
        .as_ref()
        .is_some_and(|target| is_live_role(&target.role));
    if requested_live && source_class == "dev" {
        return Err(PlanError::new("dev source cannot target Live"));
    }
    if requested_live && options.theme_check_mode != ThemeCheckMode::Pre {
        return Err(PlanError::new(
            "Live target requires --theme-check-mode pre",
        ));
    }

    let theme_check_config_path = resolve_theme_check_config(&options.theme_check_config_path)?;
    let fixed_source = matches!(source_class.as_str(), "dev" | "main");
    let mut feature_slug = options.feature_slug;
    if fixed_source && feature_slug.is_empty() && options.deploy_branch.is_empty() {
        feature_slug = "default".to_owned();
    }
    if feature_slug.is_empty() && options.deploy_branch.is_empty() {
        return Err(PlanError::new(
            "feature slug is required when deploy branch is not explicit",
        ));
    }
    let explicit_deploy_branch = !options.deploy_branch.is_empty();
    let deploy_branch = if !explicit_deploy_branch {
        format!(
            "deploy/{}/{}/{}",
            source_class,
            store_code(&options.store),
            feature_slug
        )
    } else {
        options.deploy_branch
    };
    validate_deploy_branch(&deploy_branch, &options.store)?;
    if feature_slug.is_empty() {
        feature_slug = deploy_branch
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
    }
    if fixed_source && feature_slug != "default" {
        return Err(PlanError::new(format!(
            "{source_class} deploy requires feature_slug=default"
        )));
    }
    let expected_source_branch = if matches!(source_class.as_str(), "config" | "release") {
        format!("{source_class}/{feature_slug}")
    } else {
        source_class.clone()
    };
    validate_source_branch_gate(&expected_source_branch, options.source_branch_gate.as_ref())?;

    let feature_slug_source = if options.feature_slug_source.is_empty() {
        if fixed_source {
            "default-feature-slug".to_owned()
        } else if explicit_deploy_branch {
            "explicit-deploy-branch".to_owned()
        } else {
            "source-branch".to_owned()
        }
    } else {
        options.feature_slug_source
    };
    if !matches!(
        feature_slug_source.as_str(),
        "default-feature-slug"
            | "source-branch"
            | "explicit-feature-slug"
            | "explicit-deploy-branch"
    ) {
        return Err(PlanError::new("feature slug source is invalid"));
    }

    let dist_root = resolve_consumer_path(&root, &options.dist_root, || {
        root.join("dist").join(&options.store)
    });
    let connected_root = if options.connected_root.as_os_str().is_empty() {
        "<connected-root>".to_owned()
    } else {
        resolve_consumer_path(&root, &options.connected_root, PathBuf::new)
    };
    let deploy_ref = if options.deploy_ref.is_empty() {
        format!("origin/{deploy_branch}")
    } else {
        options.deploy_ref
    };
    validate_deploy_ref(&deploy_ref, &deploy_branch, options.remote_write)?;

    let (target_resolution, target) = if options.remote_write {
        (
            options.target_resolution.unwrap_or_else(|| Resolution {
                status: ResolutionStatus::Error,
                binding_matched: false,
                summary: "target resolution not executed".to_owned(),
                error: None,
            }),
            options.target,
        )
    } else {
        (
            Resolution {
                status: ResolutionStatus::Error,
                binding_matched: false,
                summary: "target resolution not executed in dry-run".to_owned(),
                error: None,
            },
            None,
        )
    };
    let binding_matched = target_resolution.binding_matched
        && target
            .as_ref()
            .is_some_and(|resolved| resolved.binding_matched);
    let live_write = options.remote_write
        && target
            .as_ref()
            .is_some_and(|resolved| is_live_role(&resolved.role));
    let executable = if trim_space(executable).is_empty() {
        "shopify-theme-composer"
    } else {
        executable
    };

    let mut plan = Plan {
        project_root: root.clone(),
        store: options.store,
        source_class,
        feature_slug,
        feature_slug_source,
        source_branch_gate: options.source_branch_gate,
        deploy_branch,
        dist_root,
        connected_root,
        connected_origin: options.connected_origin,
        connected_push_urls: options.connected_push_urls,
        theme_check_mode: options.theme_check_mode,
        theme_check_config_path,
        requested_target: options.requested_target,
        target_resolution,
        target,
        binding_matched,
        readback_paths: Vec::new(),
        steps: Vec::new(),
        remote_write: options.remote_write,
        requires_confirm: options.remote_write && options.requires_confirm,
        live_write,
        publish_invoked: false,
        cannot_claim: INITIAL_CANNOT_CLAIM
            .iter()
            .map(|value| (*value).to_owned())
            .collect(),
        remote_deploy_ref: deploy_ref.clone(),
        deploy_ref,
        connected_head_before: String::new(),
        run_id: options.run_id,
    };
    plan.steps = planned_steps(&plan, executable);
    Ok(plan)
}

pub fn readback_command(plan: &Plan, paths: &[String]) -> Vec<String> {
    let mut command = vec![
        "shopify".to_owned(),
        "theme".to_owned(),
        "pull".to_owned(),
        "--store".to_owned(),
        plan.requested_target.shopify_store.clone(),
        "--theme".to_owned(),
        theme_identifier(plan),
    ];
    if paths.is_empty() {
        command.extend(["--only".to_owned(), READBACK_PATHS_PLACEHOLDER.to_owned()]);
    } else {
        for path in paths {
            command.extend(["--only".to_owned(), path.clone()]);
        }
    }
    command.extend([
        "--path".to_owned(),
        "<temp-readback>".to_owned(),
        "--force".to_owned(),
    ]);
    command
}

pub fn format_command(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|argument| {
            if argument.is_empty() {
                "''".to_owned()
            } else if argument.chars().all(safe_display_character) {
                argument.clone()
            } else {
                format!("'{}'", argument.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn planned_steps(plan: &Plan, executable: &str) -> Vec<Step> {
    let root = path_to_string(&plan.project_root);
    let artifact_evidence = format!(
        ".runtime/deploy-plan/{}/{}/reports/deploy-plan.json",
        plan.store, plan.run_id
    );
    let sync = step(
        StepId::DeployBranchSync,
        vec![
            "git",
            "-C",
            &plan.connected_root,
            "pull",
            "--no-rebase",
            "--no-edit",
            "origin",
            &plan.deploy_branch,
        ],
        false,
        "Synchronize the connected deploy branch with native git pull",
    );
    let artifact = step(
        StepId::Artifact,
        vec![
            executable,
            "deploy-plan",
            "--store",
            &plan.store,
            "--root",
            &root,
            "--out",
            &plan.dist_root,
            "--run-id",
            &plan.run_id,
            "--json",
        ],
        false,
        "Materialize and validate the deploy-ready Shopify theme artifact",
    );
    let lineage = step(
        StepId::ArtifactLineageMerge,
        vec![
            executable,
            "deploy-lineage-merge",
            "--store",
            &plan.store,
            "--root",
            &root,
            "--dist",
            &plan.dist_root,
            "--connected-root",
            &plan.connected_root,
            "--expected-branch",
            &plan.deploy_branch,
            "--artifact-evidence",
            &artifact_evidence,
            "--expected-parent",
            &plan.deploy_ref,
            "--readback-base",
            &plan.remote_deploy_ref,
            "--run-id",
            &plan.run_id,
            "--json",
        ],
        false,
        "Create the governed artifact commit and native two-parent deploy merge",
    );
    let push_refspec = format!("<deploy-merge-sha>:refs/heads/{}", plan.deploy_branch);
    let push = step(
        StepId::Push,
        vec![
            "git",
            "-C",
            &plan.connected_root,
            "push",
            "origin",
            &push_refspec,
        ],
        true,
        "Push the exact governed deploy merge SHA with a non-force refspec",
    );
    let readback = Step {
        id: StepId::Readback,
        command: readback_command(plan, &[]),
        remote_write: false,
        required: true,
        summary: "Pull scoped Shopify theme paths and compare exact governed bytes".to_owned(),
        status: None,
        evidence: None,
    };
    let theme_check_summary = match plan.theme_check_mode {
        ThemeCheckMode::Pre => {
            "Run Shopify Theme Check against the exact governed deploy candidate before push"
        }
        ThemeCheckMode::Post => {
            "Run Shopify Theme Check against the exact governed deploy commit after readback"
        }
        ThemeCheckMode::None => "",
    };
    let theme_check = step(
        StepId::ThemeCheck,
        vec![
            "shopify",
            "theme",
            "check",
            "--path",
            &plan.dist_root,
            "--config",
            &plan.theme_check_config_path,
            "--fail-level",
            "error",
            "--no-color",
            "--output",
            "text",
        ],
        false,
        theme_check_summary,
    );

    match plan.theme_check_mode {
        ThemeCheckMode::None => vec![sync, artifact, lineage, push, readback],
        ThemeCheckMode::Pre => vec![sync, artifact, lineage, theme_check, push, readback],
        ThemeCheckMode::Post => vec![sync, artifact, lineage, push, readback, theme_check],
    }
}

fn step(id: StepId, command: Vec<&str>, remote_write: bool, summary: &str) -> Step {
    Step {
        id,
        command: command.into_iter().map(str::to_owned).collect(),
        remote_write,
        required: true,
        summary: summary.to_owned(),
        status: None,
        evidence: None,
    }
}

fn resolve_root(input: &Path) -> Result<PathBuf, PlanError> {
    let input = if input.as_os_str().is_empty() {
        Path::new(".")
    } else {
        input
    };
    let absolute = if input.is_absolute() {
        input.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| PlanError::new("resolve project root"))?
            .join(input)
    };
    Ok(clean_path(&absolute))
}

fn resolve_consumer_path(root: &Path, input: &Path, default: impl FnOnce() -> PathBuf) -> String {
    let path = if input.as_os_str().is_empty() {
        clean_path(&default())
    } else if input.is_absolute() {
        input.to_path_buf()
    } else {
        clean_path(&root.join(input))
    };
    path_to_string(&path)
}

fn resolve_theme_check_config(value: &str) -> Result<String, PlanError> {
    let value = trim_space(value);
    if value.is_empty() {
        return Ok(DEFAULT_THEME_CHECK_CONFIG.to_owned());
    }
    let path = Path::new(value);
    if !path.is_absolute() {
        return Err(PlanError::new(
            "--theme-check-config must be an absolute path when explicitly provided",
        ));
    }
    Ok(path_to_string(&clean_path(path)))
}

fn clean_path(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for component in path.components() {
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
    if clean.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        clean
    }
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn validate_deploy_branch(value: &str, store: &str) -> Result<(), PlanError> {
    let parts = value.split('/').collect::<Vec<_>>();
    if parts.len() != 4
        || parts[0] != "deploy"
        || !parts[1..].iter().all(|part| strict_branch_segment(part))
        || parts[2] != store_code(store)
    {
        return Err(PlanError::new(
            "deploy branch must match deploy/<namespace>/<store-code>/<branch-slug>",
        ));
    }
    Ok(())
}

fn strict_branch_segment(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn store_code(store: &str) -> String {
    store
        .rsplit('-')
        .next()
        .unwrap_or_default()
        .chars()
        .map(simple_lower)
        .collect()
}

fn validate_source_branch_gate(
    expected: &str,
    gate: Option<&SourceBranchGate>,
) -> Result<(), PlanError> {
    let gate = gate.ok_or_else(|| {
        PlanError::new(format!(
            "{expected} deploy requires a passed source branch gate"
        ))
    })?;
    if gate.expected_branch != expected {
        return Err(PlanError::new(
            "source branch gate does not match the expected branch",
        ));
    }
    if gate.status == SourceBranchGateStatus::NeedsMainSync {
        return Err(PlanError::new(
            "NEEDS_MAIN_SYNC: scoped source does not contain the required main ancestor",
        ));
    }
    if gate.status != SourceBranchGateStatus::Passed {
        return Err(PlanError::new("source branch gate did not pass"));
    }
    if gate.current_branch != expected {
        return Err(PlanError::new(
            "source branch gate current branch does not match the expected branch",
        ));
    }
    if !gate.worktree_clean {
        return Err(PlanError::new("source branch gate worktree is dirty"));
    }
    if !gate.head_matches_origin {
        return Err(PlanError::new(
            "source branch gate HEAD does not match the origin ref",
        ));
    }
    if gate.ahead_count != 0 || gate.behind_count != 0 {
        return Err(PlanError::new("source branch gate is diverged"));
    }
    if scoped_source(expected) && (!gate.main_ancestor || !full_sha(&gate.main_head)) {
        return Err(PlanError::new(
            "NEEDS_MAIN_SYNC: scoped source does not contain the required main ancestor",
        ));
    }
    if !full_sha(&gate.head) || !full_sha(&gate.origin_head) {
        return Err(PlanError::new(
            "source branch gate identity is noncanonical",
        ));
    }
    Ok(())
}

fn scoped_source(value: &str) -> bool {
    value.starts_with("config/") || value.starts_with("release/")
}

fn validate_deploy_ref(value: &str, branch: &str, remote_write: bool) -> Result<(), PlanError> {
    if full_sha(value) {
        return Ok(());
    }
    if value != format!("origin/{branch}") {
        return Err(PlanError::new(
            "deploy ref does not match the validated deploy branch",
        ));
    }
    if remote_write {
        return Err(PlanError::new(
            "real deploy execution requires a frozen connected deploy head",
        ));
    }
    Ok(())
}

fn full_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_live_role(value: &str) -> bool {
    let value = trim_space(value)
        .chars()
        .map(simple_lower)
        .collect::<String>();
    matches!(value.as_str(), "main" | "live")
}

fn theme_identifier(plan: &Plan) -> String {
    if let Some(target) = &plan.target
        && !target.theme_id.is_empty()
    {
        return target.theme_id.clone();
    }
    if !plan.requested_target.target_theme_id.is_empty() {
        return plan.requested_target.target_theme_id.clone();
    }
    if !plan.requested_target.target_theme_name.is_empty() {
        return plan.requested_target.target_theme_name.clone();
    }
    UNRESOLVED_THEME_ID.to_owned()
}

fn safe_display_character(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(
            character,
            '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-'
        )
}

fn go_escape_json_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '<' => escaped.push_str("\\u003c"),
            '>' => escaped.push_str("\\u003e"),
            '&' => escaped.push_str("\\u0026"),
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            _ => escaped.push(character),
        }
    }
    escaped
}
