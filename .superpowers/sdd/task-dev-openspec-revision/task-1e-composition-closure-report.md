# Task 1E 报告：composition prerequisite 全局闭环

## 状态

Task 1E 的 composition 行为合同、process-facing Python、caller-provided
frozen oracle differential 与 mutation traceability 已实现。本报告建立 Task
1.1–1.5 的最终追踪；checkbox 仅在文末 fresh gates 全部通过后修改。

- 实施基线：`8357bfd7e465afe9ac7043c81973e13680d10228`
- frozen behavior baseline：`6fae358a6dcecb51dbc77ae775e2bf3fa665b850`
- caller-provided oracle SHA-256：
  `2322f45cbede128934224e687437a5470f04a8b5d4fc6749d579018e949ebf94`
- Audit C prerequisite SHA-256：
  `0f0fab3ba81e2614043aba04cc7c355c2018eb47e0a19490f411229c6c8c6c70`
- 目标 commit message：`test(composition): 关闭组合行为合同`

没有访问 live Go repository、禁止项目、`.env`、凭据、认证状态、network
或真实 Shopify。没有 push、pull、merge、rebase、remote Git write 或 publish。

## Controller audit correction：evaluation schema

首个 registered-patch executable differential 在 Rust production 修改前取得真实
RED：Rust evaluation `schemaVersion=1`，frozen oracle 为 `2`。

三层证据精确为：

1. frozen source `internal/overlay/materialize.go:297-299` 从 registry version 设置
   evaluation schema；v2 registry 因而为整数 `2`；
2. caller-provided frozen oracle 实际输出整数 `2`；
3. frozen Go tests 对 evaluation schema 数值沉默；其中出现的 schema `1` 是不同的
   review-evidence fixture，不能作为 evaluation wire 依据。

Audit C 冻结了 evaluation 字段顺序、null/sort/final-LF，但没有选择数值。
`1` 首次无 source authority 出现在后续 Task 1C2 brief，并传播到 active change 与
Rust。因此这是 rewrite/spec regression，不是 source/test/oracle 三者冲突。

修正遵循 TDD：保留 executable differential RED，只把 active MODIFIED requirement
和 `EvaluationEvidence` product wire 改为 exact `2`，更新直接受影响的 Rust
assertions、Python assertions 和三个 dev nested-evaluation fixtures。以下合同未改：

- `OverlayGovernance.schema_version` 仍为 `1`；
- review evidence `schemaVersion` 仍为 `2`；
- evaluation 字段顺序、two-view、hash、patch row、finding 与 compact LF 不变。

修正后同一 registered ready check/build differential 为 `1/1` GREEN；Rust focused
plan 为 `1/1`，直接受影响的 evidence serializers 为 `4/4`，Python schema consumers
为 `2/2`。

## Task 1.1–1.5 全局追踪

