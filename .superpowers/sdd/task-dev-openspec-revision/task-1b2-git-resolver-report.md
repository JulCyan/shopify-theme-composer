# Task 1B2 — pinned per-object Git resolver 实施报告

## Status

完成。Task 1B2 只实现 captured Git startup 之后的 pinned per-object vendor/payload resolver；没有实现 evaluator、intent、current source/overlay 读取、materialization、dev runtime 或 Task 1C 的跨 patch/change scheduling，也没有修改 active OpenSpec checkbox。

基线为 `78e6738f026beebdca7e6c8c5292fc6557fdec84`，开始实施时 worktree clean 且 HEAD 与 BASE 相同。

## Files 与 API

- `src/external/git.rs`
  - 保留 public `resolve_repository(root) -> RepositoryIdentity` 与既有 environment test seam。
  - 新增 crate-internal `GitObjectResolver::open(root, cancellation)`、`identity()`、`resolve_vendor(&PatchChange)`、`resolve_payload(&PatchChange)`。
  - 新增 typed `ResolvedVendorBlob`（object id、Git mode、raw bytes、computed SHA-256）与 `ResolvedPayloadBlob`（object id、raw bytes、computed SHA-256；不伪造 mode）。
  - 新增 `GitObjectError::{Unavailable, LocatorInvalid}`；fatal category 保持 `patch-evaluator-unavailable`，ordinary locator 使用 internal `patch-locator-invalid`，留给 Task 1C 映射为稳定 finding。
  - startup state 保留 absolute executable、captured environment、fixed Git overrides、canonical root/git/common identities、storage format；object command 仅使用 frozen `--git-dir=<canonical-common-dir>`。
  - root/git/common identity 改为 non-following metadata，拒绝 symlink 并在 Unix 冻结 device/inode。
- `.superpowers/sdd/task-dev-openspec-revision/task-1b2-git-resolver-report.md`
  - 本报告。

`src/composition/patch_registry.rs` 已有 locator/anchor/change 的 crate visibility 足够复用，因此未复制 wire parser，也未修改 registry types。

## TDD evidence

### Focused RED 1：resolver API 与 4+3+2 happy path

命令：

```sh
export CARGO_HOME="$PWD/.runtime/cargo"
export RUSTUP_HOME="$PWD/.runtime/rustup"
export PATH="$CARGO_HOME/bin:$PATH"
cargo test external::git::tests::resolves_sha256_vendor_and_payload_with_exact_nine_calls_and_raw_bytes -- --exact --nocapture
```

预期：真实 fake executable 测试因 retained resolver 尚不存在而失败。

实际：RED，exit 101；`E0433: cannot find type GitObjectResolver in this scope`。fixture 已构造 exact binary vendor/payload bytes、literal shell-looking path 与 9-call expected record，失败原因是缺失 production API，不是测试语法或 fixture 误差。

最小实现后同命令实际：GREEN，`1 passed; 0 failed`。随后 SHA-1 独立 40-hex/`100644` case 同样 GREEN，且两种 storage format 都断言 9 CALL、9 sanitized ENV、exact argv/order/raw bytes/hash。

### Focused RED 2：non-following identity

命令：

```sh
cargo test external::git::tests::rejects_git_dir_replaced_by_symlink_after_captured_object_output -- --exact --nocapture
```

预期：following metadata 会错误接受指回旧 inode 的 replacement symlink。

实际：RED，exit 101；测试得到 `ResolvedVendorBlob` 而不是 unavailable。改为 `symlink_metadata` 且显式拒绝 symlink 后 GREEN，`1 passed; 0 failed`。

### Focused RED 3：captured stderr 不泄漏

命令：

```sh
cargo test external::git::tests::ordinary_locator_failure_does_not_echo_captured_stderr_bytes -- --exact --nocapture
```

预期：旧的 256-byte stderr 回显会暴露 synthetic environment/source secret。

实际：RED，exit 101，失败于 `captured stderr contents must not be exposed`。改为只输出 `stderr empty|stderr captured` categorical context 后 GREEN，`1 passed; 0 failed`。

### Focused GREEN behavior suite

命令：

```sh
cargo test external::git::tests -- --nocapture
```

