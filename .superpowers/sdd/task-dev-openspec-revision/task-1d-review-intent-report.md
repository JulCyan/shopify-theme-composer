# Task 1D — build review intent 与本地 review-only replacement 实施报告

## 状态

- 状态：Task 1D scoped implementation 完成，等待本地 commit 后 controller readback。
- 基线：`d98cdc0d8685cc6958ce1a4d83864c6d683e9a17`。
- 实施范围：composition/build review intent、typed `PreflightStatus`、review-only two views、current-frozen eligibility、project-local `.runtime` replacement 与 CLI flag/report。
- 未实施：Task 1E global closure、dev consumption/preserving runtime、任何 remote/Shopify 能力。
- Active OpenSpec Task 1.1–1.5 checkbox 保持未修改。
- 最终 Rust full suite：`257/257`；Python black-box：`12/12`；format、strict Clippy、OpenSpec strict validation 与 diff-check 均通过。
- Actual semantic mutation：`12/12` 首轮 killed，所有注入点均恢复。

## Authority、来源与边界

实施前完整读取：

- `.superpowers/sdd/task-dev-openspec-revision/task-1d-review-intent-brief.md`
- active OpenSpec proposal、design、tasks 与 `specs/theme-composition/spec.md`
- `.superpowers/sdd/tasks/task-dev-review-intent-prereq.md`，SHA-256：`0f0fab3ba81e2614043aba04cc7c355c2018eb47e0a19490f411229c6c8c6c70`
- Task 1C2 brief/report/review/fix/rereview
- current plan、materializer、evidence、CLI 与 integration contract tests
- Superpowers TDD Skill 与 `writing-good-tests` reference

只读 frozen Go authority baseline：

- baseline：`6fae358a6dcecb51dbc77ae775e2bf3fa665b850`
- `internal/overlay/materialize.go:56-205`：typed preflight literals、intent option、two-view/immutable inspection public behavior
- `internal/overlay/materialize.go:205-490`：intent validation order、blocking/no-target order、eligibility、precedence、current frozen payload/owner、two-view result
- `internal/overlay/materialize.go:513-680`：replacement materialization、contained target、frozen bytes/hash 与 committed result
- `internal/overlay/materialize.go:845-884`：evaluation deep-clone / intent 与 root ownership
- `internal/overlay/materialize_test.go:722-910`：review intent、blocked/no-target、preflight、store priority 与 non-applicable contracts
- `cmd/shopify-theme/main.go:433-480`：build flag pass-through、single success line、cleanup fact 与 error behavior

未访问 live Go repository、禁止项目、`.env`、凭据或 network。没有把 frozen source、注释、内部名称或 raw fixture 复制进新项目。进入实现的每项行为均由上述 frozen locator、active OpenSpec 与现有 Rust contract 三方核对；未发现需要停止的三层冲突。

## 修改文件与 API

### `src/composition/plan.rs`

Public seam：

- 新增 typed `PreflightStatus::{Ready, ReviewOnly, Blocked}` 与 exact literals `ready|review-only|blocked`。
- 新增 `inspect_composition_with_review_intent(root, store, purpose, Option<&str>)`。
- `CompositionPlan::preflight_status()` 返回 typed status；CLI 不再重解释 evidence findings/string。
- 原有 no-intent entrypoints 保留并委托新入口，real product path 仍只打开一个 `GitObjectResolver`。

Crate-internal integration：

