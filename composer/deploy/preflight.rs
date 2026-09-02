//! Execute-only target, Live, and connected-repository planning gates.

use std::fmt;
use std::path::Path;

use super::connected::{
    ConnectedGitRunner, ConnectedInspection, inspect_connected_head_with_runner,
    inspect_connected_identity_with_runner,
};
use super::plan::ThemeCheckMode;
use super::target::{
    RequestedTarget, Resolution, ResolutionStatus, Target, TargetProcessContext, ThemeListRunner,
    is_live_role, resolve_shopify_target_with_runner,
};
use super::unicode15::trim_space;

pub struct ExecutionPreflightOptions<'a> {
    pub project_root: &'a Path,
    pub connected_root: &'a Path,
    pub source_class: &'a str,
    pub deploy_branch: &'a str,
    pub target_theme_id: &'a str,
    pub target_theme_name: &'a str,
    pub target_connected_branch: &'a str,
    pub confirm_live: &'a str,
    pub theme_check_mode: &'a str,
    pub theme_check_mode_explicit: bool,
    pub requested_target: &'a RequestedTarget,
}

#[derive(Clone)]
pub struct ExecutionPreparation {
    pub target_resolution: Resolution,
    pub target: Target,
    pub connected: ConnectedInspection,
    pub theme_check_mode: ThemeCheckMode,
}

impl fmt::Debug for ExecutionPreparation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExecutionPreparation")
            .field("target_resolution", &self.target_resolution.status)
            .field("target", &"<redacted>")
            .field("connected", &self.connected)
            .field("theme_check_mode", &self.theme_check_mode)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionPreflightError {
    phase: ExecutionPreflightPhase,
    context: String,
    discovered_exit_code: Option<i32>,
    target_resolution: Option<Resolution>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExecutionPreflightPhase {
    TargetIdentityValidation,
    TargetConnectedBranchValidation,
    TargetResolution,
    LiveSourceGate,
    LiveTargetIdentityGate,
    LiveConfirmationGate,
    LiveThemeCheckGate,
    ConnectedRepositoryIdentity,
    DeployLineageParentResolution,
    PlanValidation,
}

impl ExecutionPreflightPhase {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::TargetIdentityValidation => "target-identity-validation",
            Self::TargetConnectedBranchValidation => "target-connected-branch-validation",
            Self::TargetResolution => "target-resolution",
            Self::LiveSourceGate => "live-source-gate",
            Self::LiveTargetIdentityGate => "live-target-identity-gate",
            Self::LiveConfirmationGate => "live-confirmation-gate",
            Self::LiveThemeCheckGate => "live-theme-check-gate",
            Self::ConnectedRepositoryIdentity => "connected-repository-identity",
            Self::DeployLineageParentResolution => "deploy-lineage-parent-resolution",
            Self::PlanValidation => "plan-validation",
        }
    }
}

impl ExecutionPreflightError {
    fn new(phase: ExecutionPreflightPhase, context: impl Into<String>) -> Self {
        Self {
            phase,
            context: context.into(),
            discovered_exit_code: None,
            target_resolution: None,
        }
    }

    fn from_connected(
        phase: ExecutionPreflightPhase,
        error: super::connected::ConnectedError,
    ) -> Self {
        Self {
            phase,
            context: error.to_string(),
            discovered_exit_code: error.exit_code(),
            target_resolution: None,
        }
    }

    pub const fn phase(&self) -> &'static str {
        self.phase.as_str()
    }

    pub(crate) const fn phase_kind(&self) -> ExecutionPreflightPhase {
        self.phase
    }

    pub const fn exit_code(&self) -> Option<i32> {
        self.discovered_exit_code
    }

    pub fn target_resolution(&self) -> Option<&Resolution> {
        self.target_resolution.as_ref()
    }
}

impl fmt::Display for ExecutionPreflightError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for ExecutionPreflightError {}

