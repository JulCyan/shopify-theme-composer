use std::io::{self, Write};
use std::path::Path;
use std::process::{ExitStatus, Output};

use crate::external::shopify::{
    DevCommand, ListCommand, PushCommand, resolve_allocated_development_theme,
    resolve_existing_development_theme, run_list, run_push, spawn_dev,
};

use super::supervisor::{self, ChildResult};
use super::watch::{PreparedWatch, WatchSettings, prepare_watch};
use super::{DevError, DevPlan, GoDuration, render_dev_live_declaration};

trait LifecycleOperations {
    fn list(&mut self, command: &ListCommand) -> io::Result<Output>;
    fn push(&mut self, command: &PushCommand) -> io::Result<Output>;
    fn run_dev(&mut self, command: &DevCommand) -> io::Result<ExitStatus>;
    fn prepare_watch(&mut self, plan: &DevPlan, settings: WatchSettings) -> Result<(), DevError>;
    fn run_watched_dev(&mut self, command: &DevCommand) -> Result<ChildResult, DevError>;
}

#[derive(Default)]
struct ProductionLifecycleOperations {
    prepared_watch: Option<PreparedWatch>,
}

impl LifecycleOperations for ProductionLifecycleOperations {
    fn list(&mut self, command: &ListCommand) -> io::Result<Output> {
        run_list(command)
    }

    fn push(&mut self, command: &PushCommand) -> io::Result<Output> {
        run_push(command)
    }

    fn run_dev(&mut self, command: &DevCommand) -> io::Result<ExitStatus> {
        spawn_dev(command)?.wait()
    }

    fn prepare_watch(&mut self, plan: &DevPlan, settings: WatchSettings) -> Result<(), DevError> {
        self.prepared_watch = Some(prepare_watch(plan, settings)?);
        Ok(())
    }

    fn run_watched_dev(&mut self, command: &DevCommand) -> Result<ChildResult, DevError> {
        let prepared = self.prepared_watch.take().ok_or_else(|| {
            DevError::new(
                "dev-watch-readiness-missing",
                "watch supervisor started without a proven initial runtime capture",
            )
        })?;
        supervisor::run(command, prepared)
    }
}

pub(crate) fn run(
    plan: DevPlan,
    watch: bool,
    watch_interval: GoDuration,
    watch_debounce: GoDuration,
    stdout: &mut impl Write,
) -> Result<(), DevError> {
    run_with_watch_operations(
        plan,
        watch,
        WatchSettings {
            interval: watch_interval,
            debounce: watch_debounce,
        },
        stdout,
        &mut ProductionLifecycleOperations::default(),
    )
}

#[cfg(test)]
fn run_with_operations<O>(
    plan: DevPlan,
    watch: bool,
    stdout: &mut impl Write,
    operations: &mut O,
) -> Result<(), DevError>
where
    O: LifecycleOperations,
{
    run_with_watch_operations(
        plan,
        watch,
        WatchSettings {
            interval: GoDuration::from_nanos(500_000_000),
            debounce: GoDuration::from_nanos(300_000_000),
        },
        stdout,
        operations,
    )
}