扩展前一次实际结果为 `19 passed; 0 failed`；加入 root/git/common × object-call pre/post replacement matrix、stderr 与 precedence cases 后均在 full gate 中 GREEN。所有 object behavior tests 都执行真实 temporary fake executable，没有初始化或检查真实 Git repository。

## Exact final gates 与 test counts

Fresh 命令按 brief 顺序执行：

```sh
export CARGO_HOME="$PWD/.runtime/cargo"
export RUSTUP_HOME="$PWD/.runtime/rustup"
export PATH="$CARGO_HOME/bin:$PATH"
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --all-features
git diff --check
```

实际结果：全部 exit 0。

- `src/lib.rs`: 161 passed；0 failed/ignored
- `src/main.rs`: 0 tests
- `tests/cli_contract.rs`: 6 passed；0 failed/ignored
- `tests/materialization_contract.rs`: 10 passed；0 failed/ignored
- `tests/project_contract.rs`: 16 passed；0 failed/ignored
- 合计：193 passed；0 failed/ignored
- strict Clippy：0 warnings
- `cargo fmt --check`、`git diff --check`：clean

## Required mutation evidence

每个 mutant 都通过 `apply_patch` 临时写入，在目标 test 后通过反向 `apply_patch` 恢复；下列行为测试均实际返回 exit 101，而不是只做 source-text 检查。

| Mutant | Killer command/test | Actual outcome |
| --- | --- | --- |
| 接受 wrong requested path | `rejects_malformed_vendor_tree_records_paths_types_modes_and_object_ids` | exit 101；wrong-path record 错误返回 `ResolvedVendorBlob` |
| 接受 wrong tree type | 同上 | exit 101；tree record 错误返回 `ResolvedVendorBlob` |
| 接受 wrong mode | 同上 | exit 101；`120000` 错误返回 vendor blob/mode |
| 删除 object command post-call identity check | `post_call_identity_drift_overrides_malformed_captured_output` | exit 101；category 从 unavailable 错降为 locator-invalid |
| object call 改用 repo `-C` 而非 frozen common-dir | `frozen_common_dir_ignores_later_worktree_pointer_changes` | exit 101；fake 拒绝错误 argv，vendor resolution 失败 |
| 接受 wrong storage length | `rejects_non_storage_lowercase_full_object_ids_before_object_execution` | exit 101；object CALL 从 4 增至 8 |
| 用 reviewed anchor text 替代 raw-byte hashing | `hashes_exact_vendor_and_payload_bytes_instead_of_trusting_anchor_text` | exit 101；wrong anchor 被错误返回为 computed hash |
| cancellation 降级为 ordinary locator invalid | `cancellation_before_and_after_output_is_unavailable_and_stops_later_calls` | exit 101；category mismatch |
| identity drift 降级为 ordinary locator invalid | `post_call_identity_drift_overrides_malformed_captured_output` | exit 101；category mismatch |
| following metadata 接受 replacement symlink | `rejects_git_dir_replaced_by_symlink_after_captured_object_output` | exit 101；错误返回 captured vendor blob |

另一次删除 length gate 的粗 mutant 先被 crate 的 deny-warnings 以 unused variable 编译失败杀死；随后改成可编译的 false length predicate 再跑，确认由真实 call-count behavior assertion 杀死（4 expected，8 actual）。

## Numbered behavior self-review