pub fn prepare_execution_with_runners<TargetRunner, GitRunner>(
    options: ExecutionPreflightOptions<'_>,
    target_runner: &mut TargetRunner,
    connected_runner: &mut GitRunner,
) -> Result<ExecutionPreparation, ExecutionPreflightError>
where
    TargetRunner: ThemeListRunner,
    GitRunner: ConnectedGitRunner,
{
    if trim_space(options.target_theme_id).is_empty()
        && trim_space(options.target_theme_name).is_empty()
    {
        return Err(ExecutionPreflightError::new(
            ExecutionPreflightPhase::TargetIdentityValidation,
            "real deploy requires --target-theme-id or --target-theme-name",
        ));
    }
    if trim_space(options.target_connected_branch).is_empty() {
        return Err(ExecutionPreflightError::new(
            ExecutionPreflightPhase::TargetConnectedBranchValidation,
            "real deploy requires --target-connected-branch",
        ));
    }

    let target_context = TargetProcessContext::background();
    let (target_resolution, target) = resolve_shopify_target_with_runner(
        options.requested_target,
        &target_context,
        target_runner,
    );
    let Some(target) = target.filter(|_| target_resolution.status == ResolutionStatus::Resolved)
    else {
        let mut error = ExecutionPreflightError::new(
            ExecutionPreflightPhase::TargetResolution,
            format!(
                "target resolution failed: {}; inspect the declared Shopify target and retry",
                target_resolution.summary
            ),
        );
        error.target_resolution = Some(target_resolution);
        return Err(error);
    };

    let live = is_live_role(&target.role);
    let theme_check_mode = if live {
        if options.source_class == "dev" {
            return Err(ExecutionPreflightError::new(
                ExecutionPreflightPhase::LiveSourceGate,
                "dev source cannot target Live",
            ));
        }
        if trim_space(options.target_theme_id) != target.theme_id {
            return Err(ExecutionPreflightError::new(
                ExecutionPreflightPhase::LiveTargetIdentityGate,
                "Live target requires the exact resolved --target-theme-id; inspect the target and retry",
            ));
        }
        if trim_space(options.confirm_live) != target.theme_id {
            return Err(ExecutionPreflightError::new(
                ExecutionPreflightPhase::LiveConfirmationGate,
                "Live target requires --confirm-live to equal the exact resolved theme ID",
            ));
        }
        if options.theme_check_mode_explicit {
            if trim_space(options.theme_check_mode) != "pre" {
                return Err(ExecutionPreflightError::new(
                    ExecutionPreflightPhase::LiveThemeCheckGate,
                    "Live target requires --theme-check-mode pre",
                ));
            }
            ThemeCheckMode::Pre
        } else {
            ThemeCheckMode::Pre
        }
    } else {
        if !trim_space(options.confirm_live).is_empty() {
            return Err(ExecutionPreflightError::new(
                ExecutionPreflightPhase::LiveConfirmationGate,
                "--confirm-live is only valid for a Live target",
            ));
        }
        ThemeCheckMode::None
    };

    let identity = inspect_connected_identity_with_runner(
        options.project_root,
        options.connected_root,
        connected_runner,
    )
    .map_err(|error| {
        ExecutionPreflightError::from_connected(
            ExecutionPreflightPhase::ConnectedRepositoryIdentity,
            error,
        )
    })?;
    let head = inspect_connected_head_with_runner(
        options.project_root,
        &identity.root,
        options.deploy_branch,
        connected_runner,
    )
    .map_err(|error| {
        ExecutionPreflightError::from_connected(
            ExecutionPreflightPhase::DeployLineageParentResolution,
            error,
        )
    })?;

    let theme_check_mode = if live {
        theme_check_mode
    } else {
        ThemeCheckMode::parse(options.theme_check_mode).map_err(|error| {
            ExecutionPreflightError::new(ExecutionPreflightPhase::PlanValidation, error.to_string())
        })?
    };
    Ok(ExecutionPreparation {
        target_resolution,
        target,
        connected: ConnectedInspection {
            root: identity.root,
            identity: identity.identity,
            head,
        },
        theme_check_mode,
    })
}
