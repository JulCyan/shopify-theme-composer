use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;
use std::rc::Rc;

use shopify_theme_composer::deploy::connected::{
    ConnectedGitCall, ConnectedGitRunner, ConnectedProcessError,
};
use shopify_theme_composer::deploy::plan::ThemeCheckMode;
use shopify_theme_composer::deploy::preflight::{
    ExecutionPreflightOptions, prepare_execution_with_runners,
};
use shopify_theme_composer::deploy::target::{
    RequestOptions, TargetProcessContext, ThemeListProcessError, ThemeListRunner,
    new_requested_target,
};

const BRANCH: &str = "deploy/config/store/catalog";
const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const URL: &str = "ssh://synthetic@example.invalid/theme.git";

struct TargetRunner {
    events: Rc<RefCell<Vec<String>>>,
    output: Option<Result<Vec<u8>, ThemeListProcessError>>,
}

impl ThemeListRunner for TargetRunner {
    fn run_theme_list(
        &mut self,
        _context: &TargetProcessContext,
        shopify_store: &str,
    ) -> Result<Vec<u8>, ThemeListProcessError> {
        self.events
            .borrow_mut()
            .push(format!("shopify:{shopify_store}"));
        self.output.take().expect("one target list result")
    }
}

struct ConnectedRunner {
    events: Rc<RefCell<Vec<String>>>,
    outputs: VecDeque<Result<Vec<u8>, ConnectedProcessError>>,
}

impl ConnectedGitRunner for ConnectedRunner {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        self.events.borrow_mut().push(format!(
            "git:{}",
            call.arguments
                .iter()
                .map(|argument| argument.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ")
        ));
        self.outputs.pop_front().expect("one connected result")
    }
}

fn request(source_class: &str) -> shopify_theme_composer::deploy::target::RequestedTarget {
    new_requested_target(RequestOptions {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_class: source_class.to_owned(),
        deploy_branch: BRANCH.to_owned(),
        ops_purpose: "catalog".to_owned(),
        target_theme_id: "42".to_owned(),
        target_theme_name: String::new(),
        expected_role: String::new(),
        expected_connected_branch: BRANCH.to_owned(),
    })
    .expect("construct target request")
}

fn target_output(role: &str) -> Vec<u8> {
    format!(r#"[{{"id":"42","name":"Target Theme","role":"{role}"}}]"#).into_bytes()
}

fn connected_outputs() -> VecDeque<Result<Vec<u8>, ConnectedProcessError>> {
    VecDeque::from([
        Ok(URL.as_bytes().to_vec()),
        Ok(URL.as_bytes().to_vec()),
        Ok(BRANCH.as_bytes().to_vec()),
        Ok(Vec::new()),
        Ok(HEAD.as_bytes().to_vec()),
    ])
}

fn options<'a>(
    project_root: &'a Path,
    connected_root: &'a Path,
    requested_target: &'a shopify_theme_composer::deploy::target::RequestedTarget,
    source_class: &'a str,
) -> ExecutionPreflightOptions<'a> {
    ExecutionPreflightOptions {
        project_root,
        connected_root,
        source_class,
        deploy_branch: BRANCH,
        target_theme_id: "42",
        target_theme_name: "",
        target_connected_branch: BRANCH,
        confirm_live: "",
        theme_check_mode: "none",
        theme_check_mode_explicit: false,
        requested_target,
    }
}

#[test]
fn successful_non_live_preflight_freezes_target_identity_and_all_five_connected_calls() {
    let temporary = tempfile::tempdir().expect("create preflight root");
    let connected_root = temporary.path().join("connected");
    let requested = request("config");
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut target = TargetRunner {
        events: Rc::clone(&events),
        output: Some(Ok(target_output("unpublished"))),
    };
    let mut connected = ConnectedRunner {
        events: Rc::clone(&events),
        outputs: connected_outputs(),
    };

    let prepared = prepare_execution_with_runners(
        options(temporary.path(), &connected_root, &requested, "config"),
        &mut target,
        &mut connected,
    )
    .expect("prepare non-Live execution");
    assert_eq!(prepared.theme_check_mode, ThemeCheckMode::None);
    assert_eq!(prepared.target.theme_id, "42");
    assert_eq!(prepared.target.connected_branch, BRANCH);
    assert_eq!(prepared.connected.head, HEAD);
    assert_eq!(prepared.connected.identity.fetch_url, URL.as_bytes());
    assert_eq!(
        events.borrow().as_slice(),
        [
            "shopify:example.myshopify.com",
            "git:remote get-url origin",
            "git:remote get-url --push --all origin",
            "git:rev-parse --abbrev-ref HEAD",
            "git:status --porcelain --untracked-files=all --ignored=matching",
            "git:rev-parse HEAD",
        ]
    );
}