- 保留 Task 1C2 object-capable resolver seam；只增加 intent 参数，没有第二 evaluator。
- `None` 与 exact empty 归一化为 absent；nonempty 保留 byte-for-byte。
- whitespace-only 与 non-local purpose 在 project/manifest/Git/tree/output 前返回 `overlay-review-intent-invalid`。
- local internal purpose 仅允许 `check|build|dev`；`deploy|raw-upgrade|backfill` 禁止 intent。
- invalid row 或 top-level error 始终先返回带 blocked evidence 的 `overlay-governance-blocked`；no-target 只在完整 patch evaluation 之后判断。
- no-target gate 是 `active + applicable + review-required`，不要求 selected；错误 category 为 `overlay-review-intent-no-target`。
- intent 下，selected ready 与 selected review-required replacement 均 eligible；unselected target 只授权整个 plan 为 review-only，不 materialize 自身 payload。
- direct-src 可满足 target gate，但保持 source bytes/owner，row `materialized=false`。
- artifact precedence 保持 source → generic additive → eligible registered patch → store；store 最终覆盖不清除 patch intermediate `materialized=true`。
- registered review artifact 使用 current frozen overlay exact bytes/mode/nonwritable owner 与 `registered_overlay_requires_review`，不使用 reviewed Git payload，不在 plan 后 ambient reread。
- inspection view：原样 `reviewIntent`、`deliverable=false`、root `null`、全部 rows `materialized=false`。
- expected view：原样 intent、`deliverable=false`、managed root non-null、仅 eligible rows `materialized=true`。
- blocked governance 继续是 typed `PlanError`，调用者不能从 blocked result 取得 expected-success plan/artifact。

### `src/composition/materialize.rs`

- 复用既有 replacement transaction、NOREPLACE、identity/capability、rollback、cleanup、seal 与 recovery 机制；没有第二 transaction engine。
- `MaterializationOutcome.deliverable` 来自 plan expected view；normal ready 保持 `true`，review-only 与 committed-cleanup outcome 保持 `false`。
- review-only 仅允许 project-local `.runtime/.../<store>`；正确 store 的 `dist/.../<store>` 在 `Validate` 阶段、parent/lock/stage/backup/output mutation 之前拒绝。
- wrong-store validation 仍先于 review-only tree validation，保持 Task 1C2 既有错误优先级。
- replacement 成功删除旧 artifact 的 stale entries；materializer 只写 plan-owned bytes/modes，并以 root seal 验证。

### `src/cli.rs`

- `build` 新增 optional `--overlay-review-intent`，将 clap 获得的字符串不变地传入 composition。
- `check` 不暴露该 flag。
- `--overlay-review-intent=` 在 composition boundary 表示 absent。
- success line 保持既有单行 shape，并使用 typed plan status；review-only 为 `status=review-only deliverable=false root_sha256=<committed>`。
- review-only dist failure 无 success stdout，复用 materialization stage/guidance formatting，exit 1。
- committed-cleanup 先打印已提交的 `deliverable=false` fact 并 flush stdout，再写 stderr，exit 1。

### Tests

- `src/composition/plan.rs`：扩充 hermetic object-capable plan contract，共享 neutral review-only plan fixture；没有复制 evaluator。
- `src/composition/materialize.rs`：真实 transaction 的 review-only replacement、dist/no-side-effect、wrong-store、post-plan mutation、stale deletion 与 committed-cleanup contracts。
- `src/cli.rs`：parser/pass-through、whitespace/empty、production planner/materializer/report path、success/failure/cleanup stream contracts。
- `tests/cli_contract.rs`：real binary build/check help exposure。

## TDD：真实 RED → GREEN

所有 Cargo 命令均使用 worktree-local isolated environment：

```sh
export CARGO_HOME="$PWD/.runtime/cargo"
export RUSTUP_HOME="$PWD/.runtime/rustup"
export PATH="$CARGO_HOME/bin:$PATH"
export CARGO_NET_OFFLINE=true
```

### 1. Plan RED

先写 object-capable contract，初始 compile RED 缺少 intent-capable public/seam 与 typed status。加入最小 forwarding seam 后取得真实运行 RED：

```sh
cargo test composition::plan::tests::selected_review_required_intent_produces_owned_review_only_two_views -- --nocapture
```

- exit `101`，`0 passed; 1 failed`。
- valid local intent 仍走 no-intent gate，actual 为 `overlay-governance-blocked`。
- 最小 semantic implementation 后同一测试 GREEN `1/1`。

补充 ordering RED：