| Task | 最终 production boundary | 精确行为测试 | mutation / review-clean evidence | OpenSpec requirement / scenario |
|---|---|---|---|---|
| 1.1 registry exact wire、`patches` array、nonempty arrays、scope 与 duplicate | `src/composition/patch_registry.rs::parse`、`validate_manifest_scope`；`src/composition/manifest.rs` control ordering | `top_level_rejects_wrong_type_version_exact_fields_null_and_trailing_input`；`array_elements_reject_null_and_scalar_types_independently`；`semantic_validation_rejects_empty_duplicate_and_invalid_identity_constraints`；duplicate ID/change/evidence tests；manifest scope test | Task 1A `50b9bcd` + isolation `a6877d5`，reports/review clean；Task 1E M1/M2 | `Overlay manifest 决定精确 payload selection`：exact replacement/direct-src、strict registry/evidence failure、partial selection、additive/unregistered intersection |
| 1.1 evidence exact artifact、raw hash、nested refs、identity | `src/composition/review_evidence.rs` frozen reader | `freezes_valid_v2_artifact_and_exact_nested_bytes`；exact-object/map/timestamp/nested-ref/path-identity suites | Task 1B1 `ef1798e` + `78e6738`，report/rereview clean；post-read mutant killed | `输入树在 composition 边界被冻结`：合法输入与patch evidence、identity drift、raw bytes fidelity |
| 1.2 Git 4+3+2、argv/env/order、object/type/path/mode/hash/cancellation | `src/external/git.rs::GitObjectResolver`；`src/composition/plan.rs` startup/caller cancellation | SHA-1/SHA-256 happy paths；`rejects_malformed_vendor_tree_records_paths_types_modes_and_object_ids`；identity/cancellation/environment suites；Python exact 9-call assertions | Task 1B2 `2c73299` + `d6ddda2`，report/rereview clean；wrong path/type/mode 等 10 mutants killed | `外部进程边界只支持 captured Git resolver startup`：空 registry 四条、single replacement 九条、identity failure、partial evidence |
| 1.3 evaluator state/selection/applicability/marker/precedence | `src/composition/patch_evaluator.rs` | evaluator 23-test suite；retired/direct/overlay/store/rank/dedup/fatal continuation truth tables | Task 1C1 `1d9411e` + `bdb5b72`，16 fix-round mutants killed，rereview clean | `Overlay manifest...` 与 `Layer precedence 与 store data 冲突可判定` 全 scenarios |
| 1.3 immutable plan、two views、current bytes/mode/owner/hash、check JSON | `src/composition/plan.rs`；`src/evidence.rs`；`src/cli.rs::run_check` | `selected_ready_replacement_uses_current_snapshot_mode_owner_and_two_views`；purpose/gate/store/immutable-input suites；public blackbox ready/drift cases；registered differential | Task 1C2 `b890743` + canonical fix `d98cdc0`，17 plan + 4 serializer mutants；schema 数值旧证据由本 Task differential correction 取代；Task 1E M3/M4/M8 | `Composition plan 与 JSON evidence 可复算`：check success、two-view、immutable materialization、early/control envelopes、owners、zero plan side effects、canonical traversal |
| 1.3 first build、precommit error envelope、replacement | `src/composition/materialize.rs` transaction；`src/cli.rs::report_materialization` | materialization contract/unit suites；public ready build、dist rejection、runtime replacement；Go/Rust build differentials | reviewed materializer lineage + Task 1D `762801e`/`8357bfd`；Task 1E M5/M6/M7 | `Materialization 是受 containment 保护的 replacement transaction`：first build、stale deletion、precommit preservation、unsafe zero effects |
| 1.4 optional exact intent、eligibility、no-target、invalid dominance | `src/cli.rs` build-only flag/pass-through；`src/composition/plan.rs::normalize_review_intent` 与 review gate | review intent plan/CLI suites；whitespace ordering blackbox；drift/no-intent、runtime/dist process tests | Task 1D 12 semantic mutants + 2 positional mutants，fix/rereview `8357bfd` clean | `CLI 暴露明确的 composition 入口`：review intent、cannot bypass；`Layer precedence...`：review intent eligibility |
| 1.4 review-only `.runtime`、non-deliverable、current frozen bytes | existing `src/composition/materialize.rs` replacement transaction；typed plan/outcome deliverability | `review_only_*` materialize/CLI suites；Python runtime side effects；runtime/dist executable differentials | Task 1D mutants 6–12，全部恢复后 rerun；Python closure adds process-level evidence | `Materialization...`：review-only local materialization、stale replacement、dist/no-side-effect |
| 1.5 mutation gate | 上述所有 final boundaries | prior exact killers + Task 1E public CLI/differential killers | 详见下一节；无 survivor、每次恢复 digest | `本 change 的证据层级保持本地`：local composition全部通过 |

## Task 1.5 mutation traceability

### 可复用的 reviewed mutation evidence

这些 production branches 自 review-clean mutation 后未被后续 integration 修改，或其
exact restoration killers 已在最终基线复跑：

- Task 1A：zero-change、non-array `patches`、manifest scope、duplicate top evidence
  path/ref；`50b9bcd` / `a6877d5`。
