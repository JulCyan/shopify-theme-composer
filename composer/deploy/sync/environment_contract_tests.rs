use std::ffi::OsString;

use super::{SyncGitEnvironment, noninteractive_environment};

fn pair(key: &str, value: &str) -> (OsString, OsString) {
    (OsString::from(key), OsString::from(value))
}

fn entries(values: &[(OsString, OsString)]) -> Vec<String> {
    values
        .iter()
        .map(|(key, value)| format!("{}={}", key.to_string_lossy(), value.to_string_lossy()))
        .collect()
}

#[test]
fn lookup_is_reverse_unicode15_equal_fold_but_removal_is_unicode_upper_exact() {
    let source = vec![
        pair("INHERITANCE_SENTINEL", "kept"),
        pair("git_askpass", "first"),
        pair("GIT_AS\u{212a}PASS", "  raw-second\u{3000}"),
        pair("SSH_ASKPASS", "\u{3000}"),
    ];

    let environment = noninteractive_environment(&source, SyncGitEnvironment::NonInteractive);
    let rendered = entries(&environment);

    assert_eq!(rendered[0], "INHERITANCE_SENTINEL=kept");
    assert_eq!(rendered[1], "GIT_ASKPASS=  raw-second\u{3000}");
    assert_eq!(
        &rendered[rendered.len() - 6..],
        [
            "GIT_TERMINAL_PROMPT=0",
            "GCM_INTERACTIVE=never",
            "GIT_ASKPASS=  raw-second\u{3000}",
            "SSH_ASKPASS=/usr/bin/false",
            "SSH_ASKPASS_REQUIRE=never",
            "GIT_SSH_COMMAND=ssh -oBatchMode=yes",
        ]
    );
    assert!(!rendered.iter().any(|entry| entry == "git_askpass=first"));
}

#[test]
fn ssh_command_is_unicode_trimmed_and_replaces_every_ascii_regex_batch_mode_match() {
    let source = vec![
        pair("SSH_ASKPASS", "  /synthetic/askpass\u{3000}"),
        pair(
            "GIT_SSH_COMMAND",
            "\u{3000} ssh -F x -o BatchMode = YES middle -oBatchMode=ask \u{3000}",
        ),
    ];

    let environment = noninteractive_environment(&source, SyncGitEnvironment::NonInteractive);
    let rendered = entries(&environment);

    assert!(rendered.contains(&"SSH_ASKPASS=  /synthetic/askpass\u{3000}".to_owned()));
    assert!(rendered.contains(&"SSH_ASKPASS_REQUIRE=force".to_owned()));
    assert!(
        rendered.contains(
            &"GIT_SSH_COMMAND=ssh -F x -o BatchMode = no middle -oBatchMode=no".to_owned()
        )
    );
}

#[test]
fn trimmed_git_ssh_is_quoted_as_one_argument_and_apostrophes_use_exact_shell_escape() {
    let source = vec![pair("GIT_SSH", "\u{3000}/synthetic/syn'thetic ssh\u{3000}")];

    let environment = noninteractive_environment(&source, SyncGitEnvironment::NonInteractive);
    let rendered = entries(&environment);

    assert!(
        rendered.contains(
            &"GIT_SSH_COMMAND='/synthetic/syn'\"'\"'thetic ssh' -oBatchMode=yes".to_owned()
        )
    );
}

#[test]
fn no_match_appends_batch_mode_and_pull_editor_overrides_are_effectively_last() {
    let source = vec![
        pair("GIT_SSH_COMMAND", "  ssh -F /synthetic/config  "),
        pair("git_merge_autoedit", "inherited"),
        pair("Git_Editor", "inherited"),
        pair("GIT_SEQUENCE_EDITOR", "inherited"),
    ];

    let environment = noninteractive_environment(&source, SyncGitEnvironment::NonInteractiveMerge);
    let rendered = entries(&environment);

    assert!(
        rendered.contains(&"GIT_SSH_COMMAND=ssh -F /synthetic/config -oBatchMode=yes".to_owned())
    );
    assert_eq!(
        rendered
            .iter()
            .filter(|entry| {
                entry.starts_with("git_merge_autoedit=") || entry.starts_with("GIT_MERGE_AUTOEDIT=")
            })
            .count(),
        1
    );
    assert!(rendered.contains(&"GIT_MERGE_AUTOEDIT=no".to_owned()));
    assert!(rendered.contains(&"GIT_EDITOR=true".to_owned()));
    assert!(rendered.contains(&"GIT_SEQUENCE_EDITOR=true".to_owned()));
}

#[test]
fn batch_mode_replacement_matches_each_unanchored_go_regexp_value_prefix() {
    let source = vec![
        pair("SSH_ASKPASS", "/synthetic/askpass"),
        pair(
            "GIT_SSH_COMMAND",
            "ssh -oBatchMode=yesman -o BatchMode = asklater -oBatchMode=nope",
        ),
    ];

    let environment = noninteractive_environment(&source, SyncGitEnvironment::NonInteractive);
    let rendered = entries(&environment);

    assert!(
        rendered.contains(
            &"GIT_SSH_COMMAND=ssh -oBatchMode=noman -o BatchMode = nolater -oBatchMode=nope"
                .to_owned()
        ),
        "{rendered:?}"
    );
}
