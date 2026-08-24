use std::{ffi::OsString, io};

use clap::{CommandFactory, Parser, Subcommand, error::ErrorKind};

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
    Check,
    /// 构建本地 composition artifact。
    Build,
}

/// Runs the process-facing CLI and returns its required exit status.
pub fn run() -> i32 {
    run_from(std::env::args_os())
}

fn run_from<I>(arguments: I) -> i32
where
    I: IntoIterator<Item = OsString>,
{
    let arguments = arguments.into_iter().collect::<Vec<_>>();

    match Cli::try_parse_from(&arguments) {
        Ok(Cli {
            command: Some(command),
        }) => unimplemented_command(command),
        Ok(Cli { command: None }) => missing_command(),
        Err(error) if error.kind() == ErrorKind::DisplayHelp => help_requested(&arguments),
        Err(error) if error.kind() == ErrorKind::InvalidSubcommand => {
            eprintln!("error: unknown command");
            eprintln!("{error}");
            1
        }
        Err(error) => {
            eprint!("{error}");
            1
        }
    }
}

fn unimplemented_command(command: CompositionCommand) -> i32 {
    let command_name = match command {
        CompositionCommand::Check => "check",
        CompositionCommand::Build => "build",
    };
    eprintln!("error: {command_name} is not implemented");
    1
}

fn missing_command() -> i32 {
    eprintln!("error: missing command");
    let mut command = Cli::command();
    if let Err(error) = command.write_long_help(&mut io::stdout()) {
        eprintln!("error: failed to write usage: {error}");
    }
    println!();
    1
}

fn help_requested(arguments: &[OsString]) -> i32 {
    match arguments.get(1).and_then(|argument| argument.to_str()) {
        Some("check") | Some("build") => command_help_to_stderr(arguments),
        _ => top_level_help_to_stdout(),
    }
}

fn command_help_to_stderr(arguments: &[OsString]) -> i32 {
    let Some(command_name) = arguments.get(1).and_then(|argument| argument.to_str()) else {
        return 1;
    };
    let Some(mut command) = Cli::command().find_subcommand(command_name).cloned() else {
        return 1;
    };

    eprintln!("error: flag: help requested");
    if let Err(error) = command.write_long_help(&mut io::stderr()) {
        eprintln!("error: failed to write help: {error}");
    }
    eprintln!();
    1
}

fn top_level_help_to_stdout() -> i32 {
    let mut command = Cli::command();
    if let Err(error) = command.write_long_help(&mut io::stdout()) {
        eprintln!("error: failed to write help: {error}");
        return 1;
    }
    println!();
    0
}
