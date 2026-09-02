//! Captured short-command adapter。

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Output};

#[derive(Clone, Debug)]
pub struct CapturedCommand {
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    pub environment: Vec<(OsString, OsString)>,
    pub remove_env_prefixes_ascii_case_insensitive: Vec<String>,
    pub environment_overrides: Vec<(OsString, OsString)>,
}

pub fn run_captured(command: &CapturedCommand) -> io::Result<Output> {
    let mut process = Command::new(&command.executable);
    process.args(&command.args).env_clear();
    for (key, value) in &command.environment {
        if !command
            .remove_env_prefixes_ascii_case_insensitive
            .iter()
            .any(|prefix| starts_with_ascii_case_insensitive(key, prefix))
        {
            process.env(key, value);
        }
    }
    process.envs(command.environment_overrides.iter().cloned());
    process.output()
}

fn starts_with_ascii_case_insensitive(value: &std::ffi::OsStr, prefix: &str) -> bool {
    let value = value.to_string_lossy();
    value
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(unix)]
    #[test]
    fn captures_streams_status_and_never_reinterprets_an_argument_as_shell() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().expect("create process fixture");
        let executable = fixture.path().join("capture-command");
        let marker = fixture.path().join("shell-marker");
        fs::write(
            &executable,
            "#!/bin/sh\nprintf 'stdout:%s' \"$1\"\nprintf 'stderr:%s' \"$1\" >&2\nexit 7\n",
        )
        .expect("write fake executable");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake executable runnable");
        let literal = format!("$(touch {})", marker.display());

        let output = run_captured(&CapturedCommand {
            executable,
            args: vec![literal.clone().into()],
            environment: std::env::vars_os().collect(),
            remove_env_prefixes_ascii_case_insensitive: Vec::new(),
            environment_overrides: Vec::new(),
        })
        .expect("run captured command");

        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout, format!("stdout:{literal}").as_bytes());
        assert_eq!(output.stderr, format!("stderr:{literal}").as_bytes());
        assert!(
            !marker.exists(),
            "structured argv must not be shell-expanded"
        );
    }
}
