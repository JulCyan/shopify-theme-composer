# Task 1C2 — immutable composition plan and two-view integration 实施报告

## 状态

- 状态：Task 1C2 与 fix round 1/5 完成，等待本地提交后的 controller readback。
- 实施范围：Task 1C2 immutable composition plan / no-intent gate / typed evidence / two-view integration。
- 基线：修改前 isolated full suite 为 `220 passed; 0 failed`。
- 最终：fix focused GREEN；isolated full suite `237/237`；format、strict Clippy、diff-check 均通过。
- Active OpenSpec Task 1.1–1.5 checkbox 未修改。
- 未实现 Task 1D review intent、`review-only` 或 review-only materialization；未进入 Task 1E 全切片 mutation/checkbox close。
- 未修改 materialization transaction/recovery、dev、Python、README、LICENSE 或 OpenSpec artifact。

## Authority 与边界

实施前完整读取：

- `.superpowers/sdd/task-dev-openspec-revision/task-1c2-plan-integration-brief.md`
- `openspec/config.yaml`
- `openspec/changes/freeze-dev-runtime-orchestration/specs/theme-composition/spec.md`
- `openspec/changes/freeze-dev-runtime-orchestration/tasks.md`
- 直接复用的 manifest、patch registry、review evidence、patch evaluator、Git resolver、tree、plan、evidence、CLI 与 materialization public/frozen-plan API

Active OpenSpec 与现有 frozen API/test 未发现合同冲突。冻结审计 baseline object
`6fae358a6dcecb51dbc77ae775e2bf3fa665b850` 不在本地 object database，未进行其
provenance-only source differential；实现以 active OpenSpec 为规范，并保留已审查 API 的现有行为。
未读取禁止的 `shopify-theme-workbench`。

## 修改文件与 API

### `src/composition/plan.rs`

Public API：

- 新增 `CompositionPurpose::{Check, Build, Dev, Deploy, RawUpgrade, Backfill}` 与 exact `as_str()`。
- 保留 `inspect_composition(root, store)`，默认 `check`。
- 新增 `inspect_composition_for_purpose(root, store, purpose)`。
- 新增 `CompositionPlan::expected_evaluation()`，返回 inspection 阶段已拥有的 expected clone。

Crate-internal integration：

- `inspect_composition_with_patch_resolver` 持有一个 object-capable resolver 贯穿 authority resolution。
- identity-only adapter 在 object 请求时 fail closed，不伪造 bytes。
- 顺序固定为 preliminary → selection/registry → one resolver startup/identity → sorted review evidence → authority Git objects → source/store/overlay freeze → current evaluation → report/artifact/hash。
- 当前 source/overlay/store map 仅由 `FrozenTree` 派生，每个 present path 为 `Safe(file.clone())`。
- registered owner set 来自所有 `overlay-replacement` changes；`direct-src` 不拥有 overlay payload path。
- global 与 patch findings 复用 evaluator canonical rank/dedup；private `no_intent_blocked` 固定 no-intent gate。
- private `eligible_registered_patch` 固定 active + overlay-replacement + applicable + selected + ready 五维 eligibility。
- `validate_patch_evaluation_consistency` 对 registry row、reviewed/current hash map、snapshot path/bytes/mode 与 frozen source/overlay 做 fail-closed parity 检查。
- artifact 按 source → generic selected additive → eligible registered snapshot → store 组装；registered owner 精确 nonwritable，store 最终覆盖不清除 patch `materialized=true`。

### `src/evidence.rs`

- 新增 typed `PatchEvidence`；map 全部为 `BTreeMap`，field declaration order 即 wire order。
- `EvaluationEvidence.patches` 从 `Vec<serde_json::Value>` 改为 `Vec<PatchEvidence>`。
- `review_intent` 改为 `Option<String>`，本单元始终为 `None`。
- empty `Finding.path` 在 JSON 中省略；非空 path 保留。
- `evaluation_to_compact_json()` clone 后规范化三个 selection arrays、patch rows、每个 patch findings 与 top-level findings，再输出单行 JSON + exactly one final LF；不改变 caller，也不对 selection arrays 发明 dedup。
- 唯一 canonical finding rank/dedup helper 窄化保留为 `pub(crate)`；`BTreeMap` ordering 与 struct field order 不变。
- existing outer pretty JSON 保持 two-space + exactly one final LF，不含 owners / `repository_hygiene`。

