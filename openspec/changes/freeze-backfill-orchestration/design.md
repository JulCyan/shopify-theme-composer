## Context

见 `proposal.md`。当前单 package 已有严格 project/config、composition owner、local materialization、dev、deploy/readback、runtime evidence 与结构化 Git/Shopify process 边界；backfill 只有 `CompositionPurpose::Backfill` 类型入口，没有正式 CLI、plan、apply 或 report 实现。

只读审计基线为 `6fae358a6dcecb51dbc77ae775e2bf3fa665b850`。首轮必要 locator 为：

- `cmd/shopify-theme/main.go:runBackfillPlan`、`validateBackfillPlanSourceStable`、`runDevJSONBackfillPlan`
- `internal/backfillplan/backfillplan.go:Options`、`Report`、`Prepare`、`ExecutePrepared`、`ClassifyPath`、`analyzeCursorWindow`、`readCandidateBlobOptional`
- `internal/backfillplan/backfillplan_test.go` 与 `internal/backfillplan/cursor_test.go` 的path owner、cursor provenance、semantic plan、batch preflight与local apply场景
- `cmd/shopify-theme/main_test.go` 的backfill help/required flags/dry JSON/apply/runtime source gate场景
- 后续 dev snapshot slice 才继续审计 `internal/devbackfill/devbackfill.go` 与对应tests，不提前复制其未确认细节

所有 locator 只作导航；进入spec/test的合同必须由source、既有test或冻结oracle实际观察确认。原始代码、注释、真实fixture、commit author/store/domain与Graphify raw output不进入新项目。

### 审计证据登记

冻结Go oracle SHA-256为`6e0536a8a4f4d3d3b2baf0ab1dd94ee25b09dc33e1e34d5a19888458d5a4770b`。本change首轮读取文件及SHA-256如下；路径均相对于唯一允许的参考项目基线：

| Relative locator | SHA-256 |
|---|---|
| `cmd/shopify-theme/main.go` | `bd313bfffa30a1e3606b96a4b44d42eb330682e4129c0e405f9cd44c6cf5fd12` |
| `cmd/shopify-theme/main_test.go` | `c19913c7d8ce88ae279eedc966999ae2ec3473679b4ac61048f36d353eb77a5c` |
| `internal/backfillplan/backfillplan.go` | `67eaa926dc3dae2544747d3c8e9da4c925299cc9ae707b8c23af55b1d42e161d` |
| `internal/backfillplan/backfillplan_test.go` | `bf78f89efaaf5df42fa686a921d371750386ae32336d4e49d0b4257810891b35` |
| `internal/backfillplan/cursor_test.go` | `8607594ee3cb794360c6c49274c5f0f8c028ae9eb7b5e020e87c976b887d0e27` |
| `internal/artifactlineage/lineage.go` | `286cc7a06a73ab3cd621171ca24366ec66e9c6b534b40b67dd04b9ac87be74da` |
| `internal/artifactlineage/lineage_test.go` | `b7fd4621cd60488931ee9474811f6464526d81d4b5f8a5bdeeda442162e180bb` |

首个typed-model/path-owner slice的requirement traceability为：

| Contract | Source/test/oracle evidence | Neutral divergence / Cannot Claim |
|---|---|---|
| `Report`字段顺序、可选字段与required nullable arrays | `backfillplan.go:Report`；冻结oracle在empty cursor window返回三个`null`数组并省略空optional evidence | `stage`使用唯一产品名，不复制内部阶段代号 |
| store JSON、direct locale、app-owned、code与invalid path优先级 | `backfillplan.go:ClassifyPath`及相邻pure helpers；`backfillplan_test.go:TestClassifyPathRoutesRoutineJSONToCanonicalOwners`、`TestClassifyPathUsesOneSharedOwnerAcrossStores` | fixture只使用`alpha-store`/`beta-store`；拒绝路径不被解释为可自动迁移 |
| 固定remote否定事实 | `backfillplan.go:Prepare`的report初始化；empty-window oracle确认vector长度和顺序 | 前五项保持通用事实，第六项中和为`all configured store rollouts have not been completed`；真实remote/Shopify/Live仍为`Cannot Claim` |
| invalid/outside path的可见path | `ClassifyPath`先用clean结果判定安全，但rejected decision保留原始输入；来源测试覆盖outside path | 不把clean后的越界路径伪装成已接受的canonical owner |

