## Why

当前 `theme-composition` 只冻结空 patch registry 的本地 composition 与 replacement artifact，`dev` 也尚无可实施的 Rust 行为合同。Audit C 已证明 nonempty patch、review intent、evaluator 与 oracle 一致，因此本 change 必须先原生 MODIFIED composition，再让 dev 消费其 immutable plan、owners、two-view report 与 review-only 结果。

## What Changes

- MODIFIED `theme-composition`：冻结 version-2 patch/evidence/Git object evaluation、effective-state/intent eligibility、immutable payload、two-view report、review-only `.runtime` materialization 与本地 evidence boundary。
- ADDED `dev-runtime-orchestration`：冻结唯一 `shopify-theme-composer dev` 的非 legacy flags、错误顺序、exact Plan JSON、三行 dry-run matrix、missing-runtime hydration 的两个独立 `Prepare` 与 final re-read-wins。
- 冻结 preserving runtime、`shopify.theme.toml`、worktree v2、四类 Shopify CLI process、permissive Development parser、metadata-only watcher signature、runtime JSON decision、direct-child supervisor 与 stdout/stderr/exit 合同。
- 显式保留 late wrong-suffix、existing-runtime dry-run write、metadata-only signature、ordinary-return watcher non-join、direct-child-only signal/kill；显式采用 current Rust capability/identity/NOREPLACE/proof-only recovery floor、TOML symlink/table-boundary与 earliest non-Unix gate。
- 危险动作只在局部产生 `blocked/error`，direct child 尽量继续；仅 required startup artifact unsafe、rollback uncertainty 或 explicit fatal watcher 阻止/终止 child，不新增 orchestration state machine。
- legacy `--slot`、alias、v1 migration、lease state 与 Plan fields `theme_name|slot|lease_path|legacy_slot` 全部排除。

## Capabilities

### New Capabilities

- `dev-runtime-orchestration`: 本地 dev runtime 准备、Shopify CLI 编排、worktree Development 生命周期、watch 收敛及 direct-child supervision 的完整合同。

### Modified Capabilities

- `theme-composition`: 支持已审计的 nonempty version-2 patch registry、review intent、immutable patch evaluation、two-view report 与 local review-only materialization；dev 只能消费该 capability 的结果，不得自造 evaluator。

## Impact

- 后续实现限于单一 Cargo package、同步 straight-line phase、已有 composition/transaction primitives；不新增 Cargo workspace、async runtime、shell launcher、PTY/process group、第二套 evaluator 或 orchestration state machine。
- 测试使用 tracked neutral fixtures、Rust/Python fake Git/Shopify 与可选 caller-provided oracle；不执行真实 Shopify、Git write/remote、网络、deploy、readback、Connector、Publish 或 Live。
- `signal-hook`、`toml_edit`、`rustix process` feature 仍须在 public release 前独立 dependency/license review；本 change 不修改或创建 LICENSE。