1. SHA-1/SHA-256 happy paths：分别使用 40/64 lowercase ids，断言 exact 9 CALL/ENV/order；vendor/payload binary bytes 包含 NUL、CRLF、no-final-LF/非 UTF-8 byte，hash 使用手工固定 literal；`100644` 与 `100755` 分别保留。
2. Identity-only/empty registry：既有 four-call startup test 与 `empty_patch_registry_still_runs_all_four_git_startup_calls` 仍 GREEN；public behavior 未变。
3. Frozen state：resolver 持有 absolute executable/environment/common-dir；隔离 test subprocess 在 startup 后实际改变 child host PATH、普通 inherited key、uppercase/mixed-case `GIT_*`，object calls 仍只收到 initial neutral snapshot、sanitized Git env 与五个 exact overrides；改变 worktree `commondir` 后仍只走 frozen common-dir；object calls 无 `-C`、无 cwd mutation。
4. ID preconditions：storage wrong-length、abbreviated、uppercase、symbolic、nonhex 在 object execution 前 ordinary-invalid，record 保持 4 startup calls。
5. Vendor revision/tree：tag/tree/blob/missing/malformed type；missing path/nonzero；empty/no-final-NUL/multiple/malformed records；wrong exact path、nonblob；`040000|120000|160000|100600`；short/uppercase resolved id 全覆盖。
6. Vendor mode：SHA-1 happy path断言 `100644`，SHA-256 happy path断言 `100755`。
7. Payload type：commit/tag/tree/missing/malformed 拒绝；direct blob accepted。
8. Hash：vendor/payload exact raw hash mismatch 分别 ordinary-invalid；返回值只包含实际 computed SHA-256。
9. Error classes：ordinary nonzero/type/tree/hash/id 与 cancellation/identity/launch 分型；fatal 使当前 method 不消费 captured output、不执行该 method 的其余 calls，`Unavailable` 交给 Task 1C caller 立即终止 whole run；resolver 本身不声称 sticky poison；stderr 只保留 bounded categorical context。
10. Identity：root/git/common 的 directory/symlink replacement 在 vendor 3 calls 与 payload 2 calls 的每一条 pre/post 位置均运行；pre-call 不执行目标命令，post-call captured output 作废。额外 precedence case 证明 drift 覆盖 malformed output。
11. Process boundary：caller cwd 前后相同；shell-looking literal path 未生成 marker；exact records 中 object commands 只有 `cat-file`/`ls-tree`，无 write/remote/network command。
12. Cancellation：deterministic injected check 在 call 前保持 4 startup calls；captured output 后变为 unavailable 且总 calls 停在 5；未声称 preempt 已运行 OS process。

## Commit

- Message：`feat(composition): 解析补丁 Git 对象`
- BASE SHA：`78e6738f026beebdca7e6c8c5292fc6557fdec84`
- Task commit SHA：本报告与实现进入同一个 commit；Git commit 无法在自身 tracked 内容中自包含最终 SHA，精确 SHA 由 commit 后的 controller handoff 提供。

## Deliberately deferred to Task 1C

- 不按 registry 跨 patch/change 做 canonical scheduling 或重排。
- 不把 `patch-locator-invalid` 映射为 vendor/payload stable findings。
- 不实现 effective state、applicability/selection、review intent 或 invalid-dominates evaluator policy。
- 不读取 current source/overlay/store bytes，不决定 reviewed/current payload 的 materialization 语义。
- 不实现 materialization、dev runtime、supervisor/signal/long-lived process cancellation。

## Concerns 与 Cannot Claim

- `GitObjectResolver` 和 object result/error API 保持 crate-internal，`resolve_vendor`/`resolve_payload` 仅有精确的 Task 1C staged `dead_code` allowance；Task 1C 接入后应删除 allowance。
- 同步 cooperative cancellation 只在每条短 object command 前后及 resolver completion 检查，不能 preempt 已运行的 OS process。
- Identity replacement/device/inode 与 fake executable behavior 在 Unix/macOS 测试；没有 cross-compile 或真实 Windows identity evidence。
- Cannot Claim：真实 Git repository compatibility、Git remote/network、真实 Git auth/credentials、Shopify、deploy/readback/Connector/Publish/Live、Task 1C evaluator/finding/materialization/dev behavior。未执行任何上述操作。

## Fix round 1/5 — platform 与 host environment review

### Review findings addressed