后续cursor、semantic、apply与dev snapshot行只在对应JIT audit完成后追加；当前表不得被用来声称这些slice已经实现。

Cursor/provenance slice追加的requirement traceability为：

| Contract | Source/test/oracle evidence | Neutral divergence / Cannot Claim |
|---|---|---|
| ancestor、first-parent membership、reverse window与per-commit child顺序 | `backfillplan.go:analyzeCursorWindow`；`cursor_test.go`七个定向来源tests；temporary fake Git exact 9-call trace | first two与deploy-lineage inspection继承caller cancellation；其它direct cursor Git calls保持短命令、无network |
| exact operational、trusted native merge、unknown与artifact absorbed/retained reducer | `backfillplan.go:isShopifyBotCommit`、`isTrustedShopifyBotMerge`、`pathDiffersBetweenCommits`；temp Git 12类history/mutation | 公开third-party bot identity只进入exact predicate fixture，不进入report；跨store lineage结构性失败 |
| approved window/provenance字段 | audited-source overlay probe与Rust child在同一neutral history逐字段比较 | 只把Go内部未初始化slice的`null`投影为空collection；不normalize path、commit、base、provenance或顺序，该内部shape不是正式report wire |
| malformed output、raw byte与child failure | fake modes覆盖noncanonical/invalid-UTF-8 resolved parent、invalid-UTF-8 path、malformed identity、exit23、cancellation与raw sentinel count0 | raw path/commit bytes在Git argv与排序中保留；只在JSON/diagnostic wire边界按Go replacement语义安全投影 |

首个slice的TDD记录：`cargo test --test backfill_model_contract`先以Rust `E0432`失败，唯一原因是crate尚无`backfill`模块。首次实现后，outside-path case暴露测试expected错误：来源实现用clean结果作安全判定，但在invalid decision中保留原始输入；修正测试expected后focused model/classifier tests为4/4 GREEN。后续rooted owner mutation又冻结了Go `path.Join`对根以上`..`的吸收语义。

Cursor/provenance JIT audit冻结以下顺序与边界：

1. 先执行context-bound `git merge-base --is-ancestor <cursor> <deploy>`，再执行`git rev-list --first-parent <deploy>`并确认cursor实际位于first-parent chain；两者任何失败均停止，未进入window。caller cancellation必须终止并reap已启动的direct child，且不泄漏captured bytes。
2. 然后执行`git rev-list --first-parent --reverse <cursor>..<deploy>`；每个commit按正序先解析`^1`，再以同一caller context检查已治理deploy lineage，否则检查exact Shopify bot single-parent identity或可信native two-parent merge，最后读取first-parent NUL path diff。参考实现的其它direct cursor helper仍是非context短命令，Rust不得把取消点扩散到这些调用。
3. 可信native merge只接受second-parent-only历史全部为exact single-parent Shopify bot commits，且`git merge-tree --write-tree`得到的tree与actual merge tree一致；report记录内层bot commit/parent，不把outer merge伪装成operational provenance。merge-tree失败或tree不一致降为unknown，而读取/解析必需identity失败停止window。
4. Artifact boundary把first-parent diff与artifact-parent diff去重后排序。已有operational path只有在deploy tree相对artifact commit仍有bytes/existence/mode差异时才retained，并把semantic base切到artifact commit；已吸收path进入artifact-excluded。任意unknown change始终使该path deferred。
5. `operational_paths`、`artifact_excluded_paths`、`deferred_paths`与最终`path_provenance`均按path排序；每个path的`changes`保留观察顺序。Source child输出是navigation evidence，Rust正式error/report不得持久化raw stdout/stderr、author或email。

来源`resolveCommit`只要求`git rev-parse --verify ...^{commit}`以status0结束，然后Unicode-trim stdout；它不再次验证输出是否canonical SHA，并会把该值作为后续`git diff`的一个literal argv。Rust忠实保留“无shell解释但未二次验证”的边界，不把它升级为已证明identity；该限制在后续closed evidence中保持`Cannot Claim`，独立hardening change前不改变停止点。