fn run_with_watch_operations<O>(
    plan: DevPlan,
    watch: bool,
    watch_settings: WatchSettings,
    stdout: &mut impl Write,
    operations: &mut O,
) -> Result<(), DevError>
where
    O: LifecycleOperations,
{
    write_flushed(
        stdout,
        render_dev_live_declaration(&plan, watch).as_bytes(),
        "live dev declaration",
    )?;
    let project_root = project_root(&plan)?;
    let command = if plan.development_theme_command.is_empty() {
        DevCommand::new(
            project_root,
            &plan.environment,
            plan.theme.clone(),
            &plan.runtime_root,
            plan.port,
            &plan.live_reload,
        )
    } else {
        let context = plan.development_context.as_deref().ok_or_else(|| {
            DevError::new(
                "dev-worktree-plan-invalid",
                "unique Development plan is missing its frozen context",
            )
        })?;
        write_flushed(
            stdout,
            format!(
                "resolving isolated Development theme: context={context} bootstrap_write=if-missing publish=false\n"
            )
            .as_bytes(),
            "Development allocation declaration",
        )?;
        let list = operations
            .list(&ListCommand::new(
                project_root,
                &plan.shopify_store,
                context,
            ))
            .map_err(|error| {
                retained_state_error(
                    &plan,
                    "development-theme-list-start-failed",
                    format!("start Shopify Development theme lookup for {context:?}: {error}"),
                )
            })?;
        let theme_id = match resolve_existing_development_theme(&list, context) {
            Ok(Some(theme_id)) => theme_id,
            Ok(None) => {
                let pushed = operations
                    .push(&PushCommand::new(
                        project_root,
                        &plan.environment,
                        &plan.runtime_root,
                        context,
                    ))
                    .map_err(|error| {
                        retained_state_error(
                            &plan,
                            "development-theme-bootstrap-start-failed",
                            format!(
                                "start Shopify Development theme allocation for {context:?}: {error}"
                            ),
                        )
                    })?;
                resolve_allocated_development_theme(&pushed, context).map_err(|error| {
                    retained_state_error(&plan, error.category(), error.context())
                })?
            }
            Err(error) => {
                return Err(retained_state_error(
                    &plan,
                    error.category(),
                    error.context(),
                ));
            }
        };

        let lifecycle = format!(
            "development theme resolved: id={theme_id} context={context}\n\
development themes: {}\n\
cleanup is manual; stopping dev does not delete the theme: {}\n",
            development_theme_list_command(&plan),
            development_theme_delete_command(&plan, &theme_id),
        );
        write_flushed(
            stdout,
            lifecycle.as_bytes(),
            "Development lifecycle guidance",
        )?;
        DevCommand::for_resolved_development_theme(
            project_root,
            &plan.environment,
            &plan.runtime_root,
            plan.port,
            &plan.live_reload,
            theme_id,
        )
    };

    let child = if watch {
        operations.prepare_watch(&plan, watch_settings)?;
        operations.run_watched_dev(&command)?
    } else {
        let status = operations.run_dev(&command).map_err(|error| {
            DevError::new(
                "dev-shopify-start-failed",
                format!("start or wait for Shopify theme dev: {error}"),
            )
        })?;
        ChildResult::from_status(status)
    };
    finish_child(child)
}

fn finish_child(child: ChildResult) -> Result<(), DevError> {
    match child {
        ChildResult::Exited(0) => Ok(()),
        ChildResult::Exited(code) => Err(DevError::new(
            "dev-shopify-exited",
            format!("Shopify theme dev exited with status {code}"),
        )
        .with_exit_code(code)),
        ChildResult::Signaled => Err(DevError::new(
            "dev-shopify-exited",
            "Shopify theme dev terminated without an exit code",
        )),
        ChildResult::Internal(context) => Err(DevError::new("dev-shopify-start-failed", context)),
    }
}

fn project_root(plan: &DevPlan) -> Result<&Path, DevError> {
    plan.toml_path.parent().ok_or_else(|| {
        DevError::new(
            "dev-project-root-invalid",
            "prepared TOML path did not have a project-root parent",
        )
    })
}

fn write_flushed(output: &mut impl Write, bytes: &[u8], description: &str) -> Result<(), DevError> {
    output
        .write_all(bytes)
        .and_then(|()| output.flush())
        .map_err(|error| {
            DevError::new(
                "dev-output-failed",
                format!("write or flush {description}: {error}"),
            )
        })
}

fn retained_state_error(
    plan: &DevPlan,
    category: impl Into<String>,
    context: impl AsRef<str>,
) -> DevError {
    DevError::new(
        category,
        format!(
            "{}; local worktree state was retained; inspect Development themes with: {}; delete only an exact target with: {}",
            context.as_ref(),
            development_theme_list_command(plan),
            development_theme_delete_command(plan, "<theme-id>"),
        ),
    )
}