- Task 1B2：vendor exact requested path、tree type、mode、object length、raw hash、
  common-dir/env freeze、identity/cancellation；`2c73299` / `d6ddda2`。
- Task 1C1：state、selection/applicability、markers、retired/store/fatal continuation、
  rank/dedup；`bdb5b72`。
- Task 1C2：temporary rejection removal、invalid/no-intent gate、eligibility dimensions、
  two views、purpose、finding flatten、current mode、store precedence、strict JSON、
  input freeze，以及 canonical compact sorting/immutability；`d98cdc0`。
- Task 1D：intent no-op/always-error、selected-only、invalid bypass、no-target、
  expected/outcome deliverability、unselected materialization、reviewed Git bytes替代
  current bytes、owner writable/reason、ambient reread、dist publication、stale
  replacement；12/12 semantic + 2/2 positional，restoration killers 在 `8357bfd`
  复跑。

Task 1C2 历史 mutation #11（把 evaluation 改成 schema 2）基于无来源的旧 expectation，
不再计为有效 evidence；本 Task 的 M8 executable RED 是替代证据。

### Task 1E 实际注入

每个 mutant 都以 `apply_patch` 单独注入，focused semantic killer 失败后立即反向
`apply_patch` 恢复。production 文件恢复 SHA-256：

- `src/composition/patch_registry.rs`：
  `ad5bcbd5a57aa1fdd4431cdca8f6e1bcad7b1872772b1e4d5a645060ed8ffcde`
- `src/evidence.rs`：
  `c736d9c317e0af9701c15f6c0079ad02a30a457ce4945055caab2cbe49b6e051`
- `src/cli.rs`：
  `27812852efb6ef399409f8dfa6e579b9e18e72facc5ae6b8830195d60f83a733`

| ID | Mutant | Focused killer / observed RED | 恢复 |
|---|---|---|---|
| M1 | 把 top-level `patches` 解为任意 JSON，并忽略 null/scalar element | `array_elements_reject_null_and_scalar_types_independently`：`null-patch must fail`，`0/1` | digest exact；killer `1/1` GREEN |
| M2 | 绕过 arbitrary top evidence path canonical root/segment gate | `semantic_validation_rejects_empty_duplicate_and_invalid_identity_constraints`：`bad-evidence-root must fail`，`0/1` | digest exact；killer `1/1` GREEN |
| M3 | check success omit current `shopify_store` field | public `test_valid_check_json_has_literal_common_schema_and_no_side_effects`：key set missing field，`0/1` | digest exact；GREEN |
| M4 | check success 重引入 Go-only `repository_hygiene` | 同一 public test：key set出现额外 field，`0/1` | digest exact；GREEN |
| M5 | build success line omit `status` | registered public build test：缺 `status=ready deliverable=true`，`0/1` | digest exact；GREEN |
| M6 | precommit failure omit `guidance=` | public dist rejection：stage/context仍存在，但 guidance assertion失败，`0/1` | digest exact；GREEN |
| M7 | precommit failure omit materialize stage/context、保留 guidance | public dist rejection：缺 `materialize validate`，`0/1` | digest exact；GREEN |
| M8 | Rust evaluation schema `1` against frozen v2 oracle `2` | registered executable differential：structured report仅该 machine field不等，`0/1` | active spec + minimal Rust fix后 `1/1` GREEN |

一次 M7 定位尝试误命中另一个 error branch并产生 compile error；该结果没有计入
semantic evidence。恢复 exact digest 后在正确 materialization branch 重新注入，得到
上表真实 process-facing RED。

总计：Task 1E 新 evidence `8/8` killed/corrected，semantic survivor `0`；prior
review-clean mutation families 均有仍通过的最终 killer。

## Python process-facing black-box

`tests/cli_test_support.py` 的 neutral single-patch fixture 只使用 synthetic store、
example domain、synthetic object IDs 与最小 theme bytes。fake Git 只接受 exact：

