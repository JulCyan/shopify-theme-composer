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
| object call 改用 repo `-C` 而非 frozen common-dir | `frozen_executable_environment_and_common_dir_ignore_later_pointer_changes` | exit 101；fake 拒绝错误 argv，vendor resolution 失败 |
| 接受 wrong storage length | `rejects_non_storage_lowercase_full_object_ids_before_object_execution` | exit 101；object CALL 从 4 增至 8 |
| 用 reviewed anchor text 替代 raw-byte hashing | `hashes_exact_vendor_and_payload_bytes_instead_of_trusting_anchor_text` | exit 101；wrong anchor 被错误返回为 computed hash |
| cancellation 降级为 ordinary locator invalid | `cancellation_before_and_after_output_is_unavailable_and_stops_later_calls` | exit 101；category mismatch |
| identity drift 降级为 ordinary locator invalid | `post_call_identity_drift_overrides_malformed_captured_output` | exit 101；category mismatch |
| following metadata 接受 replacement symlink | `rejects_git_dir_replaced_by_symlink_after_captured_object_output` | exit 101；错误返回 captured vendor blob |

另一次删除 length gate 的粗 mutant 先被 crate 的 deny-warnings 以 unused variable 编译失败杀死；随后改成可编译的 false length predicate 再跑，确认由真实 call-count behavior assertion 杀死（4 expected，8 actual）。

## Numbered behavior self-review

1. SHA-1/SHA-256 happy paths：分别使用 40/64 lowercase ids，断言 exact 9 CALL/ENV/order；vendor/payload binary bytes 包含 NUL、CRLF、no-final-LF/非 UTF-8 byte，hash 使用手工固定 literal；`100644` 与 `100755` 分别保留。
2. Identity-only/empty registry：既有 four-call startup test 与 `empty_patch_registry_still_runs_all_four_git_startup_calls` 仍 GREEN；public behavior 未变。
3. Frozen state：resolver 持有 absolute executable/environment/common-dir；改变 caller snapshot 与 worktree `commondir` 后仍只走 frozen executable/common-dir；object calls 无 `-C`、无 cwd mutation。
4. ID preconditions：storage wrong-length、abbreviated、uppercase、symbolic、nonhex 在 object execution 前 ordinary-invalid，record 保持 4 startup calls。
5. Vendor revision/tree：tag/tree/blob/missing/malformed type；missing path/nonzero；empty/no-final-NUL/multiple/malformed records；wrong exact path、nonblob；`040000|120000|160000|100600`；short/uppercase resolved id 全覆盖。
6. Vendor mode：SHA-1 happy path断言 `100644`，SHA-256 happy path断言 `100755`。
7. Payload type：commit/tag/tree/missing/malformed 拒绝；direct blob accepted。
8. Hash：vendor/payload exact raw hash mismatch 分别 ordinary-invalid；返回值只包含实际 computed SHA-256。
9. Error classes：ordinary nonzero/type/tree/hash/id 与 cancellation/identity/launch 分型；fatal 停止后续 locator calls；stderr 只保留 bounded categorical context。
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
