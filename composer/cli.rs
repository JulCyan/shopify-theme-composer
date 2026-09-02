use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::{
    Args, CommandFactory, Parser, Subcommand,
    error::{ContextKind, ContextValue, ErrorKind},
};

use crate::backfill::dev_snapshot::{render_dev_snapshot_human, run_dev_snapshot_arguments};
use crate::backfill::{render_backfill_human, run_backfill_arguments};
use crate::composition::materialize::{MaterializationError, MaterializationOutcome, materialize};
use crate::composition::plan::{
    CompositionPurpose, inspect_composition_for_purpose, inspect_composition_with_review_intent,
};
use crate::deploy::artifact::{render_deploy_plan_human, run_deploy_plan_arguments};
use crate::deploy::lineage::{render_deploy_lineage_human, run_deploy_lineage_arguments};
use crate::deploy::orchestrate::{render_dry_human, render_execution_human, run_deploy_arguments};
#[cfg(not(unix))]
use crate::dev::DevError;
#[cfg(unix)]
use crate::dev::orchestrate_dev;
#[cfg(unix)]
use crate::dev::run_dev_lifecycle;
use crate::dev::{
    DevArguments, PlatformSupport, render_dev_plan_human, render_dev_plan_json, run_dev_boundary,
    truncate_dev_arguments,
};
use crate::evidence::{pre_report_evidence, to_pretty_json};

#[derive(Parser)]
#[command(name = "shopify-theme-composer")]
#[command(about = "本地 Shopify theme composition 工具")]
struct Cli {
    #[command(subcommand)]
    command: Option<CompositionCommand>,
}

#[derive(Subcommand)]
enum CompositionCommand {
    /// 验证本地 composition 输入。
    Check(CheckArguments),
    /// 构建本地 composition artifact。
    Build(BuildArguments),
    /// Prepare the local Shopify development runtime.
    Dev(DevArguments),
    /// Plan or execute the governed deploy workflow.
    Deploy,
    /// Materialize the deploy artifact used by the high-level workflow.
    DeployPlan,
    /// Create the governed local Git lineage used by the high-level workflow.
    DeployLineageMerge,
    /// Plan local JSON backfill from an operational commit window.
    BackfillPlan,
    /// Plan local JSON backfill from a development snapshot.
    DevJsonBackfillPlan,
}

#[cfg(test)]
impl CompositionCommand {
    fn purpose(&self) -> CompositionPurpose {
        match self {
            Self::Check(_) => CompositionPurpose::Check,
            Self::Build(_) => CompositionPurpose::Build,
            Self::Dev(_) => CompositionPurpose::Dev,
            Self::Deploy | Self::DeployPlan | Self::DeployLineageMerge => {
                unreachable!("deploy-family commands do not use composition CLI dispatch")
            }
            Self::BackfillPlan => {
                unreachable!("backfill command does not use composition CLI dispatch")
            }
            Self::DevJsonBackfillPlan => {
                unreachable!("dev snapshot backfill does not use composition CLI dispatch")
            }
        }
    }
}

