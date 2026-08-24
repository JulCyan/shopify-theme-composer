# Tasks 1.1–1.3 报告

## 实现

- 新建 Rust 1.98.0 / edition 2024 单 package，`publish = false`，唯一正式 binary
  为 `shopify-theme-composer`，crate import 为 `shopify_theme_composer`。
- 以 `clap` 4.x 实现唯一 `check` / `build` 入口和 process exit adapter：顶层 help
  输出 stdout 且退出 0；无命令、未知命令、命令级 `--help` 与尚未实现的命令均明确
  退出 1。命令级 help 输出 stderr 并含 `flag: help requested`。
- 根 lint 将 Rust warnings 与 Clippy `all` 设为 deny；未加入未来依赖、Node 文件、
  LICENSE、Skill、workspace、legacy alias 或远程行为。
- README 说明当前为 public release 前的隔离开发与脱敏/版权审查阶段；LICENSE、
  第三方版权、依赖、脱敏与 public release 均需独立审查。

## TDD 证据

Cargo 均使用：

```sh
task_cargo_home="$PWD/.runtime/cargo"
task_rustup_home="$PWD/.runtime/rustup"
CARGO_HOME="$task_cargo_home" RUSTUP_HOME="$task_rustup_home" \
PATH="$task_cargo_home/bin:$PATH"
```

### RED

在只有空 `main` 的 scaffold 上执行：

```sh
cargo test --test cli_contract
```

结果：`running 6 tests`，`0 passed; 6 failed`。典型失败为：

```text
check_help_reports_flag_category_to_stderr_and_exits_one ... FAILED
assertion `left == right` failed
  left: Some(0)
 right: Some(1)
```

失败原因是 CLI 行为尚未实现：顶层 help 不含 `check`，无命令、未知命令、命令 help
及 `check`/`build` 都错误地退出 0。

### GREEN

实现 `src/cli.rs` 与 `src/main.rs` adapter 后执行：

```sh
cargo fmt --check
cargo test --test cli_contract
cargo test
cargo clippy --all-targets --all-features -- -D warnings
```

结果：format 与 Clippy 通过；目标合同 `6 passed; 0 failed`；全量 Cargo tests
通过（library/main/doc tests 为 0，CLI integration tests 为 6）。

## 骨架与范围自审

```sh
cargo metadata --no-deps --format-version 1
```

确认仅有一个 package `shopify-theme-composer`，且唯一正式 binary target 为
`shopify-theme-composer`（另有任务要求的 library 与 integration-test targets）。

范围检查通过：无 `LICENSE`、`package.json` / Node lockfile 或 `skills/` 目录；
`git diff --check` 通过。未调用 Shopify、Git remote 或任何远程服务。

## 文件

- `Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`
- `src/lib.rs`、`src/main.rs`、`src/cli.rs`
- `tests/cli_contract.rs`
- `README.md`
- 既有获批 `.gitignore`、`AGENTS.md` 与 `openspec/` change artifacts

## Commit

`feat(cli): 建立组合命令入口`

## Concerns

无阻断项。验证仅覆盖本地 CLI 合同；registry、composition、artifact、Shopify、Git、
Connector、readback、Publish 与 Live 均未实现或执行，均为 `Cannot Claim`。

## Review 修复与复验

- 勾选重新核验后的 OpenSpec tasks 1.1–1.3，其他 checkbox 未改动。
- 命令级 help 合同现在显式断言：exit 1、stdout 为空，stderr 同时含
  `flag: help requested`、`Usage:` 与对应 `check` / `build` 命令名；这证明 help
  bytes 实际写入 stderr。
- 未实现的 `check` / `build` 逐命令断言 exit 1 且 stderr 含稳定
  `<command> is not implemented` 类别。
- README 补充开源治理事实：当前 private repository 是公开前隔离开发/审查，不是
  规避归属或隐藏来源；LICENSE、第三方版权、依赖、脱敏与 public release 仍为独立
  gate。

复验命令：

```sh
cargo test --test cli_contract
```

结果：`6 passed; 0 failed`，其中 `check --help` 与 `build --help` 的 stdout/stderr
通道以及两条未实现命令的 stderr 文案均由黑盒测试覆盖。

完整复验：`cargo fmt --check` 通过；`cargo test` 通过（CLI integration 为 6/6，
library/main/doc tests 为 0）；`cargo clippy --all-targets --all-features -- -D warnings`
通过；`npx --yes @fission-ai/openspec@1.10.0 validate establish-composition-core --type change --strict --no-interactive`
返回 `Change 'establish-composition-core' is valid`；`git diff --check` 通过。