### `src/composition/patch_evaluator.rs`

- 唯一 canonical finding helper 迁至 `evidence` 模块；evaluator 与 plan 复用同一 crate-private helper，不复制第二份 rank table。

### `src/external/git.rs`

- 将 `GitObjectResolver::with_environment` 窄化暴露为 `pub(crate)`，仅供 hermetic real-adapter test 注入 captured environment。

### `src/cli.rs`

- `check` 映射 `CompositionPurpose::Check`；`build` 映射 `CompositionPurpose::Build`。
- 两条 product path 均调用 purpose-aware inspection；未添加 intent/review-only flag，未改变 output shape 或 materialization reporting。

### 本报告

- `.superpowers/sdd/task-dev-openspec-revision/task-1c2-plan-integration-report.md`

## TDD：RED 证据

所有 Cargo 命令使用：

```sh
export CARGO_HOME="$PWD/.runtime/cargo"
export RUSTUP_HOME="$PWD/.runtime/rustup"
export PATH="$CARGO_HOME/bin:$PATH"
export CARGO_NET_OFFLINE=true
```

Production 修改前取得三个真实 focused RED：

1. Typed compact wire RED

   ```sh
   cargo test evidence::tests::evaluation_wire_is_schema_one_in_typed_order_with_compact_final_lf -- --exact --nocapture
   ```

   结果：exit `101`，`0 passed; 1 failed`。Actual 仍为 `schemaVersion=2`、untyped patch map key order，且 empty finding path 未省略。

2. Nonempty registry RED

   ```sh
   cargo test composition::plan::tests::nonempty_patch_registry_reaches_object_resolution_instead_of_temporary_rejection -- --exact --nocapture
   ```

   结果：exit `101`，`0 passed; 1 failed`。Actual category 为 `patch-registry-entry-not-supported`，expected 为进入 resolver 后的 `patch-evaluator-unavailable`。

3. Two-view RED

   ```sh
   cargo test composition::plan::tests::ready_plan_keeps_distinct_inspection_and_expected_evaluation_views -- --exact --nocapture
   ```

   结果：exit `101`，`0 passed; 1 failed`。Expected view 仍别名 inspection，`deliverable=false`、root `null`。

Mutation 暴露的补强 RED：

- `no_intent_gate_blocks_an_invalid_row_even_without_an_error_finding` 首次编译 RED：缺少 private gate helper；补 helper 后 GREEN，并杀死原先存活的 allow-invalid mutant。
- `registered_patch_materialization_requires_every_eligibility_dimension` 首次编译 RED：缺少 private eligibility helper；补 helper 后 GREEN，并逐维杀死 ineligible materialization mutants。

## GREEN 与 gates

Focused readback：

```sh
cargo test composition::plan::tests:: -- --nocapture
# 34 passed; 0 failed

cargo test evidence::tests:: -- --nocapture
# 20 passed; 0 failed
# 此 filter 同时匹配 composition::review_evidence::tests

cargo test cli::tests:: -- --nocapture
# 4 passed; 0 failed
```

Focused 合计：`58 passed; 0 failed`。