#[derive(Args)]
struct CheckArguments {
    /// 项目根目录。
    #[arg(long, default_value = ".")]
    root: PathBuf,
    /// Store id。
    #[arg(long)]
    store: Option<String>,
    /// 输出机器可读 JSON。
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct BuildArguments {
    /// 项目根目录。
    #[arg(long, default_value = ".")]
    root: PathBuf,
    /// Store id。
    #[arg(long)]
    store: Option<String>,
    /// 输出 theme root。
    #[arg(long)]
    out: Option<PathBuf>,
    /// 本地审查 non-deliverable overlay artifact 的意图。
    #[arg(long)]
    overlay_review_intent: Option<String>,
}

/// Runs the process-facing CLI and returns its required exit status.
pub fn run() -> i32 {
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    run_from_with_io(std::env::args_os(), &mut stdout, &mut stderr)
}

fn run_from_with_io<I, O, E>(arguments: I, stdout: &mut O, stderr: &mut E) -> i32
where
    I: IntoIterator<Item = OsString>,
    O: Write,
    E: Write,
{
    let arguments = arguments.into_iter().collect::<Vec<_>>();
    if arguments
        .get(1)
        .is_some_and(|argument| argument == "backfill-plan")
    {
        let backfill_arguments = arguments.iter().skip(2).cloned().collect::<Vec<_>>();
        return run_backfill(backfill_arguments, stdout, stderr);
    }
    if arguments
        .get(1)
        .is_some_and(|argument| argument == "dev-json-backfill-plan")
    {
        let snapshot_arguments = arguments.iter().skip(2).cloned().collect::<Vec<_>>();
        return run_dev_snapshot(snapshot_arguments, stdout, stderr);
    }
    if arguments
        .get(1)
        .is_some_and(|argument| argument == "deploy")
    {
        let deploy_arguments = arguments.iter().skip(2).cloned().collect::<Vec<_>>();
        if deploy_arguments
            .first()
            .is_some_and(|argument| argument == "--help" || argument == "-h")
        {
            return deploy_help(stderr);
        }
        return run_deploy(deploy_arguments, stdout, stderr);
    }
    if arguments
        .get(1)
        .is_some_and(|argument| argument == "deploy-plan")
    {
        let deploy_plan_arguments = arguments.iter().skip(2).cloned().collect::<Vec<_>>();
        return run_deploy_plan(deploy_plan_arguments, stdout, stderr);
    }
    if arguments
        .get(1)
        .is_some_and(|argument| argument == "deploy-lineage-merge")
    {
        let lineage_arguments = arguments.iter().skip(2).cloned().collect::<Vec<_>>();
        return run_deploy_lineage(lineage_arguments, stdout, stderr);
    }
    let arguments = truncate_dev_arguments(arguments);

    match Cli::try_parse_from(&arguments) {
        Ok(Cli {
            command: Some(command),
        }) => execute(command, stdout, stderr),
        Ok(Cli { command: None }) => missing_command(stdout, stderr),
        Err(error) if error.kind() == ErrorKind::DisplayHelp => {
            help_requested(&arguments, stdout, stderr)
        }
        Err(error) if error.kind() == ErrorKind::InvalidSubcommand => {
            if writeln!(stderr, "error: unknown command").is_err()
                || write!(stderr, "{error}").is_err()
            {
                return 1;
            }
            1
        }
        Err(error) => {
            if let Some(flag) = required_flag_from_parse_error(&error) {
                return required_flag(stderr, flag);
            }
            let _ = write!(stderr, "{error}");
            1
        }
    }
}

fn required_flag_from_parse_error(error: &clap::Error) -> Option<&'static str> {
    if error.kind() != ErrorKind::InvalidValue {
        return None;
    }
    match error.get(ContextKind::InvalidValue) {
        Some(ContextValue::String(value)) if value.is_empty() => {}
        _ => return None,
    }
    match error.get(ContextKind::InvalidArg) {
        Some(ContextValue::String(argument)) if argument == "--store <STORE>" => Some("--store"),
        Some(ContextValue::String(argument)) if argument == "--out <OUT>" => Some("--out"),
        _ => None,
    }
}

fn execute<O, E>(command: CompositionCommand, stdout: &mut O, stderr: &mut E) -> i32
where
    O: Write,
    E: Write,
{
    match command {
        CompositionCommand::Check(arguments) => {
            run_check(arguments, CompositionPurpose::Check, stdout, stderr)
        }
        CompositionCommand::Build(arguments) => {
            run_build(arguments, CompositionPurpose::Build, stdout, stderr)
        }
        CompositionCommand::Dev(arguments) => run_dev(arguments, stdout, stderr),
        CompositionCommand::Deploy
        | CompositionCommand::DeployPlan
        | CompositionCommand::DeployLineageMerge
        | CompositionCommand::BackfillPlan
        | CompositionCommand::DevJsonBackfillPlan => {
            let _ = writeln!(
                stderr,
                "error: deploy-family command dispatch is unavailable"
            );
            1
        }
    }
}