- 4 startup calls；
- vendor 3 calls；
- payload 2 calls；
- 每条 cwd 为 project root；
- Git environment 仅为五个 frozen overrides；
- unexpected argv exit `91`；fake Shopify 的任何调用 exit `97`。

新增 public CLI cases 覆盖：

1. ready check + normal replacement build；
2. current overlay drift、无 intent blocked；
3. exact intent 发布 current frozen drift bytes 至 `.runtime`，`review-only`、
   `deliverable=false`、stale deletion、sibling/dist preservation；
4. review-only `dist` Validate rejection、零 transaction side effect；
5. whitespace intent ordering与 help boundary。

所有 cases 断言真实 status/stdout/stderr、JSON fields、artifact bytes/mode/inventory、
root hash、Git argv/env/order、filesystem effects 与 zero Shopify calls。

## Executable Go/Rust differential

runner 在使用 oracle 前检查 path 本身为 regular executable、executable bit 与 exact
SHA-256。runner gates 由真实 nested unittest process 覆盖：

- unset oracle：explicit skip；
- missing / non-executable：hard failure，不得 skip；
- wrong SHA-256 executable：hard failure，不得执行；
- caller-provided audited oracle：整套 zero skip。

允许的 normalization 只有各 sandbox exact project roots，以及只从 Go report 删除
明确冻结为 Go-only 的 `repository_hygiene`。没有 normalize category、finding、hash、
mode、argv、status、stream、artifact bytes 或 side effects。

差异 cases：empty registry check/build、registered ready check/build、drift no-intent
blocked、review-only `.runtime` success 与 `dist` rejection。成功 stderr exact；失败
human stderr 按冻结的 category/context/action 比较：

- blocked：`overlay-governance-blocked` + overlay/composition context + blocked semantics；
- dist：`review-only output` + `must stay` + `.runtime` action/context。

JSON、exit、success facts、artifact/hash/mode、Git argv/env 与 side effects 仍 exact。

## Fresh gates

在所有 mutants 恢复后执行；checkbox edit 后 strict validation 会再执行一次。

| Gate | Fresh result |
|---|---|
| `cargo fmt --check` | PASS，exit 0 |
| strict Clippy | PASS，exit 0，0 warnings |
| full Rust | PASS，259/259：226 lib + 0 main + 7 CLI contract + 10 materialization contract + 16 project contract |
| Python black-box | PASS，17/17，0 skip |
| audited executable differential | PASS，11/11，0 skip；包含3 runner gate tests、2 path-normalization tests与6 executable cases |
| OpenSpec version / strict validation | actual `1.7.0`；PASS，`Change 'freeze-dev-runtime-orchestration' is valid` |
| `git diff --check` | PASS，exit 0 |
| six-bucket count-only leak scan | PASS，`0,0,0,0,0,0`，total `0`；未打印匹配内容 |
| fake/remote/artifact audit | PASS；所有 Python teardown/assertions均为 fake Shopify `0`；无 project `dist`、`.runtime/shopify` 或 `.runtime/review`，仅有 ignored toolchain/cache `cargo/npm/rustup` |

## Cannot Claim

- 没有执行真实 Shopify/auth/network/remote、push、pull、merge、rebase、PR、Preview、
  Publish 或 Live。
- local oracle comparison只证明 audited frozen executable cases；不证明 oracle
  provenance、remote correctness 或全部 Go path。
- 不能声称 non-Unix runtime、kernel-linearizable CAS、crash/power-loss durability，
  或无法人工插入的 namespace race。
- Dev Task 2+、deploy、target/readback、backfill、Connector、最终 evidence closure、
  OpenSpec sync/archive、public release、LICENSE 与 third-party rights 仍未实现或另行
  gated。

## Fix round 1/5：sanitization、final branch mutations 与 guidance

本轮基线为`228c9b835d4bd46ac37bd2836f69f85a3d699ad5`，对应独立审查的
0 Critical / 3 Important / 0 Minor。三个 Important 均以当前 final branch、真实
process boundary 与 caller-provided oracle重新验证；Task 2+ checkbox未修改。