Git的NUL path与`resolveCommit`成功stdout不能在process boundary提前转成Rust UTF-8 `String`。Cursor path与已解析parent authority保留原始bytes，以raw byte排序并在Unix structured argv中逐字复用；只有进入JSON或safe diagnostic时才按冻结Go replacement规则投影。这样既不会因非法UTF-8查错Git对象，也不会把raw child content放入evidence。真实Git `rev-list` commit仍由Git自身提供canonical object identity；参考实现未二次验证`resolveCommit` stdout的限制继续单独记录。

本slice复用已冻结的Rust deploy-lineage typed inspector与combined-output Git process实现；不新建libgit2/gix、shell拼接或第二份lineage trailer parser。公开third-party bot identity仅用于运行时exact predicate及隔离的exact-predicate Git fixture，不进入普通neutral author、report或OpenSpec原始值。

Cursor TDD记录：初始contract以缺失cursor analyzer/process adapter的Rust unresolved import失败；补充caller cancellation API时再次以同类missing API失败。实现后focused temp-Git suite为16/16 GREEN；其中一个test entry在隔离child内展开parent failure、malformed identity/commit/path、invalid UTF-8、exact argv、cancellation与raw sentinel mutation modes。锁定来源SHA上的七个cursor tests通过；audited-source overlay probe与Rust child的neutral approved fields differential通过。

## Goals / Non-Goals

**Goals:**

- 在现有单 binary 中实现完整的local backfill plan/apply能力，并保持与composition owner和deploy lineage同一事实链。
- 先交付可验证的CLI/path-classification/dry-plan vertical slice，再逐步闭合cursor provenance、semantic reconcile、local apply、source stability、dev snapshot与evidence。
- 通过typed Rust API、structured Git argv、immutable input snapshots、batch preflight和post-plan source checks复现可观察顺序与停止边界。
- 让report/runtime/exit/filesystem结果可以由Rust integration、Python black-box和Go/Rust differential逐字段复核。

**Non-Goals:**

- 不建立Cargo workspace、多crate、第二binary、legacy mode、旧flag alias、配置迁移器或第二套规范系统。
- 不自动commit、push、开PR、推进cursor、pull/push Shopify theme、Publish或声明Live。
- 不审计或移植raw-upgrade、营销页面、真实业务内容、公司专属Skill或与backfill核心无关的历史治理流程。
- 不因Rust重写修复参考实现的provenance、merge、path或evidence疑似缺陷；冲突只隔离对应subslice。

## Decisions

### 1. 在单 package 内新增能力模块并复用现有authority

Backfill以一个围绕options、report、path classification、cursor provenance、semantic plan、apply和orchestration组织的能力模块进入现有crate。它消费 `project`、`composition`、`deploy` 的typed authority与 `external::git`/evidence primitives，不按Go package一比一拆文件，也不为未来slice建立空module。

替代方案是独立crate/workspace或复制deploy/runtime实现；前者提前固定发布边界，后者会产生第二份authority和evidence reducer，均拒绝。

### 2. CLI parser沿用已冻结Go-compatible语义但不保留retired surface

`backfill-plan` 与后续 `dev-json-backfill-plan` 复用项目已验证的Go FlagSet-compatible parser规则和top-level error/JSON flush边界。参考实现中已标记retired的`--evidence-out`及removed `--base-ref`不进入Rust help/parser；runtime report是唯一正式evidence artifact。

这是经产品原则批准的窄surface divergence，不授权其它flag、field、exit或副作用差异。差异测试只允许显式normalization retired surface，不隐藏当前flags行为。

### 3. 分层冻结而非一次翻译整个backfill package

实施顺序为：

1. CLI flags、report model、pure path classification与dry/no-remote边界；
2. structured Git cursor/ref/first-parent/provenance；
3. frozen base/current/candidate semantic plan；
4. batch preflight、preimage/governance revalidation与local apply；
5. post-plan source/worktree gate、runtime/evidence closure；
6. dev snapshot JSON backfill。

每层先由OpenSpec scenario与RED tests冻结，成功后再接下一层。任何source/test/oracle冲突只挂起该分支，不终止其它层或完整产品推进。

### 4. Git仍通过structured child process调用