- whitespace + invalid manifest 首次错误为 manifest，而非 intent；将 normalization 移至 boundary 第一项后 GREEN。
- non-applicable-only intent 首次错误取得 review-only plan；加入 full-evaluation 后的 no-target gate 后 GREEN。
- public exact-empty entrypoint 首次 compile RED；新增窄 public API 后 absent/ready behavior GREEN。

### 2. Materialization RED

```sh
cargo test composition::materialize::tests::review_only_runtime_replacement_deletes_stale_and_reports_non_deliverable -- --nocapture
cargo test composition::materialize::tests::review_only_dist_is_rejected_before_any_transaction_side_effect -- --nocapture
```

- runtime RED：真实 replacement 成功，但 outcome actual `deliverable=true`；`0/1`。
- dist RED：review-only plan 实际替换 `dist` 并成功；`0/1`。
- outcome derivation 与 Validate containment 最小实现后，两项均 GREEN。

### 3. CLI RED

```sh
cargo test cli::tests::build_review_intent_reaches_composition_validation_unchanged -- --nocapture
```

- exit `101`，`0 passed; 1 failed`。
- clap actual 为 unknown argument，intent 未到 composition。
- 新增 build-only flag/pass-through 后 GREEN；real binary help contract 同时验证 build exposed / check absent。

### GREEN matrix

恢复后 focused commands：

```sh
cargo test composition::plan::tests::
# 45 passed; 0 failed

cargo test evidence::tests::
# 21 passed; 0 failed
# filter 同时匹配 composition::review_evidence::tests

cargo test cli::tests::
# 9 passed; 0 failed

cargo test composition::materialize::tests::
# 52 passed; 0 failed

cargo test --test cli_contract
# 7 passed; 0 failed

cargo test --test materialization_contract
# 10 passed; 0 failed
```

Focused 合计：`144 passed; 0 failed`。

## Actual semantic mutation evidence

每个 mutant 均以 `apply_patch` 单点注入，运行 real focused killer，观察 exit `101` 后立即用反向 `apply_patch` 恢复。`12/12` 首轮 killed，`0` survived。

| # | Semantic mutant | Focused killer / actual failure | 结果 |
| ---: | --- | --- | --- |
| 1 | intent 视为 no-op | selected review plan 回到 `overlay-governance-blocked` | `0/1`；恢复 |
| 2 | 拒绝全部 nonempty intent | selected valid intent 返回 synthetic invalid | `0/1`；恢复 |
| 3 | applicable target 错误要求 selected | unselected target 返回 no-target | `0/1`；恢复 |
| 4 | intent 绕过 invalid/global error | invalid category 降为 no-target；global error 错误取得 plan | `0/2`；恢复 |
| 5 | 允许 no-target intent | non-applicable-only 错误取得 review-only plan | `0/1`；恢复 |
| 6 | review expected/outcome 标为 deliverable=true | plan status 变 Ready；committed outcome 变 true | 两个 `0/1`；恢复 |
| 7 | materialize unselected review payload | expected row 错误 `materialized=true` | `0/1`；恢复 |
| 8 | 用 reviewed Git payload 代替 current frozen payload | exact bytes actual 为 reviewed，expected current drift | `0/1`；恢复 |
| 9 | review owner writable 且移除 blocked reason | owner nonwritable assertion 失败 | `0/1`；恢复 |
| 10 | 允许 review-only publish 到 dist | dist transaction 实际 committed | `0/1`；恢复 |
| 11 | plan 后重读 ambient owner path | post-plan overlay mutation 令 StageSeal mismatch | `0/1`；恢复 |
| 12 | 保留既有 stale output，不做 replacement backup | Publish 因旧 output 占用失败 | `0/1`；恢复 |

Mutation 后 focused `144/144` 与 full suite 恢复 GREEN。current-vs-reviewed fixture 使用不同字节，input-reread probe 在 plan 后真实改写 overlay 与 registry，因此 #8/#11 不是等价 mutant。

## Behavior self-review