#[test]
fn missing_selectors_stop_before_shopify_and_live_gates_stop_before_connected_git() {
    let temporary = tempfile::tempdir().expect("create preflight root");
    let connected_root = temporary.path().join("connected");
    let requested = request("main");

    for (missing_selector, missing_branch, phase) in [
        (true, false, "target-identity-validation"),
        (false, true, "target-connected-branch-validation"),
    ] {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut target = TargetRunner {
            events: Rc::clone(&events),
            output: None,
        };
        let mut connected = ConnectedRunner {
            events: Rc::clone(&events),
            outputs: VecDeque::new(),
        };
        let mut configured = options(temporary.path(), &connected_root, &requested, "main");
        if missing_selector {
            configured.target_theme_id = "\u{205f}\u{3000}";
        }
        if missing_branch {
            configured.target_connected_branch = "\u{205f}\u{3000}";
        }
        let error = prepare_execution_with_runners(configured, &mut target, &mut connected)
            .expect_err("missing execute identity must fail");
        assert_eq!(error.phase(), phase);
        assert!(events.borrow().is_empty());
    }

    for (confirm, mode, explicit, phase) in [
        ("42", "post", true, "live-theme-check-gate"),
        ("wrong", "pre", true, "live-confirmation-gate"),
    ] {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut target = TargetRunner {
            events: Rc::clone(&events),
            output: Some(Ok(target_output("main"))),
        };
        let mut connected = ConnectedRunner {
            events: Rc::clone(&events),
            outputs: VecDeque::new(),
        };
        let mut configured = options(temporary.path(), &connected_root, &requested, "main");
        configured.confirm_live = confirm;
        configured.theme_check_mode = mode;
        configured.theme_check_mode_explicit = explicit;
        let error = prepare_execution_with_runners(configured, &mut target, &mut connected)
            .expect_err("Live gate must stop before connected Git");
        assert_eq!(error.phase(), phase);
        assert_eq!(
            events.borrow().as_slice(),
            ["shopify:example.myshopify.com"]
        );
    }
}

#[test]
fn implicit_live_mode_becomes_pre_and_non_live_invalid_mode_waits_until_connected_git_finishes() {
    let temporary = tempfile::tempdir().expect("create preflight root");
    let connected_root = temporary.path().join("connected");

    let requested = request("main");
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut target = TargetRunner {
        events: Rc::clone(&events),
        output: Some(Ok(target_output("live"))),
    };
    let mut connected = ConnectedRunner {
        events: Rc::clone(&events),
        outputs: connected_outputs(),
    };
    let mut configured = options(temporary.path(), &connected_root, &requested, "main");
    configured.confirm_live = "42";
    let prepared = prepare_execution_with_runners(configured, &mut target, &mut connected)
        .expect("implicit Live mode becomes pre");
    assert_eq!(prepared.theme_check_mode, ThemeCheckMode::Pre);
    assert_eq!(events.borrow().len(), 6);

    let requested = request("config");
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut target = TargetRunner {
        events: Rc::clone(&events),
        output: Some(Ok(target_output("unpublished"))),
    };
    let mut connected = ConnectedRunner {
        events: Rc::clone(&events),
        outputs: connected_outputs(),
    };
    let mut configured = options(temporary.path(), &connected_root, &requested, "config");
    configured.theme_check_mode = "invalid";
    configured.theme_check_mode_explicit = true;
    let error = prepare_execution_with_runners(configured, &mut target, &mut connected)
        .expect_err("non-Live invalid mode is late plan validation");
    assert_eq!(error.phase(), "plan-validation");
    assert_eq!(events.borrow().len(), 6);
}

#[test]
fn connected_identity_and_head_failures_keep_distinct_high_level_phases_and_exit_codes() {
    let temporary = tempfile::tempdir().expect("create preflight root");
    let connected_root = temporary.path().join("connected");
    let requested = request("config");

    for (outputs, phase, expected_code, expected_calls) in [
        (
            VecDeque::from([Err(ConnectedProcessError::Exit(Some(23)))]),
            "connected-repository-identity",
            Some(23),
            2usize,
        ),
        (
            VecDeque::from([
                Ok(URL.as_bytes().to_vec()),
                Ok(URL.as_bytes().to_vec()),
                Err(ConnectedProcessError::Exit(Some(17))),
            ]),
            "deploy-lineage-parent-resolution",
            Some(17),
            4usize,
        ),
    ] {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut target = TargetRunner {
            events: Rc::clone(&events),
            output: Some(Ok(target_output("unpublished"))),
        };
        let mut connected = ConnectedRunner {
            events: Rc::clone(&events),
            outputs,
        };
        let error = prepare_execution_with_runners(
            options(temporary.path(), &connected_root, &requested, "config"),
            &mut target,
            &mut connected,
        )
        .expect_err("connected process failure must stop preflight");
        assert_eq!(error.phase(), phase);
        assert_eq!(error.exit_code(), expected_code);
        assert_eq!(events.borrow().len(), expected_calls);
    }
}