### I1：marker namespace 是显式 sanitization divergence

Controller依据用户既定的唯一产品命名与强制脱敏边界，固定新产品marker namespace为：

```text
shopify-theme-composer-patch:<id>:begin
shopify-theme-composer-patch:<id>:end
```

Active MODIFIED requirement、Rust evaluator与所有tracked expectations只接受该exact
raw pair；没有legacy fallback、alias、migration、dual-marker acceptance或environment
switch。其它规则未变：begin/end各exact一次且begin在前；direct-src always；replacement
仅comment-capable text且reviewed vendor/payload hash不同时要求marker。

来源定位只保留为frozen baseline
`internal/patchregistry/evaluate.go:460-466`及其必要tests locators；来源行为不构成旧
identifier的公开许可。TDD先只改
`active_overlay_ready_retains_exact_current_payload_bytes_mode_and_sha`的一条expectation，
production未改时真实RED为`Some(Invalid)`对`Some(Ready)`（`0/1`）；最小修改
`has_exact_marker_pair`后该case `1/1`、完整evaluator `23/23` GREEN。

共享Python/Go-oracle fixture不隐藏divergence：registered replacement改为valid JSON
`templates/neutral-review.json`，fixture单独创建neutral source vendor JSON；reviewed与
current overlay均为independently selected valid JSON bytes，current mode exact `0755`。
JSON使两实现的text-marker predicate都不适用，registry/evidence、Git `4+3+2`、drift、
intent、status、artifact bytes/mode/hash与side effects仍exact比较。四个registered/
drift/runtime/dist process cases black-box `4/4`、audited differential `4/4`。

这是有意sanitization divergence：不能声称Go/Rust exact marker parity，也不能声称
兼容继承marker文件。private local history仍含pre-fix occurrences；未获单独授权不得
rebase/rewrite，因此该history的public-release sanitization为`Cannot Claim`。

### I2：final intent-aware gate/eligibility mutation

新增两个literal truth-table killers：

- `governance_blocked_literal_truth_table_covers_intent_and_global_errors`覆盖active、retired、
  applicable、unselected、intent suppression、invalid与top-level error；
- `registered_patch_eligibility_literal_truth_table_covers_every_gate_and_intent`覆盖ready
  with/without intent、retired、direct-src、nonapplicable、unselected、invalid、null与
  review-required with/without intent；
- `ready_patch_still_materializes_when_another_patch_authorizes_review_only`继续作为
  ready+review mixture的full-plan killer。

Expected均为手工literal booleans或plan outcomes，不调用production helper推导。三个
restored focused killers为`3/3` GREEN。以下mutants均在current final helper上逐个
`apply_patch`注入，semantic RED后立即反向`apply_patch`恢复：

| ID | Current-branch mutant | Exact semantic RED |
|---|---|---|
| G1 | governance删除active gate | `retired review counterpart`: actual true / expected false |
| G2 | governance删除applicable gate | `nonapplicable review counterpart`: true / false |
| G3 | governance错误要求selected | `unselected active applicable review`: false / true |
| G4 | governance移除intent suppression | `valid intent suppresses review blocker`: true / false |
| E1 | eligibility删除active gate | `retired`: true / false |
| E2 | eligibility删除placement gate | `direct-src`: true / false |
| E3 | eligibility删除applicable gate | `nonapplicable`: true / false |
| E4 | eligibility删除selected gate | `unselected`: true / false |
| E5 | eligibility接受invalid/null/其它non-review state | `invalid`: true / false；同一literal table保留null case |
| E6 | valid intent仍拒绝review-required | `review-required with intent`: false / true |
| E7 | valid intent错误拒绝ready | `ready with intent`: false / true；full plan另见`a-ready` false而`b-review` true |