Cursor/ref、first-parent、tree/blob、diff、commit identity、lineage与最终local apply均通过参数数组调用`git` executable；不使用shell拼接，也不引入libgit2/gix。每个process family的cwd、stdin、capture、context、timeout、exit与raw-output策略必须按JIT audit分别冻结，不能从deploy边界直接猜测。

Dry plan只允许read-only Git；显式apply只允许local working-tree mutation。任何remote/fetch/push命令都不在backfill command surface中。

### 5. Plan持有owned immutable snapshots

Path decision持有canonical relative path、owner bucket/target与closed reason。Semantic plan持有base/current/candidate bytes、mode、existence、materialized result和preimage identity；公开report只投影safe summary，不输出raw敏感bytes。

Locale current authority必须来自同一composition materialization结果，不能由store shadow或mutable dist替代。Dry plan完成后外部文件变化不得修改prepared writes。

替代方案是apply时重读并重新规划；这会改变决策时点并允许TOCTOU重分类，拒绝。

### 6. Apply使用全批次preflight与source-compatible local Git patch

在任何mutation前先完成所有path/semantic错误汇总、governance source check和target snapshot；执行前再次验证governance与全部preimages。随后生成同一批frozen writes的binary patch并以structured `git apply --binary --whitespace=nowarn -`执行，以保留参考实现的mode/bytes与all-or-fail边界。

不自行实现新的通用patch引擎，也不复用composition replacement transaction改变source行为。Apply之后只报告actual local facts；Git status/write-path gate仍需单独冻结。

### 7. Runtime report是唯一evidence artifact

Backfill复用现有runtime manifest/hash/size/terminal gates，但增加独立capability allowlist与report schema。JSON stdout是report与runtime trace的确定合并，human output只引用safe counts/range/local flags。Cannot Claim采用neutral固定store-rollout wording，不复制参考实现中的固定组织规模；该slot是唯一允许的内容中和，vector位置和其它事实仍严格比较。

### 8. 测试只使用中性合成repository与fake executable

Rust unit tests覆盖parser、path classifier、wire schema和pure reducer；integration tests覆盖temp Git repo、filesystem/mode/symlink/preimage与runtime；Python black-box/differential通过temporary PATH fake Git和caller-provided frozen Go oracle比较approved fields、exit、child order、artifact bytes/modes/hash与failure order。

Fake不得枚举parent环境、调用网络或读取认证。Differential normalization只能覆盖neutral naming、retired surface、safe raw-output projection、temp path和已记录fixed rollout wording；machine contract冲突不得静默归一。

## Risks / Trade-offs

- [Cursor provenance和artifact lineage关系复杂，过早全量审计会扩大敏感面] → 只按slice读取必要locator，用synthetic Git history与source SHA pin逐步冻结。
- [参考实现依赖commit author/merge identity，可能包含公司或账号数据] → 新fixture只生成中性author与Shopify-generic bot identity；report不持久化author/email，leak scan只输出count。
- [JSON semantic merge或NUL/path排序可能存在参考缺陷] → 先冻结bytes/ordering与三层证据；发现冲突时隔离subslice，不顺手修复。
- [plain path/preimage检查可能存在TOCTOU与symlink窗口] → 忠实记录source安全语义及Cannot Claim；只有独立hardening change可改变行为。
- [本地apply仍会修改用户source worktree] → 仅显式`--apply`启用，默认dry-run；全批次preflight、final preimage复验、功能worktree和Git diff提供可恢复边界，绝不自动commit/push。
- [第三方依赖或源码权利不因clean-room重写自动清除] → 不复制源码；dependency metadata、版权、LICENSE、脱敏与public release继续作为独立发布前审查门。

## Migration Plan

1. 先以新增命令形式交付dry plan；未实现的后续slice保持不可调用，不建立stub成功路径。
2. Cursor/semantic/apply各自通过OpenSpec、Rust、black-box与differential后再开放对应行为；`--apply`在完整安全门通过前不进入正式CLI。
3. 每个完成slice创建本地commit；不push、不merge、不创建PR。
4. 若回滚，撤销对应本地commit即可；已执行的local apply保留为普通Git worktree diff，由操作者审查/恢复，不自动执行destructive cleanup。
5. 完整能力与无冲突requirements验证后才sync/archive；公开、LICENSE、package/release与remote action仍需独立确认。