| Contract | 结果 | Evidence |
| --- | --- | --- |
| None/exact empty absent | PASS | public exact-empty ready plan + CLI `--flag=` boundary |
| whitespace/non-local early rejection | PASS | resolver call count `0`，invalid manifest 不抢先 |
| exact intent preservation | PASS | typed views + compact/outer pretty wire assertions |
| selected applicable review-required | PASS | review-only two views、current bytes/mode/owner/root |
| unselected applicable target | PASS | whole plan review-only，source retained，row false |
| non-applicable-only | PASS | full vendor/payload calls后 no-target |
| invalid/global dominance | PASS | 两个独立 blocked evidence tests |
| direct-src target | PASS | gate satisfied，source owner，row false |
| ready + review-required mixture | PASS | 两个 eligible rows 均 true |
| store precedence | PASS | store final owner/bytes，patch intermediate true |
| immutable current-frozen plan | PASS | source/overlay/registry post-plan mutation不改 plan/output |
| `.runtime` replacement | PASS | committed root、false deliverability、stale deletion、0755 mode |
| dist/no-side-effect/wrong-store | PASS | Validate stage，existing output/sibling byte-identical |
| normal ready regression | PASS | existing runtime/dist integration outcomes仍 true |
| CLI help/streams/status | PASS | real binary help + unit production materialize/report paths |
| cleanup fact order | PASS | committed false fact，stdout flush 在 stderr write 前 |