G4第一次直接移除参数使用，被项目`-D warnings`在compile阶段杀死；该尝试未计mutation
evidence。恢复后改为compile-valid isolation，才取得表中semantic RED。计数为`11/11`
killed、survivor `0`，没有mutant只被lint/compile或unrelated guard杀死。每次恢复后的
pre-rustfmt `src/composition/plan.rs` SHA-256均为
`13356a68d31314a7c36bae7b6f258b302222dc6c327af3e39163191081c68180`；rustfmt后的
final digest为`4d19bd72ce2724d72d4044e5a9fff1e5c5dac63b855d4871fa2e6eb0db88b028`。

### I3：review-only specific actionable guidance

先增强Rust transaction test与real-binary Python case。未改production时两者真实RED
均显示generic Validate guidance仍建议`.runtime or dist`，而expected只允许
`.runtime/.../alpha-store`。Assertions同时冻结：stage/category
`materialize validate`、review-only context、specific guidance、guidance portion不含
`dist`、status `1`、stdout empty、existing output/sibling byte-identical及zero
transaction side effect。

最小实现新增private `MaterializationError::failed_with_guidance`；既有`failed`仍委托
原stage-generic guidance。只有review-only wrong-root branch生成dynamic evaluated-store
action：`choose a canonical project-local .runtime/.../<store> target for review-only output`。
其它normal Validate error与transaction ordering未改。

Differential分别断言：frozen Go保留review-only/`.runtime` action/context且不出现
`.runtime or dist` contradiction；Rust另须有`materialize validate`、同一context与exact
specific guidance。没有byte-normalize stderr。将specific branch实际mutate回generic
guidance后process-facing Python真实RED；恢复SHA-256
`e3e271fd655aa2312613362256b9a4ceb35dec761aa66d06a1041e5b88035984`。恢复后Rust、
Python、audited differential focused为`3/3` GREEN，guidance mutant `1/1` killed、
survivor `0`。

### Fix-round final gate

所有mutants恢复后使用worktree-local Cargo/Rustup与offline Cargo执行：

| Gate | Fresh result |
|---|---|
| `cargo fmt --check` | PASS，exit 0 |
| `cargo clippy --all-targets --all-features -- -D warnings` | PASS，exit 0，0 warnings |
| `cargo test --all-targets --all-features` | PASS，259/259：226 lib + 0 main + 7 CLI + 10 materialization + 16 project |
| Python black-box | PASS，17/17，0 skip |
| caller-provided audited differential | PASS，11/11，0 skip；oracle regular/executable/SHA gate在每个executable case前执行 |
| OpenSpec strict | actual `1.7.0`；`Change 'freeze-dev-runtime-orchestration' is valid` |
| `git diff --check` | PASS，exit 0 |

七桶count-only scan只输出counts、不输出match content，并排除任何`.env*`读取。六个既有
bucket依次检查：从frozen module动态取得但不打印的company/brand token、source module
organization path、non-example Shopify domains与theme-ID-shaped target、non-example
people/account email、internal/corporate service hostname、high-confidence credential/auth
material。第七bucket专门检查继承marker exact token。结果为
`0,0,0,0,0,0,0`。legacy-marker candidate tracked tree为`0`，相对fix baseline
`228c9b8`的added lines同样为`0`；删除行不被误称为新增泄漏。generic `*-store`
不能作为敏感bucket，因为本项目合同有意使用多个neutral synthetic store identifiers；
真实target检查保持在domain/theme-ID与审查token边界。

Artifact audit结果`0,0,0,0,0`：无project `dist`、无`.runtime/shopify`、无
`.runtime/review`、无未分类runtime top-level entry、无tracked runtime/dist artifact。
`.runtime`仅含ignored Cargo/npm/Rustup toolchain/cache与两份toolchain install log，不是
产品artifact。17个black-box与11个differential teardown/contract均断言fake Shopify
调用`0`；未执行network、auth read、Git remote/write或真实Shopify action。

Checkbox readback为Task 1.1–1.5 exact `5` checked，Task 2+ checked count `0`。上述
fresh gates全部GREEN，因此五项可继续保持checked；Task 2仍等待本fix commit后的scoped
independent re-review。