fn run_dev_snapshot(
    arguments: Vec<OsString>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> i32 {
    match run_dev_snapshot_arguments(arguments) {
        Ok(output) => {
            let rendered = if output.json_requested {
                output.machine_json.clone()
            } else {
                render_dev_snapshot_human(&output)
            };
            if let Err(error) = stdout
                .write_all(rendered.as_bytes())
                .and_then(|()| stdout.flush())
            {
                let _ = writeln!(stderr, "error: dev-snapshot-output-failed: {error}");
                return 1;
            }
            if let Some(error) = output.result_error {
                let _ = writeln!(stderr, "error: {error}");
                return error.exit_code().filter(|code| *code > 0).unwrap_or(1);
            }
            0
        }
        Err(error) if error.to_string() == "flag: help requested" => dev_snapshot_help(stderr),
        Err(error) => {
            let _ = writeln!(stderr, "error: {error}");
            error.exit_code().filter(|code| *code > 0).unwrap_or(1)
        }
    }
}

fn dev_snapshot_help(stderr: &mut impl Write) -> i32 {
    let help = "error: flag: help requested\nUsage: shopify-theme-composer dev-json-backfill-plan [OPTIONS]\n\nOptions:\n  --store <STORE>\n  --root <ROOT>\n  --snapshot <SNAPSHOT>\n  --run-id <RUN_ID>\n  --apply\n  --json\n";
    let _ = stderr.write_all(help.as_bytes());
    1
}

fn run_backfill(arguments: Vec<OsString>, stdout: &mut impl Write, stderr: &mut impl Write) -> i32 {
    match run_backfill_arguments(arguments) {
        Ok(output) => {
            let rendered = if output.json_requested {
                output.machine_json.clone()
            } else {
                render_backfill_human(&output)
            };
            if let Err(error) = stdout
                .write_all(rendered.as_bytes())
                .and_then(|()| stdout.flush())
            {
                let _ = writeln!(stderr, "error: backfill-output-failed: {error}");
                return 1;
            }
            if let Some(error) = output.result_error {
                let _ = writeln!(stderr, "error: {error}");
                return error.exit_code().filter(|code| *code > 0).unwrap_or(1);
            }
            0
        }
        Err(error) if error.to_string() == "flag: help requested" => backfill_help(stderr),
        Err(error) => {
            let _ = writeln!(stderr, "error: {error}");
            error.exit_code().filter(|code| *code > 0).unwrap_or(1)
        }
    }
}

fn backfill_help(stderr: &mut impl Write) -> i32 {
    let help = "error: flag: help requested\nUsage: shopify-theme-composer backfill-plan [OPTIONS]\n\nOptions:\n  --store <STORE>\n  --root <ROOT>\n  --deploy-ref <DEPLOY_REF>\n  --cursor <CURSOR>\n  --run-id <RUN_ID>\n  --apply\n  --json\n";
    let _ = stderr.write_all(help.as_bytes());
    1
}

fn run_deploy(arguments: Vec<OsString>, stdout: &mut impl Write, stderr: &mut impl Write) -> i32 {
    match run_deploy_arguments(arguments) {
        Ok(output) => {
            let rendered = if output.json_requested {
                output.machine_json.as_str()
            } else {
                // Keep the owned human rendering alive through the write below.
                let human = if output.execution_report.is_some() {
                    render_execution_human(&output)
                } else {
                    render_dry_human(&output)
                };
                if let Err(error) = stdout
                    .write_all(human.as_bytes())
                    .and_then(|()| stdout.flush())
                {
                    let _ = writeln!(stderr, "error: deploy-output-failed: {error}");
                    return 1;
                }
                if let Some(error) = output.result_error {
                    let _ = writeln!(stderr, "error: {error}");
                    return error.exit_code();
                }
                return 0;
            };
            if let Err(error) = stdout
                .write_all(rendered.as_bytes())
                .and_then(|()| stdout.flush())
            {
                let _ = writeln!(stderr, "error: deploy-output-failed: {error}");
                return 1;
            }
            if let Some(error) = output.result_error {
                let _ = writeln!(stderr, "error: {error}");
                return error.exit_code();
            }
            0
        }
        Err(error) => {
            let _ = writeln!(stderr, "error: {error}");
            error.exit_code()
        }
    }
}

fn run_deploy_plan(
    arguments: Vec<OsString>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> i32 {
    match run_deploy_plan_arguments(arguments) {
        Ok(output) => {
            let rendered = if output.json_requested {
                output.machine_json.clone()
            } else {
                render_deploy_plan_human(&output)
            };
            if let Err(error) = stdout
                .write_all(rendered.as_bytes())
                .and_then(|()| stdout.flush())
            {
                let _ = writeln!(stderr, "error: deploy-plan-output-failed: {error}");
                return 1;
            }
            if let Some(error) = output.result_error {
                let _ = writeln!(stderr, "error: {error}");
                return error.exit_code();
            }
            0
        }
        Err(error) => {
            let _ = writeln!(stderr, "error: {error}");
            error.exit_code()
        }
    }
}

fn run_deploy_lineage(
    arguments: Vec<OsString>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> i32 {
    match run_deploy_lineage_arguments(arguments) {
        Ok(output) => {
            let rendered = if output.json_requested {
                output.machine_json.clone()
            } else {
                render_deploy_lineage_human(&output)
            };
            if let Err(error) = stdout
                .write_all(rendered.as_bytes())
                .and_then(|()| stdout.flush())
            {
                let _ = writeln!(stderr, "error: deploy-lineage-output-failed: {error}");
                return 1;
            }
            if let Some(error) = output.result_error {
                let _ = writeln!(stderr, "error: {error}");
                return error.exit_code();
            }
            0
        }
        Err(error) => {
            let _ = writeln!(stderr, "error: {error}");
            error.exit_code()
        }
    }
}

fn deploy_help(stderr: &mut impl Write) -> i32 {
    let help = "error: flag: help requested\nUsage: shopify-theme-composer deploy [OPTIONS]\n\nOptions:\n  --root <ROOT>\n  --store <STORE>\n  --source-class <SOURCE_CLASS>\n  --feature-slug <FEATURE_SLUG>\n  --deploy-branch <DEPLOY_BRANCH>\n  --dist <DIST>\n  --connected-root <CONNECTED_ROOT>\n  --theme-check-mode <THEME_CHECK_MODE>\n  --theme-check-config <THEME_CHECK_CONFIG>\n  --target-theme-id <TARGET_THEME_ID>\n  --target-theme-name <TARGET_THEME_NAME>\n  --target-connected-branch <TARGET_CONNECTED_BRANCH>\n  --ops-purpose <OPS_PURPOSE>\n  --confirm-live <CONFIRM_LIVE>\n  --run-id <RUN_ID>\n  --dry-run\n  --yes\n  --json\n";
    let _ = stderr.write_all(help.as_bytes());
    1
}

fn run_dev(arguments: DevArguments, stdout: &mut impl Write, stderr: &mut impl Write) -> i32 {
    let options = arguments.into_options();
    let dry_run = options.dry_run;
    let json = options.json;
    let watch = options.watch;
    let watch_interval = options.watch_interval;
    let watch_debounce = options.watch_debounce;
    let result = run_dev_boundary(options, PlatformSupport::current(), |options| {
        #[cfg(unix)]
        {
            orchestrate_dev(options, stdout, stderr)
        }
        #[cfg(not(unix))]
        {
            let _ = (options, &mut *stdout, &mut *stderr);
            Err(DevError::new(
                "dev-platform-unsupported",
                "dev runtime orchestration is supported only on Unix",
            ))
        }
    });
    match result {
        Ok(plan) if dry_run => {
            let rendered = if json {
                render_dev_plan_json(&plan).map_err(|error| error.to_string())
            } else {
                Ok(render_dev_plan_human(&plan))
            };
            let written = rendered
                .map_err(|error| format!("serialize dev plan: {error}"))
                .and_then(|rendered| {
                    stdout
                        .write_all(rendered.as_bytes())
                        .map_err(|error| format!("write dev plan: {error}"))
                })
                .and_then(|()| {
                    stdout
                        .flush()
                        .map_err(|error| format!("flush dev plan: {error}"))
                });
            if let Err(context) = written {
                let _ = writeln!(stderr, "error: dev-output-failed: {context}");
                return 1;
            }
            0
        }
        Ok(plan) => {
            #[cfg(unix)]
            {
                match run_dev_lifecycle(plan, watch, watch_interval, watch_debounce, stdout) {
                    Ok(()) => 0,
                    Err(error) => {
                        let _ = writeln!(stderr, "error: {error}");
                        error.exit_code()
                    }
                }
            }
            #[cfg(not(unix))]
            {
                let _ = (plan, watch);
                1
            }
        }
        Err(error) => {
            let _ = writeln!(stderr, "error: {error}");
            error.exit_code()
        }
    }
}

fn run_check<O, E>(
    arguments: CheckArguments,
    purpose: CompositionPurpose,
    stdout: &mut O,
    stderr: &mut E,
) -> i32
where
    O: Write,
    E: Write,
{
    let Some(store) = arguments.store.filter(|store| !store.is_empty()) else {
        return required_flag(stderr, "--store");
    };

    match inspect_composition_for_purpose(&arguments.root, &store, purpose) {
        Ok(plan) => {
            let result = if arguments.json {
                to_pretty_json(plan.evidence())
                    .map_err(|error| format!("serialize check evidence: {error}"))
                    .and_then(|json| {
                        stdout
                            .write_all(json.as_bytes())
                            .map_err(|error| format!("write check evidence: {error}"))
                    })
            } else {
                write_check_summary(stdout, plan.evidence())
                    .map_err(|error| format!("write check summary: {error}"))
            };
            if let Err(context) = result.and_then(|()| {
                stdout
                    .flush()
                    .map_err(|error| format!("flush check output: {error}"))
            }) {
                let _ = writeln!(stderr, "error: output-failed: {context}");
                return 1;
            }
            0
        }
        Err(error) => {
            if arguments.json {
                let json = match error.evidence() {
                    Some(evidence) => to_pretty_json(evidence),
                    None => to_pretty_json(&pre_report_evidence()),
                };
                let written = json
                    .map_err(|reason| format!("serialize failure evidence: {reason}"))
                    .and_then(|json| {
                        stdout
                            .write_all(json.as_bytes())
                            .map_err(|reason| format!("write failure evidence: {reason}"))
                    })
                    .and_then(|()| {
                        stdout
                            .flush()
                            .map_err(|reason| format!("flush failure evidence: {reason}"))
                    });
                if let Err(context) = written {
                    let _ = writeln!(stderr, "error: output-failed: {context}");
                    return 1;
                }
            }
            let _ = writeln!(stderr, "error: {error}");
            error.exit_code()
        }
    }
}

fn write_check_summary(
    output: &mut impl Write,
    evidence: &crate::evidence::CheckEvidence,
) -> io::Result<()> {
    writeln!(
        output,
        "checked {}: src={} store={} overlay_json={} registry_stores={} status={} governance={} theme_name={:?} theme_author={:?} theme_version={:?} theme_source={} theme_source_sha256={}",
        evidence.store,
        evidence.source_root,
        evidence.store_root,
        evidence.overlay_jsons,
        evidence.registry_stores,
        evidence.store_status.as_str(),
        evidence.overlay_governance.status,
        evidence.theme_identity.name,
        evidence.theme_identity.author,
        evidence.theme_identity.version,
        evidence.theme_identity.source_path,
        evidence.theme_identity.source_sha256,
    )
}

fn run_build<O, E>(
    arguments: BuildArguments,
    purpose: CompositionPurpose,
    stdout: &mut O,
    stderr: &mut E,
) -> i32
where
    O: Write,
    E: Write,
{
    let Some(store) = arguments.store.filter(|store| !store.is_empty()) else {
        return required_flag(stderr, "--store");
    };
    let Some(output) = arguments.out.filter(|path| !path.as_os_str().is_empty()) else {
        return required_flag(stderr, "--out");
    };
    let plan = match inspect_composition_with_review_intent(
        &arguments.root,
        &store,
        purpose,
        arguments.overlay_review_intent.as_deref(),
    ) {
        Ok(plan) => plan,
        Err(error) => {
            let _ = writeln!(stderr, "error: {error}");
            return error.exit_code();
        }
    };
    let preflight_status = plan.preflight_status().as_str().to_owned();

    report_materialization(
        materialize(&plan, &output),
        &preflight_status,
        stdout,
        stderr,
    )
}

fn report_materialization<O, E>(
    result: Result<MaterializationOutcome, MaterializationError>,
    preflight_status: &str,
    stdout: &mut O,
    stderr: &mut E,
) -> i32
where
    O: Write,
    E: Write,
{
    match result {
        Ok(outcome) => {
            if write_build_success(stdout, &outcome, preflight_status, None).is_err()
                || stdout.flush().is_err()
            {
                let _ = writeln!(stderr, "error: output-failed: write or flush build result");
                return 1;
            }
            0
        }
        Err(error) => {
            if let Some(outcome) = error.committed_outcome()
                && (write_build_success(
                    stdout,
                    outcome,
                    preflight_status,
                    Some(&error.to_string()),
                )
                .is_err()
                    || stdout.flush().is_err())
            {
                let _ = writeln!(
                    stderr,
                    "error: output-failed: write or flush committed result"
                );
                return 1;
            }
            let _ = writeln!(stderr, "error: {error}; guidance={:?}", error.guidance());
            1
        }
    }
}

fn write_build_success(
    output: &mut impl Write,
    outcome: &MaterializationOutcome,
    preflight_status: &str,
    cleanup_warning: Option<&str>,
) -> io::Result<()> {
    write!(
        output,
        "built theme for {} at {} overlays=true status={} deliverable={} root_sha256={}",
        outcome.store(),
        outcome.requested_output().display(),
        preflight_status,
        outcome.deliverable(),
        outcome.root_sha256(),
    )?;
    if let Some(warning) = cleanup_warning {
        write!(output, " cleanup_warning={warning:?}")?;
    }
    writeln!(output)
}

fn required_flag(stderr: &mut impl Write, flag: &str) -> i32 {
    let _ = writeln!(stderr, "error: {flag} is required");
    1
}

fn missing_command(stdout: &mut impl Write, stderr: &mut impl Write) -> i32 {
    if writeln!(stderr, "error: missing command").is_err() {
        return 1;
    }
    let mut command = Cli::command();
    if let Err(error) = command.write_long_help(&mut *stdout) {
        let _ = writeln!(stderr, "error: failed to write usage: {error}");
        return 1;
    }
    let _ = writeln!(stdout);
    1
}

fn help_requested(arguments: &[OsString], stdout: &mut impl Write, stderr: &mut impl Write) -> i32 {
    match arguments.get(1).and_then(|argument| argument.to_str()) {
        Some("check") | Some("build") | Some("dev") => command_help_to_stderr(arguments, stderr),
        _ => top_level_help_to_stdout(stdout, stderr),
    }
}

fn command_help_to_stderr(arguments: &[OsString], stderr: &mut impl Write) -> i32 {
    let Some(command_name) = arguments.get(1).and_then(|argument| argument.to_str()) else {
        return 1;
    };
    let Some(mut command) = Cli::command().find_subcommand(command_name).cloned() else {
        return 1;
    };

    if writeln!(stderr, "error: flag: help requested").is_err() {
        return 1;
    }
    if let Err(error) = command.write_long_help(&mut *stderr) {
        let _ = writeln!(stderr, "error: failed to write help: {error}");
        return 1;
    }
    let _ = writeln!(stderr);
    1
}

fn top_level_help_to_stdout(stdout: &mut impl Write, stderr: &mut impl Write) -> i32 {
    let mut command = Cli::command();
    if let Err(error) = command.write_long_help(&mut *stdout) {
        let _ = writeln!(stderr, "error: failed to write help: {error}");
        return 1;
    }
    let _ = writeln!(stdout);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::materialize::MaterializationError;
    use crate::composition::plan::{
        inspect_composition_with,
        tests::{preliminary_valid_fixture, review_only_plan_fixture},
    };
    use crate::external::git::RepositoryIdentity;
    use std::cell::RefCell;
    use std::fs;
    use std::rc::Rc;

    #[derive(Clone)]
    struct TraceWriter {
        channel: &'static str,
        bytes: Rc<RefCell<Vec<u8>>>,
        events: Rc<RefCell<Vec<String>>>,
        fail_write: bool,
    }

    impl TraceWriter {
        fn new(channel: &'static str, events: Rc<RefCell<Vec<String>>>) -> Self {
            Self {
                channel,
                bytes: Rc::new(RefCell::new(Vec::new())),
                events,
                fail_write: false,
            }
        }

        fn failing(channel: &'static str, events: Rc<RefCell<Vec<String>>>) -> Self {
            Self {
                fail_write: true,
                ..Self::new(channel, events)
            }
        }

        fn text(&self) -> String {
            String::from_utf8(self.bytes.borrow().clone()).expect("test output is UTF-8")
        }
    }

    impl Write for TraceWriter {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.events
                .borrow_mut()
                .push(format!("{}:write", self.channel));
            if self.fail_write {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "injected write"));
            }
            self.bytes.borrow_mut().extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.events
                .borrow_mut()
                .push(format!("{}:flush", self.channel));
            Ok(())
        }
    }

    #[test]
    fn check_and_build_commands_map_to_distinct_composition_purposes() {
        let check = CompositionCommand::Check(CheckArguments {
            root: PathBuf::from("."),
            store: Some("alpha-store".to_owned()),
            json: true,
        });
        let build = CompositionCommand::Build(BuildArguments {
            root: PathBuf::from("."),
            store: Some("alpha-store".to_owned()),
            out: Some(PathBuf::from("dist/alpha-store")),
            overlay_review_intent: None,
        });

        assert_eq!(check.purpose(), CompositionPurpose::Check);
        assert_eq!(check.purpose().as_str(), "check");
        assert_eq!(build.purpose(), CompositionPurpose::Build);
        assert_eq!(build.purpose().as_str(), "build");
    }

    #[test]
    fn json_plan_error_flushes_stdout_before_writing_stderr() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::new("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", Rc::clone(&events));
        let arguments = [
            "shopify-theme-composer",
            "check",
            "--root",
            "/path-that-does-not-exist",
            "--store",
            "alpha-store",
            "--json",
        ]
        .into_iter()
        .map(OsString::from);

        assert_eq!(run_from_with_io(arguments, &mut stdout, &mut stderr), 1);
        let events = events.borrow();
        let flush = events
            .iter()
            .position(|event| event == "stdout:flush")
            .expect("stdout flush event");
        let stderr_write = events
            .iter()
            .position(|event| event == "stderr:write")
            .expect("stderr write event");
        assert!(flush < stderr_write);
        assert!(stdout.text().starts_with("{\n"));
        assert!(stderr.text().contains("store-registry-invalid"));
    }

    #[test]
    fn json_output_write_failure_is_closed_with_exit_one() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::failing("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", events);
        let arguments = [
            "shopify-theme-composer",
            "check",
            "--root",
            "/path-that-does-not-exist",
            "--store",
            "alpha-store",
            "--json",
        ]
        .into_iter()
        .map(OsString::from);

        assert_eq!(run_from_with_io(arguments, &mut stdout, &mut stderr), 1);
        assert!(stderr.text().contains("output-failed"));
    }

    #[test]
    fn build_review_intent_reaches_composition_validation_unchanged() {
        let fixture = preliminary_valid_fixture();
        fs::write(fixture.path().join("overlays/manifest.json"), b"invalid")
            .expect("write invalid manifest after valid preliminary inputs");
        let output = fixture.path().join(".runtime/review/alpha-store");
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::new("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", events);
        let arguments = vec![
            OsString::from("shopify-theme-composer"),
            OsString::from("build"),
            OsString::from("--root"),
            fixture.path().as_os_str().to_owned(),
            OsString::from("--store"),
            OsString::from("alpha-store"),
            OsString::from("--out"),
            output.as_os_str().to_owned(),
            OsString::from("--overlay-review-intent"),
            OsString::from(" \t\n"),
        ];

        assert_eq!(run_from_with_io(arguments, &mut stdout, &mut stderr), 1);
        assert!(stdout.text().is_empty());
        assert!(stderr.text().contains(
            "overlay-review-intent-invalid: overlay review intent must contain non-whitespace text"
        ));
        assert!(!stderr.text().contains("unexpected argument"));
        assert!(!output.exists());
    }

    #[test]
    fn build_unknown_store_precedes_whitespace_review_intent() {
        let fixture = preliminary_valid_fixture();
        let output = fixture.path().join(".runtime/review/gamma-store");
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::new("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", events);
        let arguments = vec![
            OsString::from("shopify-theme-composer"),
            OsString::from("build"),
            OsString::from("--root"),
            fixture.path().as_os_str().to_owned(),
            OsString::from("--store"),
            OsString::from("gamma-store"),
            OsString::from("--out"),
            output.as_os_str().to_owned(),
            OsString::from("--overlay-review-intent"),
            OsString::from(" \t\n"),
        ];

        assert_eq!(run_from_with_io(arguments, &mut stdout, &mut stderr), 1);
        assert!(stdout.text().is_empty());
        assert!(stderr.text().contains("store-registry-invalid"));
        assert!(!stderr.text().contains("overlay-review-intent-invalid"));
        assert!(!fixture.path().join(".runtime").exists());
        assert!(!fixture.path().join("dist").exists());
    }

    #[test]
    fn build_parser_preserves_nonempty_intent_and_exact_empty_value() {
        for (argument, expected) in [
            ("  inspect current drift  ", "  inspect current drift  "),
            ("", ""),
        ] {
            let parsed = Cli::try_parse_from([
                "shopify-theme-composer",
                "build",
                "--store",
                "alpha-store",
                "--out",
                ".runtime/review/alpha-store",
                "--overlay-review-intent",
                argument,
            ])
            .expect("parse build review intent");
            let Some(CompositionCommand::Build(arguments)) = parsed.command else {
                panic!("expected build command");
            };
            assert_eq!(arguments.overlay_review_intent.as_deref(), Some(expected));
        }
    }

    #[test]
    fn exact_empty_cli_intent_is_absent_at_composition_boundary() {
        let fixture = tempfile::tempdir().expect("create CLI output fixture");
        let output = fixture.path().join("dist/alpha-store");
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::new("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", events);
        let arguments = vec![
            OsString::from("shopify-theme-composer"),
            OsString::from("build"),
            OsString::from("--root"),
            OsString::from("/path-that-does-not-exist"),
            OsString::from("--store"),
            OsString::from("alpha-store"),
            OsString::from("--out"),
            output.as_os_str().to_owned(),
            OsString::from("--overlay-review-intent="),
        ];

        assert_eq!(run_from_with_io(arguments, &mut stdout, &mut stderr), 1);
        assert!(stdout.text().is_empty());
        assert!(stderr.text().contains("store-registry-invalid"));
        assert!(!stderr.text().contains("overlay-review-intent-invalid"));
        assert!(!stderr.text().contains("unexpected argument"));
        assert!(!output.exists());
    }

    #[cfg(all(
        unix,
        any(target_vendor = "apple", target_os = "linux", target_os = "android")
    ))]
    #[test]
    fn review_only_success_and_dist_failure_keep_cli_output_contract() {
        let (runtime_fixture, runtime_plan) = review_only_plan_fixture();
        let runtime_output = runtime_plan
            .repository()
            .project_root
            .join(".runtime/review/alpha-store");
        let outcome = materialize(&runtime_plan, &runtime_output)
            .expect("publish review-only runtime for CLI report");
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::new("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", events);

        assert_eq!(
            report_materialization(Ok(outcome), "review-only", &mut stdout, &mut stderr),
            0
        );
        assert_eq!(
            stdout.text(),
            format!(
                "built theme for alpha-store at {} overlays=true status=review-only deliverable=false root_sha256={}\n",
                runtime_output.display(),
                runtime_plan.root_sha256()
            )
        );
        assert!(stderr.text().is_empty());
        drop(runtime_fixture);

        let (dist_fixture, dist_plan) = review_only_plan_fixture();
        let dist_output = dist_plan.repository().project_root.join("dist/alpha-store");
        let error = materialize(&dist_plan, &dist_output)
            .expect_err("review-only dist must fail before CLI success output");
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::new("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", events);

        assert_eq!(
            report_materialization(Err(error), "review-only", &mut stdout, &mut stderr),
            1
        );
        assert!(stdout.text().is_empty());
        assert!(stderr.text().contains("materialize validate"));
        assert!(
            stderr
                .text()
                .contains("review-only output must stay in the project .runtime tree")
        );
        assert!(stderr.text().contains("guidance="));
        assert!(!dist_output.exists());
        drop(dist_fixture);
    }

    #[cfg(all(
        unix,
        any(target_vendor = "apple", target_os = "linux", target_os = "android")
    ))]
    #[test]
    fn review_only_committed_cleanup_reports_fact_before_error_with_false_deliverability() {
        let (fixture, plan) = review_only_plan_fixture();
        let output = plan
            .repository()
            .project_root
            .join(".runtime/review/alpha-store");
        let outcome = materialize(&plan, &output).expect("publish review-only outcome");
        let error = MaterializationError::PublishedCleanup {
            outcome: Box::new(outcome),
            context: "backup: injected cleanup failure".to_owned(),
            guidance: "inspect committed cleanup residue".to_owned(),
            recovery_paths: Vec::new(),
        };
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::new("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", Rc::clone(&events));

        assert_eq!(
            report_materialization(Err(error), "review-only", &mut stdout, &mut stderr),
            1
        );
        assert!(stdout.text().contains("status=review-only"));
        assert!(stdout.text().contains("deliverable=false"));
        assert!(
            stdout
                .text()
                .contains("cleanup_warning=\"materialize cleanup after commit:")
        );
        assert!(!stdout.text().contains("deliverable=true"));
        assert!(stderr.text().contains("materialize cleanup after commit"));
        let events = events.borrow();
        let flush = events
            .iter()
            .position(|event| event == "stdout:flush")
            .expect("stdout flush event");
        let stderr_write = events
            .iter()
            .position(|event| event == "stderr:write")
            .expect("stderr write event");
        assert!(flush < stderr_write);
        drop(fixture);
    }

    #[cfg(all(
        unix,
        any(target_vendor = "apple", target_os = "linux", target_os = "android")
    ))]
    #[test]
    fn published_cleanup_prints_committed_fact_flushes_then_reports_error() {
        let fixture = tempfile::tempdir().expect("create CLI fixture");
        let root = fixture.path().join("project");
        copy_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        let git_dir = fixture.path().join("git-dir");
        let common_dir = fixture.path().join("git-common-dir");
        fs::create_dir(&git_dir).expect("create fake git dir");
        fs::create_dir(&common_dir).expect("create fake common dir");
        let plan = inspect_composition_with(&root, "alpha-store", |canonical_root| {
            Ok(RepositoryIdentity {
                project_root: canonical_root.to_path_buf(),
                git_dir,
                common_dir,
                object_format: "sha1".to_owned(),
            })
        })
        .expect("create plan");
        let output = plan.repository().project_root.join("dist/alpha-store");
        let outcome = materialize(&plan, output).expect("create committed outcome");
        let error = MaterializationError::PublishedCleanup {
            outcome: Box::new(outcome),
            context: "backup: injected cleanup failure".to_owned(),
            guidance: "inspect committed cleanup residue".to_owned(),
            recovery_paths: Vec::new(),
        };
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut stdout = TraceWriter::new("stdout", Rc::clone(&events));
        let mut stderr = TraceWriter::new("stderr", Rc::clone(&events));

        assert_eq!(
            report_materialization(Err(error), "ready", &mut stdout, &mut stderr),
            1
        );
        let stdout_text = stdout.text();
        assert!(stdout_text.contains("deliverable=true"));
        assert!(stdout_text.contains("cleanup_warning=\"materialize cleanup after commit:"));
        assert!(!stdout_text.contains("deliverable=false"));
        assert!(stderr.text().contains("materialize cleanup after commit"));
        let events = events.borrow();
        let flush = events
            .iter()
            .position(|event| event == "stdout:flush")
            .expect("stdout flush event");
        let stderr_write = events
            .iter()
            .position(|event| event == "stderr:write")
            .expect("stderr write event");
        assert!(flush < stderr_write);
    }

    #[cfg(all(
        unix,
        any(target_vendor = "apple", target_os = "linux", target_os = "android")
    ))]
    fn copy_tree(source: &std::path::Path, destination: &std::path::Path) {
        fs::create_dir_all(destination).expect("create fixture directory");
        for entry in fs::read_dir(source).expect("read fixture directory") {
            let entry = entry.expect("read fixture entry");
            let source_path = entry.path();
            let destination_path = destination.join(entry.file_name());
            if entry.file_type().expect("fixture entry type").is_dir() {
                copy_tree(&source_path, &destination_path);
            } else {
                fs::copy(source_path, destination_path).expect("copy fixture file");
            }
        }
    }
}
