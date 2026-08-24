# Task 3.5–3.6 不可变组合计划实施报告

## 状态

- OpenSpec Tasks 3.5–3.6 已实现并勾选。
- 实现边界仅包含 captured short-command、只读 Git resolver startup、不可变 CompositionPlan、owner API、preflight evidence 与 TreeKind::Store 必要修正。
- 未接线最终 CLI、materializer、interactive inherited-stdio、long-lived signal forwarding 或 PTY。

## TDD RED 证据

所有 Rust 命令使用隔离工具链：

    CARGO_HOME=$PWD/.runtime/cargo
    RUSTUP_HOME=$PWD/.runtime/rustup
    PATH=$CARGO_HOME/bin:$PATH

先添加测试与仅供编译的签名，再分别观察到以下 RED：

1. external::process::tests::captures_streams_status_and_never_reinterprets_an_argument_as_shell
   - exit 101
   - not implemented: captured short-command adapter
2. external::git::tests::runs_exact_four_structured_calls_with_exact_sanitized_git_environment
   - exit 101
   - not implemented: testable which-backed Git resolver
3. evidence::tests::serializes_complete_ready_preflight_without_owners_or_repository_hygiene
   - exit 101
   - not implemented: stable evidence serialization
4. composition::plan::tests::successful_plan_applies_source_overlay_store_precedence_and_owns_frozen_inputs
   - exit 101
   - not implemented: injectable resolver for ordering tests
5. composition::tree::tests::store_scanner_freezes_allowed_roots_and_defers_governance_to_plan
   - exit 101
   - 旧实现返回 store_runtime_code，证明 Store scanner 仍在 plan 前早退。
6. identity 加强 cycle：
   - external::git::tests::rejects_each_command_failure_malformed_paths_extra_output_and_identity_drift
   - RED 证明同路径替换 git-dir 时，仅比较 canonical path 会错误成功；GREEN 后使用 Unix dev/ino identity freeze。
7. exact-root 加强 cycle：
   - 同一 Git failure test 的 non-canonical root alias case 先 RED，证明 canonicalize 后比较会放过非 exact root；GREEN 后要求第一条输出 raw absolute path 精确等于 canonical project root。

which = 8 解析为 lockfile 中的 which 8.0.5。该依赖未在隔离 cache 中，按 controller 授权由 Cargo 完成 crates.io index 更新与下载；产品 runtime/tests 未执行网络、Git remote 或 Shopify 调用。

## GREEN 实现

- external::process
  - 仅用 std::process::Command 的 executable + structured argv。
  - env_clear 后重建继承环境，并按 ASCII case-insensitive prefix 删除指定变量。
  - captured stdout/stderr/status；测试以 shell-like literal 参数证明不会二次解释。
- external::git
  - which 8.x lookup。
  - 四次精确、只读 structured argv。
  - 每次移除 inherited GIT_* 后设置五个固定值。
  - project root exact path、git-dir/common-dir absolute identity、Unix dev/ino drift 与 sha1/sha256 gate。
  - lookup、各 command non-zero、extra/malformed/relative/path mismatch、identity drift 与 unsupported format 均分类为 patch-evaluator-unavailable。
- composition::plan
  - 顺序固定为 registry/store resolution → preliminary theme → top-level roots → every store JSON strict parse/count → manifest/registry → Git → frozen layers → parity/findings/plan。
  - empty patch registry 和 unsupported marker 都实际完成四次 fake Git startup；unsupported marker 随后 fail-closed。
  - source → selected managed-additive overlay → store precedence。
  - excluded/scope-excluded inventory 与 source 相交仍产生 unregistered_overlay_replacement。
  - selected missing、late appearing、invalid overlay JSON、unsupported store path、invalid frozen store JSON、source/store/theme drift 均覆盖。
  - CompositionPlan 私有持有排序 artifact bytes/modes、排序 owners、root algorithm/hash、store/repository identity 与 evidence；只暴露只读 slices/getters。