fn development_theme_list_command(plan: &DevPlan) -> String {
    format!(
        "shopify theme list --store {} --role development --json",
        plan.shopify_store
    )
}

fn development_theme_delete_command(plan: &DevPlan, theme_id: &str) -> String {
    format!(
        "shopify theme delete --store {} --theme {theme_id}",
        plan.shopify_store
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::{self, Write};
    use std::os::unix::process::ExitStatusExt as _;
    use std::path::PathBuf;
    use std::process::{ExitStatus, Output};
    use std::rc::Rc;

    use crate::composition::plan::tests::review_only_plan_fixture;
    use crate::dev::supervisor::ChildResult;
    use crate::dev::watch::WatchSettings;
    use crate::dev::{
        DevError, DevOptions, DevPlan, DevPlanInput, HydrationPlan, ProvenComposition,
    };
    use crate::external::shopify::{DevCommand, ListCommand, PushCommand};

    use super::{LifecycleOperations, run_with_operations};

    fn status(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    fn output(code: i32, stdout: &[u8]) -> Output {
        Output {
            status: status(code),
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
        }
    }

    fn plan(unique: bool, explicit_theme: Option<&str>) -> DevPlan {
        let (_fixture, composition_plan) = review_only_plan_fixture();
        let mut options = DevOptions::try_parse_from([
            "dev",
            "--root",
            "/synthetic/project",
            "--store",
            "alpha-store",
            "--watch=false",
        ])
        .expect("parse lifecycle options");
        options.theme = explicit_theme.unwrap_or_default().to_owned();
        options.worktree_dev = unique;
        DevPlan::from_input(DevPlanInput {
            options,
            shopify_store: "example.myshopify.com".to_owned(),
            runtime_root: PathBuf::from("/synthetic/project/.runtime/shopify/alpha-store"),
            environment: if unique {
                "dev-alpha-store-wt-0123456789ab".to_owned()
            } else {
                "dev-alpha-store".to_owned()
            },
            port: if unique { 49_321 } else { 9_292 },
            toml_path: PathBuf::from("/synthetic/project/shopify.theme.toml"),
            development_theme_command: if unique {
                vec!["theme".to_owned(), "push".to_owned()]
            } else {
                Vec::new()
            },
            development_context: unique.then(|| "Development (012345-alpha-host)".to_owned()),
            worktree_identity: unique.then(|| "0123456789abcdef".to_owned()),
            hydration: HydrationPlan::not_required(),
            composition: ProvenComposition::from_composition(&composition_plan),
        })
    }

    struct TraceWriter {
        bytes: Vec<u8>,
        events: Rc<RefCell<Vec<&'static str>>>,
    }

    impl TraceWriter {
        fn new(events: Rc<RefCell<Vec<&'static str>>>) -> Self {
            Self {
                bytes: Vec::new(),
                events,
            }
        }
    }

    impl Write for TraceWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.events.borrow_mut().push("stdout-write");
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.events.borrow_mut().push("stdout-flush");
            Ok(())
        }
    }

    struct RecordingOperations {
        events: Rc<RefCell<Vec<&'static str>>>,
        list: VecDeque<io::Result<Output>>,
        push: VecDeque<io::Result<Output>>,
        dev: VecDeque<io::Result<ExitStatus>>,
    }

    impl RecordingOperations {
        fn new(events: Rc<RefCell<Vec<&'static str>>>) -> Self {
            Self {
                events,
                list: VecDeque::new(),
                push: VecDeque::new(),
                dev: VecDeque::new(),
            }
        }
    }

    impl LifecycleOperations for RecordingOperations {
        fn list(&mut self, _command: &ListCommand) -> io::Result<Output> {
            self.events.borrow_mut().push("list");
            self.list.pop_front().expect("configured list result")
        }

        fn push(&mut self, _command: &PushCommand) -> io::Result<Output> {
            self.events.borrow_mut().push("push");
            self.push.pop_front().expect("configured push result")
        }

        fn run_dev(&mut self, _command: &DevCommand) -> io::Result<ExitStatus> {
            self.events.borrow_mut().push("dev");
            self.dev.pop_front().expect("configured dev result")
        }

        fn prepare_watch(
            &mut self,
            _plan: &DevPlan,
            _settings: WatchSettings,
        ) -> Result<(), DevError> {
            self.events.borrow_mut().push("watch-ready");
            Ok(())
        }

        fn run_watched_dev(&mut self, _command: &DevCommand) -> Result<ChildResult, DevError> {
            self.events.borrow_mut().push("signal-register");
            self.events.borrow_mut().push("dev");
            self.dev
                .pop_front()
                .expect("configured watched dev result")
                .map(ChildResult::from_status)
                .map_err(|error| DevError::new("dev-shopify-start-failed", error.to_string()))
        }
    }

    #[test]
    fn existing_context_flushes_declarations_then_lists_and_devs_without_push() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut operations = RecordingOperations::new(events.clone());
        operations.list.push_back(Ok(output(
            0,
            br#"[{"id":"004242","name":"Development (012345-alpha-host)","role":"development"}]"#,
        )));
        operations.dev.push_back(Ok(status(0)));
        let mut stdout = TraceWriter::new(events.clone());

        run_with_operations(plan(true, None), false, &mut stdout, &mut operations)
            .expect("reuse existing development theme");

        assert_eq!(
            *events.borrow(),
            [
                "stdout-write",
                "stdout-flush",
                "stdout-write",
                "stdout-flush",
                "list",
                "stdout-write",
                "stdout-flush",
                "dev",
            ]
        );
        assert_eq!(
            String::from_utf8(stdout.bytes).expect("UTF-8 lifecycle output"),
            "dev plan for alpha-store: runtime=/synthetic/project/.runtime/shopify/alpha-store environment=dev-alpha-store-wt-0123456789ab overlays=true remote_write=true\n\
dev target: store=alpha-store role=development environment=dev-alpha-store-wt-0123456789ab context=Development (012345-alpha-host) worktree=0123456789abcdef theme=pending-context-allocation port=49321 remote_write=true publish=false nodelete=true theme_editor_sync=true runtime_json_sync=false\n\
resolving isolated Development theme: context=Development (012345-alpha-host) bootstrap_write=if-missing publish=false\n\
development theme resolved: id=004242 context=Development (012345-alpha-host)\n\
development themes: shopify theme list --store example.myshopify.com --role development --json\n\
cleanup is manual; stopping dev does not delete the theme: shopify theme delete --store example.myshopify.com --theme 004242\n"
        );
    }

    #[test]
    fn absent_context_pushes_once_and_valid_allocation_wins_over_nonzero_status() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut operations = RecordingOperations::new(events.clone());
        operations.list.push_back(Ok(output(0, b"[]")));
        operations.push.push_back(Ok(output(
            23,
            br#"{"theme":{"id":424242,"role":"development"}}"#,
        )));
        operations.dev.push_back(Ok(status(0)));
        let mut stdout = TraceWriter::new(events.clone());

        run_with_operations(plan(true, None), false, &mut stdout, &mut operations)
            .expect("valid allocation continues despite seed-upload status");

        assert_eq!(
            *events.borrow(),
            [
                "stdout-write",
                "stdout-flush",
                "stdout-write",
                "stdout-flush",
                "list",
                "push",
                "stdout-write",
                "stdout-flush",
                "dev",
            ]
        );
        assert!(
            String::from_utf8(stdout.bytes)
                .unwrap()
                .contains("id=424242")
        );
    }

    #[test]
    fn lookup_and_bootstrap_failures_stop_before_dev_with_retained_state_guidance() {
        let cases = [
            (
                output(17, b"not-json"),
                None,
                "development-theme-list-failed",
                vec!["list"],
            ),
            (
                output(0, b"not-json"),
                None,
                "development-theme-list-invalid",
                vec!["list"],
            ),
            (
                output(0, b"[]"),
                Some(output(19, b"not-json")),
                "development-theme-bootstrap-failed",
                vec!["list", "push"],
            ),
            (
                output(0, b"[]"),
                Some(output(0, b"not-json")),
                "development-theme-bootstrap-invalid",
                vec!["list", "push"],
            ),
        ];

        for (listed, pushed, category, family_events) in cases {
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut operations = RecordingOperations::new(events.clone());
            operations.list.push_back(Ok(listed));
            if let Some(pushed) = pushed {
                operations.push.push_back(Ok(pushed));
            }
            let mut stdout = TraceWriter::new(events.clone());

            let error = run_with_operations(plan(true, None), false, &mut stdout, &mut operations)
                .expect_err("invalid lookup/bootstrap must stop before dev");

            assert_eq!(error.category(), category);
            assert!(
                error
                    .context()
                    .contains("local worktree state was retained")
            );
            assert!(error.context().contains(
                "shopify theme list --store example.myshopify.com --role development --json"
            ));
            assert!(
                error.context().contains(
                    "shopify theme delete --store example.myshopify.com --theme <theme-id>"
                )
            );
            let observed = events
                .borrow()
                .iter()
                .copied()
                .filter(|event| matches!(*event, "list" | "push" | "dev"))
                .collect::<Vec<_>>();
            assert_eq!(observed, family_events);
        }
    }

    #[test]
    fn watch_allocates_then_proves_readiness_registers_signals_and_starts_dev() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut operations = RecordingOperations::new(events.clone());
        operations.list.push_back(Ok(output(
            0,
            br#"[{"id":"004242","name":"Development (012345-alpha-host)","role":"development"}]"#,
        )));
        operations.dev.push_back(Ok(status(0)));
        let mut stdout = TraceWriter::new(events.clone());

        run_with_operations(plan(true, None), true, &mut stdout, &mut operations)
            .expect("watch lifecycle starts after readiness");

        assert_eq!(
            *events.borrow(),
            [
                "stdout-write",
                "stdout-flush",
                "stdout-write",
                "stdout-flush",
                "list",
                "stdout-write",
                "stdout-flush",
                "watch-ready",
                "signal-register",
                "dev",
            ]
        );
        assert!(
            String::from_utf8(stdout.bytes)
                .unwrap()
                .contains("runtime_json_sync=true")
        );
    }

    #[test]
    fn normal_and_explicit_no_watch_start_dev_without_allocation() {
        for explicit in [None, Some("424242")] {
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut operations = RecordingOperations::new(events.clone());
            operations.dev.push_back(Ok(status(0)));
            let mut stdout = TraceWriter::new(events.clone());

            run_with_operations(plan(false, explicit), false, &mut stdout, &mut operations)
                .expect("normal no-watch lifecycle");

            assert_eq!(*events.borrow(), ["stdout-write", "stdout-flush", "dev"]);
        }
    }

    #[test]
    fn positive_child_status_is_preserved_and_internal_failures_fallback_to_one() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut operations = RecordingOperations::new(events.clone());
        operations.dev.push_back(Ok(status(23)));
        let mut stdout = TraceWriter::new(events.clone());

        let error = run_with_operations(plan(false, None), false, &mut stdout, &mut operations)
            .expect_err("positive child status is an execution failure");
        assert_eq!(error.exit_code(), 23);

        let events = Rc::new(RefCell::new(Vec::new()));
        let mut operations = RecordingOperations::new(events.clone());
        operations
            .dev
            .push_back(Err(io::Error::other("synthetic wait failure")));
        let mut stdout = TraceWriter::new(events);
        let error = run_with_operations(plan(false, None), false, &mut stdout, &mut operations)
            .expect_err("internal wait failure");
        assert_eq!(error.exit_code(), 1);
    }
}