## Fresh gates

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --all-features
python3 -m unittest discover -s tests/blackbox -p 'test_*.py' -v
python3 -m unittest discover -s tests/differential -p 'test_*.py' -v
/Users/julcyan/.npm/_npx/833275e9fcb28e00/node_modules/.bin/openspec validate freeze-dev-runtime-orchestration --type change --strict --no-interactive
git diff --check
```

结果：

- `cargo fmt --check`：PASS。
- strict Clippy：首次仅由新增 test 的 bool literal comparison lint 失败；确认单点根因并改为 idiomatic boolean assertion 后 PASS，0 warnings/errors，未改行为合同。
- full Rust：`257 passed; 0 failed`：lib 224、CLI contract 7、materialization contract 10、project contract 16。
- Python black-box：`12 passed; 0 failed`；fake Shopify call count 始终 0。
- Python differential runner：path normalization `2 passed`；依赖 optional Go oracle 的 `2 skipped`。
- cached OpenSpec actual version `1.7.0` strict validation：PASS，`Change 'freeze-dev-runtime-orchestration' is valid`。
- `git diff --check`：PASS。
- Active OpenSpec tracked diff：0；Task 1 checkbox 未更新。
- scoped count-only leak scan：6 buckets 全部 `0`；未打印任何匹配内容。

## Commit

- Exact message：`feat(composition): 支持本地审查制品`
- SHA：本报告所在单一提交；commit object 不能在自身 tree 内嵌入自身 SHA，提交后由 controller 执行 `git rev-parse HEAD` readback。
- 未执行 push、merge、rebase、PR 或 remote repository 动作。

## Deliberately deferred / Cannot Claim

- `Cannot Claim`：Go/Rust executable differential 两项因 `SHOPIFY_THEME_COMPOSER_GO_ORACLE` 未设置而 skip；本单元只有 frozen source locator + synthetic Rust contracts，不声称 executable parity 已运行。
- `Cannot Claim`：Task 1E global mutation/closure、OpenSpec checkbox sync/archive 或 Task 1 整体完成。
- `Cannot Claim`：dev option、preserving runtime、TOML、watcher、supervisor、deploy、target/readback、backfill、Connector 或 evidence closure。
- `Cannot Claim`：任何真实 Shopify/auth/network/remote、Git push/merge/rebase、Preview、Publish 或 Live。
- `Cannot Claim`：non-Unix runtime、kernel-linearizable CAS、crash/power-loss durability 与无法人工插入的 namespace races。
- `Cannot Claim`：public-release readiness、LICENSE/third-party rights、最终脱敏审查或 repository public 状态。

## Fix round 1/5 — 恢复审查意图错误顺序

独立 review 结论为 `0 Critical / 1 Important`。I1 指出原实现把 review intent normalization 放在 plan 入口第一条语句，因而会用 `overlay-review-intent-invalid` 遮蔽已经冻结为更早发生的 project/store 与 preliminary 失败。修复保持 Task 1C2 顺序：project/store resolution、canonical roots、theme/source/store/store-JSON preliminary checks 完成后才 normalize intent；intent 仍早于 manifest selection、Git resolver/evidence、tree freeze 与 plan/output work。

### Crossed-failure RED → GREEN

- RED（production 未改）：plan crossed test 为 `0/1`，unknown store + whitespace intent 实际返回 `overlay-review-intent-invalid`，而不是 `store-registry-invalid`；public CLI crossed test 同样为 `0/1`。
- 首次测试编译暴露 closure error type inference 不足，只补充测试闭包返回类型后取得上述真实 semantic RED；未借此修改 production。
- GREEN：unknown/unsafe store 及 theme/source/store/store-JSON preliminary fault 分别保持其既有 category；valid preliminary + invalid manifest 时 whitespace/non-local intent 仍以 `overlay-review-intent-invalid` 优先。
- 每个 crossed failure 都断言 resolver call count 为 `0`，且不创建 `.runtime` 或 `dist`。
- CLI public path 覆盖 unknown store priority 与 valid-preliminary/invalid-manifest priority；required `--out` 仍在 composition 前获胜。

### Positional mutation

两个 mutant 均用 `apply_patch` 注入并在观察真实失败后恢复，`2/2` killed，`0` survived：

1. too early：把 normalization 移回第一条语句；crossed plan killer `0/1`，unknown store 再次被 intent error 遮蔽。
2. too late：把 normalization 移到 manifest selection 后；intent-before-manifest killer `0/1`，invalid manifest 抢先于 intent error。

原 Task 1D 十二项 semantic mutation 的 exact focused restoration killers 也全部复跑：`7/7` tests PASS，覆盖 `12/12` 原 mutation contracts。未改变 intent eligibility、two views、current-frozen payload、review-only materialization 或 normal ready path。

### Fix verification

- Task 1D focused：plan `46/46`、evidence/review-evidence `21/21`、CLI unit `10/10`、materialize unit `52/52`、CLI contract `7/7`、materialization contract `10/10`；合计 `146/146`。
- `cargo fmt --check`：PASS。
- strict Clippy：PASS，0 warnings/errors。
- full Rust：`259 passed; 0 failed`：lib 226、CLI contract 7、materialization contract 10、project contract 16。
- Python black-box：`12 passed; 0 failed`。
- Python differential runner：path normalization `2 passed`；optional frozen Go oracle 未设置，executable differential `2 skipped`。
- cached OpenSpec actual version `1.7.0` strict validation：PASS，active OpenSpec tracked diff 为 0；未修改 checkbox。
- `git diff --check`：PASS。
- scoped count-only leak scan：6 buckets 全部 `0`；未打印任何匹配内容。

本轮只修改 plan normalization 的位置与交叉顺序测试；没有修改 eligibility、materialization production、Task 1E、dev、OpenSpec checkbox 或 remote behavior。目标 commit message 为 `fix(composition): 恢复审查意图错误顺序`。

### Fix Cannot Claim

- `Cannot Claim`：Go/Rust executable differential；`SHOPIFY_THEME_COMPOSER_GO_ORACLE` 未设置，两个 oracle tests 实际 skip。
- `Cannot Claim`：Task 1E、dev、deploy、readback、backfill、Connector、OpenSpec sync/archive 或 Task 1 整体完成。
- `Cannot Claim`：任何真实 Shopify/auth/network/remote、Git push/merge/rebase、Preview、Publish 或 Live。
- `Cannot Claim`：public-release readiness、LICENSE/third-party rights、最终脱敏审查或 repository public 状态。