- evidence
  - serde wire structs、两空格缩进、恰好一个结尾换行。
  - ready、governance-blocked、Git-unavailable partial 三个完整 JSON literal。
  - preflight 永远 deliverable=false、materializedRootSha256=null；JSON 不含 owners 或 repository_hygiene。
- TreeKind::Store
  - scanner 不再提前做 runtime/data governance，仍保留 allowed roots、canonical path、symlink/non-regular、mode、二次读取与 filesystem identity 安全检查。
  - plan 对 frozen Store 文件统一产生排序、去重的 structured findings。

## Fake Git 精确调用与环境证据

成功 resolver 的 literal recorder 断言如下，<canonical-root> 与 <canonical-common-dir> 由中性临时 fixture 动态替换：

    CALL  --no-replace-objects  -C  <canonical-root>  rev-parse  --show-toplevel
    ENV   1  1  0  1  /dev/null
    CALL  --no-replace-objects  -C  <canonical-root>  rev-parse  --absolute-git-dir
    ENV   1  1  0  1  /dev/null
    CALL  --no-replace-objects  -C  <canonical-root>  rev-parse  --path-format=absolute  --git-common-dir
    ENV   1  1  0  1  /dev/null
    CALL  --no-replace-objects  --git-dir=<canonical-common-dir>  rev-parse  --show-object-format=storage
    ENV   1  1  0  1  /dev/null

ENV columns in order:

    GIT_NO_REPLACE_OBJECTS
    GIT_NO_LAZY_FETCH
    GIT_TERMINAL_PROMPT
    GIT_CONFIG_NOSYSTEM
    GIT_CONFIG_GLOBAL
    GIT_POISON
    gIt_MIXED

最后两列为空，证明 inherited upper/mixed-case GIT_* 被移除；前五列精确为 1,1,0,1,/dev/null（Windows 分支为 NUL）。

## 文件

- Cargo.toml
- Cargo.lock
- src/lib.rs
- src/project.rs
- src/composition/mod.rs
- src/composition/tree.rs
- src/composition/plan.rs
- src/evidence.rs
- src/external/mod.rs
- src/external/process.rs
- src/external/git.rs
- openspec/changes/establish-composition-core/tasks.md
- .superpowers/sdd/tasks/task-3-plan-report.md

## Fresh 验证

- cargo fmt --check：PASS。
- cargo clippy --all-targets --all-features -- -D warnings：PASS。
- cargo test --all-targets --all-features：PASS；52 unit、6 CLI integration、16 project integration，共 74 passed、0 failed。
- cargo metadata --no-deps --format-version 1：PASS；1 package、4 Cargo targets（唯一正式 binary 不变）。
- OpenSpec 1.10.0 strict validation：PASS。
- git diff --check：PASS。

## 自审

- 无 interactive/PTY/signal/long-lived placeholder API。
- 无第二 crate/binary、async runtime、shell helper 或额外 dependency。
- production 只出现 Command::new structured process launch；无 shell command string。
- fake executables 与 fixtures 只使用 alpha-store、beta-store、example.myshopify.com 和 synthetic theme data。
- .runtime/dist absence 由 plan fixture test 验证；plan 不创建 output。
- owners 只存在于 Rust plan API；三种 machine JSON literal 均验证无 owners/repository_hygiene。
- 未读取 .env、凭据、auth state、禁止的来源 repository 或 Graphify output。

## Commit

- 目标本地 commit message：feat(composition): 实现不可变组合计划
- 本报告随该 commit 提交；最终 commit SHA 由交付回执给出。

## Concerns / Cannot Claim

- Task 5 才会把 structured failure/evidence 接到最终 check --json stdout/stderr/exit adapter；本 review unit 仅提供 PlanError::exit_code() == 1、categorized Display 与 partial evidence。
- Task 4 才实现 materialization；当前只验证 plan 后输入 mutation 不改变 frozen bytes/modes/owners/root hash。
- Shopify CLI、Git write/remote、网络 runtime、deploy、readback、Connector、Publish 与 Live：Cannot Claim。