最终 isolated gates：

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --all-features
git diff --check
```

结果：

- `cargo fmt --check`：PASS
- strict Clippy：PASS，0 warnings/errors
- full tests：`236 passed; 0 failed`
  - lib：204
  - CLI contract：6
  - materialization contract：10
  - project contract：16
- `git diff --check`：PASS

## Actual mutation evidence

每个 code mutant 均用 `apply_patch` 单点注入，运行下列 exact focused test，观察 exit `101` / focused failure 后立即用反向 `apply_patch` 恢复。最终 17 个唯一 code mutants 全部被杀；其中 allow-invalid 首轮被另一 top-level error gate 遮蔽而存活，补独立 pure-gate RED/GREEN 后二次注入被杀，未跳过。

| # | 注入点 / mutant | Focused killer | 结果与恢复 |
| ---: | --- | --- | --- |
| 1 | 恢复 temporary `patch-registry-entry-not-supported` | `nonempty_patch_registry_reaches_object_resolution_instead_of_temporary_rejection` | `0/1`，category mismatch；恢复 |
| 2 | registered replacement 仍按 unregistered source intersection 处理 | `registered_paths_in_each_inventory_are_neither_unregistered_nor_generic` | `0/1`，出现 blocking unregistered finding；恢复 |
| 3 | active non-applicable review warning 也阻塞 | `no_intent_gate_distinguishes_applicable_review_from_nonapplicable_warning_and_invalid` | `0/1`，non-applicable case 错误 blocked；恢复 |
| 4 | gate 忽略 `effective_state=invalid` | `no_intent_gate_blocks_an_invalid_row_even_without_an_error_finding` | 首轮旧 matrix 存活；补 killer 后 `0/1`；恢复 |
| 5 | applicable review-required 仅 selected 才阻塞 | `no_intent_gate_distinguishes_applicable_review_from_nonapplicable_warning_and_invalid` | `0/1`，unselected applicable row 错误取得 plan；恢复 |
| 6 | eligibility 忽略 active/retired | `registered_patch_materialization_requires_every_eligibility_dimension` | `0/1`，`retired row must not materialize`；恢复 |
| 7 | eligibility 忽略 applicable | 同上 | `0/1`，`nonapplicable row must not materialize`；恢复 |
| 8 | eligibility 忽略 selected | 同上 | `0/1`，`unselected row must not materialize`；恢复 |
| 9 | eligibility 接受任意 non-null effective state | 同上 | `0/1`，`review-required row must not materialize`；恢复 |
| 10 | expected evaluation 直接等于 inspection，不设置 root/deliverable/materialized | `selected_ready_replacement_uses_current_snapshot_mode_owner_and_two_views` | `0/1`，expected deliverable assertion；恢复 |
| 11 | product evaluation 发出 schema version 2 | 同上 | `0/1`，actual `2` vs expected `1`；恢复 |
| 12 | purpose hardcode 为 `check` | `explicit_check_and_build_purposes_are_preserved_in_both_views` | `0/1`，build actual `check`；恢复 |
| 13 | 丢弃 patch findings 的 top-level flatten | `ordinary_evidence_and_locator_findings_complete_but_fatal_object_failure_precedes_tree_freeze` | `0/1`，top-level 缺 `review_evidence_missing`；恢复 |
| 14 | registered artifact mode 使用默认 reviewed-blob `100644`，不用 current frozen snapshot mode | `selected_ready_replacement_uses_current_snapshot_mode_owner_and_two_views` | `0/1`，actual `100644` vs frozen `100755`；恢复 |
| 15 | store 不覆盖已有 patch artifact（等价错误 precedence） | `store_json_overrides_eligible_patch_without_clearing_patch_materialized` | `0/1`，final bytes 仍为 patch；恢复 |
| 16 | store 成为 final owner 时清除 patch materialized set | 同上 | `0/1`，expected patch `materialized=false`；恢复 |
| 17 | 跳过 registered snapshot strict JSON validation | `registered_invalid_json_blocks_even_when_unselected_and_hashes_match` | `0/1`，invalid JSON 错误取得 ready plan；恢复 |

额外 input-mutation probe：

- `selected_ready_replacement_uses_current_snapshot_mode_owner_and_two_views` 在 plan 返回后真实改写 source、overlay、registry，再读 `files/owners/inspection/expected`；全部仍等于 plan 内 owned frozen 值。
- `plan_bytes_modes_owners_and_hash_do_not_change_after_inputs_mutate` 保留既有 source/store/overlay post-plan mutation coverage。
- 该 probe 无 production 注入点、无需恢复 plan；TempDir fixture 自动销毁。它杀死“plan 构造后 ambient reread”的实现方向。

Mutation 后运行恢复扫描与 focused `58/58`，未残留 temporary category、schema2、hardcoded purpose、relaxed eligibility、store skip/clear 或 JSON validation removal。

## 14 组 behavior self-review

1. **Selected active ready replacement**：PASS。真实 plan/evaluator path 成功，使用 current frozen payload exact bytes/mode/SHA，registered owner exact，typed row 存在。
2. **Wire + two views**：PASS。schema1、purpose、nullable fields、typed patch/map order、compact one-LF、outer pretty exclusion 均有 golden/actual-plan assertion。
3. **Store override**：PASS。store final bytes/owner；eligible patch 在 expected view 仍 `materialized=true`。
4. **Applicable review-required**：PASS。即使 unselected，no intent 仍 blocked。
5. **Non-applicable warning / invalid**：PASS。review-required warning 不阻塞且不 materialize；invalid row 无论 applicability/findings 都阻塞。
6. **Retired**：PASS。clean 为 null effective state 且从不 materialize；residue invalid blocked。
7. **Registered inventory ownership**：PASS。selected/excluded/scope-excluded registered paths 不降级；真实 unregistered source intersection 仍 blocked；direct-src 不拥有 overlay path。
8. **Generic additive compatibility**：PASS。selected generic additive exact bytes/mode/JSON rules及 nonselected/late exclusion 保持既有 regression GREEN。
9. **Registered invalid JSON**：PASS。unselected 且 reviewed/current hash match 仍 `overlay_json_invalid` blocked。
10. **Ordinary vs fatal**：PASS。evidence/vendor/payload ordinary issues保留 patch + top-level findings；whole-run unavailable 在 tree freeze 前停止且只有 common partial evaluation `None`。
11. **Precedence / sorted owner / root / immutability**：PASS。source → generic → eligible patch → store；owner path sorted；`root_hash(plan.files)==plan.root_sha256`；post-plan mutations不改变 owned views。
12. **Purpose / Git sequence**：PASS。check/build 不折叠；empty registry exact 4 startup；one replacement hermetic real adapter exact 4+3+2 order。
13. **Blocked view / no expected success**：PASS。blocked evidence全部 patch materialized false、deliverable false、root null；API 返回 `PlanError` 而不是 `CompositionPlan`，不能取得 expected-success view/artifact。
14. **Frozen current only**：PASS。evaluator/report/artifact来自同一 source/store/overlay freeze与 current snapshots；mode/hash-map mismatch 为 `frozen-input-inconsistent`；不回退 reviewed bytes，不在 plan 后重读。

## Deliberately deferred

Task 1D：

- 不接受 review intent input。
- 不添加 build intent/review-only CLI flag。
- 不生成 review artifact，不实现 review-only/no-target/intent bypass。
- 不改变 output containment 或 materialization transaction/reporting。

Task 1E：

- 不执行跨 1A–1D 的最终 mutation/full closure、checkbox close 或 reviewer approval。
- 不勾选 active OpenSpec Task 1.1–1.5。
- 不声称 Task 1 已整体完成。

## Commit

- Exact message：`feat(composition): 集成补丁不可变计划`
- SHA：本报告所在单一提交；Git commit 不能在其自身 tree 内稳定嵌入自己的 SHA，因此实际 SHA 在提交完成后由 `git rev-parse HEAD` readback，并在 controller final 中给出。未创建第二个 docs commit。

## Concerns 与 Cannot Claim

- 无已知 Task 1C2 contract blocker。
- `Cannot Claim`：未对缺失的 frozen audit baseline object 做 source differential；未读取 forbidden workbench。
- `Cannot Claim`：未使用真实 Git repository 或真实 Git objects；4+3+2 证据来自 hermetic synthetic fake executable/resolver。
- `Cannot Claim`：未运行 non-Unix runtime。
- `Cannot Claim`：未运行真实 Shopify、auth/credentials/`.env`、network/remote、push/merge/rebase、deploy、readback、Connector、Preview、Publish 或 Live。
- `Cannot Claim`：未实现或验收 Task 1D review intent/review-only，未完成 Task 1E 全切片 closure/checkbox close。

## Fix round 1/5 — canonical compact evaluation JSON

### Review finding 与修正

- Independent review I1 已修正：public compact serializer 不再保留 caller traversal order。
- Serializer clone `EvaluationEvidence` 后排序 `selectedFiles`、`excludedFiles`、`scopeExcludedFiles`，保留 array duplicates；按 `patchId` 排序 patch rows；用唯一 finding rank/dedup helper 规范化每个 patch findings 与 top-level findings。
- 唯一 `FINDING_RANK` 与 `canonicalize_findings` 从 evaluator 窄化迁至 `evidence`；evaluator、plan 与 serializer 共用，public API 未扩大。
- `BTreeMap` ordering、struct field declaration/wire order、schema、purpose、nullable fields 与 exactly-one-LF contract 未改变。

### Fix TDD：真实 RED 与 GREEN

Production 修正前新增 exact focused test：

```sh
cargo test evidence::tests::compact_evaluation_canonicalizes_caller_order_without_mutating_input -- --exact --nocapture
```

真实 RED：exit `101`，`0 passed; 1 failed`；两份语义等价但 caller order 不同的 compact JSON bytes 不相等。失败来自 serializer 未规范化 caller order，不是 compile error 或 fixture error。

最小 GREEN 后同一命令：exit `0`，`1 passed; 0 failed`。Fixture 同时覆盖：

- 三个 shuffled selection arrays，且 duplicate selection value 保留；
- 两个 reverse-`patchId` rows；
- shuffled per-patch/top-level findings；
- exact duplicate finding 删除与 near duplicate finding 保留；
- 完整 hand-derived compact JSON literal、单行与 exactly one final LF；
- 两个 caller values 序列化前后均 `Eq`，证明未被修改。

共享 rank/dedup regression：

```sh
cargo test composition::patch_evaluator::tests::canonicalizes_shuffled_full_rank_and_preserves_near_duplicates -- --exact --nocapture
# 1 passed; 0 failed
```

Focused restoration readback：

- `cargo test evidence::tests:: -- --nocapture`：`21/21`；该 filter 同时匹配 review-evidence tests。
- `cargo test composition::plan::tests:: -- --nocapture`：`34/34`。

### Fix semantic mutation evidence

每个 code mutant 均用 `apply_patch` 单点注入，运行 exact focused serializer test，观察 exit `101` / `0 passed; 1 failed` 后立即反向 `apply_patch` 恢复：

| # | 注入点 | Killer | 结果 |
| ---: | --- | --- | --- |
| 1 | 跳过三个 selection arrays 的排序 | `compact_evaluation_canonicalizes_caller_order_without_mutating_input` | killed，caller-order bytes mismatch；已恢复 |
| 2 | 跳过 patch rows 的 `patchId` 排序 | 同上 | killed，patch-order bytes mismatch；已恢复 |
| 3 | 跳过 per-patch findings canonicalize/dedup | 同上 | killed，finding order/duplicate mismatch；已恢复 |
| 4 | 跳过 top-level findings canonicalize/dedup | 同上 | killed，finding order/duplicate mismatch；已恢复 |

Input immutability probe：exact test 在两次 serialization 前分别 clone 两个 caller values，随后断言两者与 snapshots 完全相等。API 接受 `&EvaluationEvidence`，不存在不扩大 unsafe/public boundary 的安全 caller-mutation production 注入点；该 probe 是 brief 允许的 equivalent input-immutability proof，GREEN。总计 `4/4` code mutants killed + `1/1` input probe，所有注入点均已恢复。

恢复扫描只找到一份 rank/dedup 实现：`src/evidence.rs` 中一份 `FINDING_RANK`、一份 `canonicalize_findings`、一份 private `finding_rank`。

### Fix isolated gates

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --all-features
git diff --check
```

结果：

- format：PASS
- strict Clippy：PASS，0 warnings/errors
- full tests：`237 passed; 0 failed`
  - lib：205
  - CLI contract：6
  - materialization contract：10
  - project contract：16
- diff-check：PASS

### Fix commit 与边界

- Exact message：`fix(evidence): 规范化评估序列化`
- SHA 由 controller 在 local commit 成功后执行 `git rev-parse HEAD` readback；报告不预填尚未存在的 object ID，也不为回填 SHA 创建第二个 docs commit。
- Active OpenSpec checkboxes 未编辑；Task 1D review intent/review-only 与 Task 1E 未开始；public API、materialization transaction/recovery 与 dev 未扩大或修改。
- 未访问真实 Git repository/Git objects、Shopify、network、remote、credentials、`.env` 或 forbidden workbench；未执行 push/merge/rebase/deploy/publish。