1. 四次 startup 现在先冻结为独立 `GitStartupState`；只有 `platform_has_stable_directory_identity()` 为 true 时才把它转换成可调用的 `GitObjectResolver`。non-Unix 不再把 pathname equality 当成 stable identity，object construction 在 exact 4 startup 后返回 whole-run unavailable。identity-only `resolve_repository` 与 environment seam 在 capability=false 分支仍返回 startup identity，不构造 object resolver，也不增加第五条 call。
2. 删除原先只修改 unused `Vec` 的 host environment test。新的 parent test 重启当前 unit-test binary，child 只运行 exact entry 且使用 `--test-threads=1`；child startup 后实际修改自身 PATH、普通 `FAKE_HOST_NEUTRAL`、uppercase `GIT_POISON` 与 mixed-case `gIt_MIXED`，alternate `git` 会写 marker。fake 对每条 startup/object call 记录真实 PATH/neutral/GIT env，断言 9 次均为 initial snapshot、两个 `GIT_*` 为空、五个 overrides exact。
3. 报告不再声称 resolver 提供 sticky fatal poison；当前 slice 只保证当前 method 在 fatal 后不消费 output、不执行其余 calls，Task 1C caller 负责停止 whole run。

### TDD RED/GREEN

non-Unix capability RED：

```sh
cargo test external::git::tests::object_resolver_fails_closed_after_startup_without_stable_directory_identity -- --exact --nocapture
```

实际 RED：exit 101，`E0599: no associated function or constant named with_environment_and_identity_capability`。实现单一 startup capture + capability gate 后同命令 GREEN：`1 passed; 0 failed`，record exact 4 calls。

identity-only compatibility RED：

```sh
cargo test external::git::tests::identity_only_startup_stays_four_calls_without_stable_directory_identity -- --exact --nocapture
```

实际 RED：exit 101，`E0425: cannot find function resolve_repository_with_environment_and_identity_capability`。让 public environment seam 委托 capability-aware identity-only branch 后 GREEN：`1 passed; 0 failed`，返回 SHA-1 identity 且 record exact 4 calls。

observable host environment RED 使用可编译 re-read mutant（`run_object.environment = std::env::vars_os().collect()`，同时保留 frozen field read以通过 deny-warnings）：

```sh
cargo test external::git::tests::frozen_host_environment_is_observable_in_isolated_subprocess -- --exact --nocapture --test-threads=1
```

实际 RED：exit 101。child record 的前 4 条为 initial PATH/`initial-neutral`，后 5 条 object calls 变成 alternate PATH/`mutated-neutral`；期望 9 条全部 initial 的真实 behavior assertion 失败。恢复 `self.environment.clone()` 后同命令 GREEN：`1 passed; 0 failed`。

### Fix-round mutation killers

- Bypass stable-identity gate：把条件临时改为 `false && !has_stable_directory_identity`，focused capability test exit 101，失败于“object resolver must fail closed”。
- Re-read current host environment：可编译 mutant 使后 5 条 `HOSTENV` 记录 actual mutated PATH/neutral，isolated subprocess test exit 101。
- Re-resolve current host PATH：可编译 mutant 在 object call 调用 `which::which("git")`；alternate executable 实际运行并返回 status 99，isolated subprocess test exit 101。
- 三个 mutant 均通过反向 `apply_patch` 恢复；恢复后 focused Git suite：`27 passed; 0 failed`。

### Fix-round full evidence

```sh
export CARGO_HOME="$PWD/.runtime/cargo"
export RUSTUP_HOME="$PWD/.runtime/rustup"
export PATH="$CARGO_HOME/bin:$PATH"
cargo test --all-targets --all-features
```

实际：

- `src/lib.rs`: 165 passed；0 failed/ignored
- `src/main.rs`: 0 tests
- `tests/cli_contract.rs`: 6 passed
- `tests/materialization_contract.rs`: 10 passed
- `tests/project_contract.rs`: 16 passed
- 合计：197 passed；0 failed/ignored

### Fix-round self-review 与 Cannot Claim

- Object resolver 的非 Unix product branch fail-closed，不会退化为 path equality；identity-only 保持同一四-call startup implementation。
- `#[cfg(not(unix))]` focused test 静态冻结 `platform_has_stable_directory_identity() == false`；当前只有 Darwin target，本 round 没有 cross-compile，也未实际执行 non-Unix runtime test，故不能声称 Windows/non-Unix runtime evidence。
- 隔离 child 是唯一实际修改 process environment 的测试进程；parent/full-suite 的并行测试进程不执行全局 env mutation。
- Fix commit message：`fix(composition): 冻结 Git 平台与环境边界`；精确 SHA 由 commit 后 controller handoff 提供。
