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
| `internal/shopifyjson/json.go` | `603b945a71b2116de54f62763652e40fe1cc8b35f52494530333b4d161529fca` |
| `internal/shopifyjson/json_test.go` | `90b077c35d4d70f86846e186bceb8353d84df46f236c41784ee2fcce185c56cf` |
| `internal/shopifyjson/reconcile.go` | `3b29652bc58799c852d1b1face29c3d2457842beff3b910dea9d4a5a5588d47b` |
| `internal/overlay/materialize.go` | `0d00c30f4b2f22557ef55ca6a193cd99d9ad582bca76ec850654d8ea1066a3de` |
| `internal/runartifact/runartifact.go` | `03acae848ea6dbca1a39ea03b78fa7ce7795837570de616444c549cc5f4dc8f1` |
| `internal/runartifact/runartifact_test.go` | `5900e5680b984d5bbc3487cf7f99fdb3f1ddf3d70561ee602760d993e175a1f6` |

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

Semantic dry-plan slice追加的requirement traceability为：

| Contract | Source/test/oracle evidence | Neutral divergence / Cannot Claim |
|---|---|---|
| candidate、per-path base fallback、target snapshot与mode读取顺序 | `backfillplan.go:Prepare`、`readCandidateBlobOptional`、`readTargetSnapshot`、`targetSnapshotMode`；八个定向backfill semantic tests在锁定来源通过 | 只调用read-only Git与filesystem；dry plan不写owner，apply留待独立slice |
| direct locale的完整current authority | `backfillplan.go:freezeMaterializedThemeFiles`与`materialize.go:Inspect`/`FrozenFiles`；missing/drift/non-overlap/no-op来源tests | Rust消费同一`CompositionPurpose::Backfill`冻结文件，不从store shadow或mutable dist重建current |
| ordered JSON、三方delta、冲突pointer与bytes保留 | `shopifyjson.ReconcileWithReport`、`ReconcileThreeWayWithReport`、optional-base与ordered parser；13个不含业务fixture的通用来源tests通过 | fixtures只用中性对象；最后一个真实settings fixture未读取、未复制、未进入differential |
| prepared write是owned snapshot | `Prepare`先冻结materialized bytes、target bytes/existence/mode再形成pending write；semantic error仍完成其余path decision | report仅投影comparison/action/pointer/error类别，raw base/current/candidate bytes不序列化 |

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

Semantic JIT audit冻结以下顺序与边界：

1. 对每个已排序候选先读取deploy candidate tree entry/blob；不存在形成`candidate_deletion_deferred`，unsupported tree mode按来源现有错误路径处理。只有candidate可用才读取per-path semantic base，先查runtime path、缺失时查canonical owner target path。
2. Base读取后才检查target路径symlink并冻结owner bytes/existence。Store path只在semantic成功后读取target mode；direct locale在比较冻结composition current前读取一次target mode，要求candidate/base/current均为regular且已有owner bytes/mode与同一governance commit的materialized current一致，semantic成功后再读一次target mode形成preimage。任一对应失败只关闭该path，不能提前读取或继续生成write。
3. JSON parser拒绝invalid、trailing content、duplicate decoded key与任意block comment，只接受已冻结Shopify generated header。数值以任意精度十进制语义比较，数组顺序有意义，对象key顺序不影响semantic equality；byte/semantic no-op逐字保留current bytes与number lexeme。来源ordered `Decoder.Token`路径在10,000、10,001与10,002层nested array均接受并返回semantic no-op，Rust不得套用whole-document scanner的10,000层假边界或让caller stack overflow。
4. Three-way只把base→candidate delta应用到current；同一pointer不同修改、独立root创建冲突，object非重叠add/delete递归合并，array变化以整个array pointer计。Changed pointers按RFC 6901转义后字典序排序；changed输出保持current既有key位置并按candidate邻居插入新key，以两空格和末尾换行编码，同时保留合法current generated header。
5. Missing optional base下，current缺失允许candidate原字节作为additive root；current与candidate语义相同为no-op；不同则root pointer冲突。Direct locale reconciliation成功后去除transport-only generated header而不重排strict body。
6. Dry plan可以产生`write_action=written`表示planned write，但不得修改owner bytes/mode；所有prepared writes拥有materialized bytes与target preimage，后续外部变化不得重算本次decision。真实apply、preimage复验与Git patch仍为后续slice，当前不能声称已执行。

Semantic TDD记录：初始Rust contract因`SemanticFileSnapshot`、`SemanticPathRequest`、candidate/base/target readers与semantic planner尚不存在而以`E0432`失败；实现后focused semantic/temp-Git/filesystem suite为22/22 GREEN。Temporary fake Git确认candidate tree/blob先于base tree/blob，base owner fallback child失败只形成path-local blocked decision，target symlink形成`target_path_rejected`且owner不变。锁定来源上的5类主路径与新增duplicate decoded key、256位指数、lone surrogate、invalid UTF-8 string、U+2028五类compatibility mutation经Go/Rust differential逐字段一致；dry tests同时确认planned write不会落盘。Mode读取曾在Rust实现中过早与bytes绑定，按已冻结source order拆为store semantic后单次读取、locale drift前与semantic后两次读取。10,000层nested JSON的初版Rust在隔离child内stack overflow形成真实RED；Go probe又证明10,001层和10,002层仍为no-op，遂移除错误的显式深度cap并把完整reconciliation放入有界大栈worker，三档均不再终止caller且differential一致。

Semantic slice fresh closure：`cargo test --all-targets --all-features -- --test-threads=1`最终整套exit0；首次整套运行曾在既有deploy sync 500ms启动记录断言上偶发失败，该用例随即隔离通过且第二次整套通过，记录为非本slice稳定回归。Python black-box为71/71；全量Go/Rust differential运行58项，其中56项通过、2项只因隔离审计环境未提供lineage namespace按设计skip，backfill cursor/semantic均实际执行并通过。Fmt、strict Clippy、Python compileall、OpenSpec current/1.10/1.7 strict、diff-check、dependency metadata与count-only leak gate全部通过；review为C0/I0。

正式CLI/runtime JIT audit追加的requirement traceability为：

| Contract | Source/test/oracle evidence | Neutral divergence / Cannot Claim |
|---|---|---|
| flags、default、required与Go FlagSet stop/last-wins/bool语义 | `cmd/shopify-theme/main.go:run`、`normalizeCommandArgs`、`runBackfillPlan`；`main_test.go` help/removed/dry JSON tests；冻结oracle参数矩阵 | 公开surface仅保留`store/root/deploy-ref/cursor/run-id/apply/json`；retired `evidence-out`与removed `base-ref`均为unknown，不进入help |
| runtime创建与Git/plan开始顺序 | `runBackfillPlan`先完成parse与store→deploy-ref→cursor required gates，再`beginRuntime`，之后才进入`backfillplan.Create` | required/help/unknown均为zero runtime、zero Git；runtime创建后的失败按已发生事实finalize，不声称plan成功 |
| dry report、human/JSON与failure finalization | `runBackfillPlan`的`Create`→conditional source-stability→`finishRuntime`→JSON/human分支；`main_test.go` dry JSON与deferred locale场景 | stage与固定rollout slot中和；runtime trace复用当前Rust唯一schema，不恢复旧evidence-finalize bridge |
| Git prelude与semantic orchestration | `backfillplan.go:Prepare`依次load store、resolve cursor/deploy、current branch、HEAD，再分析window并生成semantic plan | 只调用local/read-only Git；Phase 4 的`apply=true`不得假成功，真实local mutation留到Phase 5 |

CLI解析先删除参数向量中的每一个exact `--`，随后按顺序读取flag；`-`或首个非flag停止解析且其后参数不再参与required值。Scalar flag在无inline `=`时逐字消费下一个token，即使该token形似option；重复scalar/bool以最后一次为准，bare bool等于true，bool只接受Go固定十二种lexeme。Help使用flag-help类别、stderr与exit1；unknown、缺值、非法bool也在任何runtime/Git前exit1。Required只检查raw exact empty并固定store→deploy-ref→cursor顺序，不trim whitespace。

参数通过后，runtime capability固定为`backfill-plan`且`remote_write=false`。随后先解析cursor commit、deploy commit、source branch与HEAD，再调用已冻结cursor/semantic primitives。成功dry plan注册`reports/backfill-plan.json`并终结succeeded；plan失败仍注册当时可安全表达的report并终结failed。JSON stdout是report与runtime trace的单一合并对象；human先打印store/range/accepted/rejected/apply/remote_write，再打印runtime trace。任何结果都不启动Shopify、Git remote、owner write、commit、push、PR、Publish或Live。

CLI TDD记录：Rust parser contract首次以`E0432`失败，唯一原因是`parse_backfill_arguments`与`validate_backfill_arguments`尚不存在。共享neutral fake Git fixture完成后，4个Python black-box场景均在零意外副作用下失败，唯一产品原因是正式binary把`backfill-plan`识别为unknown subcommand；valid dry、runtime failure exit23、help/required与Go FlagSet stop矩阵均未被placeholder路径误满足。

冻结oracle随后在两份时间与identity均固定的neutral repository上完成valid dry和cursor child exit23场景；source side分别成功生成succeeded/failed runtime、report artifact/hash和exact Git trace，Rust side仍只因unknown subcommand失败。Differential只移除retired evidence-finalize bridge、中和product stage与固定rollout slot、替换temp root/timestamp及safe process diagnostic；commit、path、semantic decision、artifact metadata自校验、exit和Git argv/order均不归一。

Oracle参数矩阵同时纠正了一条测试假设：exact `--`删除后，齐全required flags与缺失project root会进入`beginRuntime`的首个source `rev-parse HEAD`，随后才因registry读取失败；因此该case是“一次read-only Git、零runtime artifact”，不是零Git。Help、unknown与真正missing required仍在runtime/Git前失败。

实现审查又定位并关闭了一条process-family差异：`backfillWorktreeWritePaths`使用`cmd.Output()`，成功stderr不参与porcelain解析；Rust因此为该唯一边界使用结构化stdout-only Git child，而不是复用cursor的combined-output family。Neutral fake Git同时覆盖“成功但写stderr”和exit23，冻结oracle与Rust均保持成功诊断不外泄、失败exit不降级、report/runtime finalization及exact argv/order一致。Locale runtime稳定性只比较runtime manifest冻结的source与当前source，不额外发明一次双重HEAD历史比较。

CLI/runtime fresh closure：`cargo fmt --check`、strict Clippy与`cargo test --all-targets --all-features -- --test-threads=1`均exit0，crate unit为410/410且全部integration suites通过；Python black-box为78/78；全量Go/Rust differential运行62项，其中60项实际通过、2项只因隔离审计环境未提供lineage namespace按设计skip，backfill CLI四个场景均实际执行并通过。OpenSpec 1.11/1.10/1.7 strict、Python compileall、`git diff --check`、92个第三方package的license metadata与count-only leak gate全部通过；leak gate未读取`.env`，公司/品牌/真实店铺域名/账号邮箱/credential-like命中均为0。修正上述stdout-only差异后的本地review为C0/I0。

Local apply JIT audit追加的requirement traceability为：

| Contract | Source/test/oracle evidence | Frozen boundary |
|---|---|---|
| 全批次preflight与Prepared write authority | `internal/backfillplan/backfillplan.go:Prepare`、`ExecutePrepared`、`validatePreparedTarget`；routine JSON、locale、rename与unknown provenance tests | apply blocker在任何owner mutation、detached worktree或`git apply`前返回；dry仍保留相同report而不执行apply blocker |
| binary patch构造与mode | `buildBinaryPatch`、`withDetachedWorktree`、`materializePreimages`、`materializeDesiredWrites`、`addPreparedPaths`、`writePrivateTarget` | 在project相邻隔离container创建detached worktree，把冻结preimage与desired分别写成Git trees，再生成`--binary --full-index --no-ext-diff` patch；不直接逐文件写source owner |
| mutation前最终复验与apply child | `ExecutePrepared`的governance→target preimage→patch→governance→preimage→checkpoint→`git apply --binary --whitespace=nowarn -` | final child使用结构化argv、combined capture与patch stdin；positive child exit保留，失败后不虚构rollback或清理source residue |
| post-plan locale gate | `cmd/shopify-theme/main.go:validateBackfillPlanSourceStable`、`backfillWorktreeWritePaths` | 仅report含accepted direct locale时执行；dry期望空diff，apply期望exact `written` target set；只接受` M`和`??`，deferred locale不触发该gate |

冻结oracle neutral观察补足了源码未直接覆盖的执行序列：单write apply为28个Git child，最后是nonempty binary patch经stdin交给本地`git apply`；semantic no-op仍创建并清理detached worktree、执行两次`write-tree`，但不执行`diff`或最终`git apply`；unknown-provenance batch blocker保留完整accepted/rejected report且零worktree/零owner write。Direct locale apply在冻结materialization之后执行两次execute-time governance复验，apply成功后再做post-plan source identity与exact worktree-path gate；全程无Git remote或Shopify child。

Local apply的TDD冻结从可观失败开始：Rust contract首次因缺少`PreparedBackfill`/prepare/execute authority而编译失败；Python apply black-box首次均停在旧的未实现apply guard，不是fixture或assertion伪红。转绿后，4个Rust apply contract覆盖bytes/existence/symlink/mode与locale governance dirty/detached/commit drift；13个backfill CLI black-box中的apply矩阵覆盖multi-write及0755 mode、no-op、全批次unknown blocker、child exit23、patch后最终preimage drift、locale unexpected residue与deferred locale gate skip。11个backfill Go/Rust differential全部实际通过，对比report/runtime terminal状态、Git event order、patch stdin digest/size、owner bytes/modes、failure residue和exit code。失败注入同时证明per-file直写、first-write-before-later-error、skip-final-check、shell argv、remote Git与false remote claim类mutant无法通过现有合同；未执行真实mutation engine，不将这些失败注入夸大为mutation score。

Local apply fresh closure：`cargo fmt --check`、strict Clippy与`cargo test --all-targets --all-features -- --test-threads=1`均exit0，62个test-result suites合计983 passed/0 failed/0 ignored；Python black-box为84/84；全量Go/Rust differential为69项，67项实际通过、2项仅因隔离审计环境未提供lineage namespace按设计skip。OpenSpec 1.11/1.10/1.7 strict、Python compileall、`git diff --check`、92个第三方package license metadata均通过。Count-only leak gate扫描180个新项目普通文件且未读取`.env`，原module/公司品牌/真实store domain/非中性email/credential-like文件均为0；6个文件仅含开源协议观察所需的公开Shopify bot identity，已单独分类。最终本地code/spec review为C0/I0；未执行commit/push/cursor advance、Git remote、Shopify/auth/readback/Connector/Preview/Publish/Live或任何公开动作。

Dev snapshot JSON backfill的JIT audit仍使用同一baseline `6fae358a6dcecb51dbc77ae775e2bf3fa665b850`。必要source locators与file SHA-256为：`internal/devbackfill/devbackfill.go` `2e4901f741d8556a98945526206ef4785b8ac0079d40f435de7eede448ce03ef`、`internal/devbackfill/devbackfill_test.go` `ffeae5ccf7c145be183eb6000bde3002ac248eeec4cfa96dbb61bd2b6d3d2e32`、`cmd/shopify-theme/main.go` `bd313bfffa30a1e3606b96a4b44d42eb330682e4129c0e405f9cd44c6cf5fd12`、`cmd/shopify-theme/main_test.go` `c19913c7d8ce88ae279eedc966999ae2ec3473679b4ac61048f36d353eb77a5c`。仅审计`runDevJSONBackfillPlan`、`internal/devbackfill`与直接tests，未扩张到其他CLI或业务内容。

Dev snapshot requirement traceability为：

| Contract | Source/test/oracle evidence | Frozen boundary |
|---|---|---|
| CLI/runtime顺序 | `runDevJSONBackfillPlan`及CLI tests | dispatch仅删除exact `--`，Go FlagSet在首个positional/lone `-`停止；parse后required顺序为`store`→`snapshot`，再begin local runtime。新产品不恢复retired `evidence-out`，该surface保持unknown。Capability为`dev-json-backfill`，report为`dev-json-backfill.json`。 |
| Snapshot authority与tree scan | `safeSnapshotRoot`、`runtimePullRunRoot`、`snapshotFiles`及snapshot tests | snapshot必须exact为project内`.runtime/pull/<store>/<single-run-id>/theme`目录；project到root的任意symlink、snapshot tree内任意symlink都使全命令失败。目录忽略，其他non-directory按slash path排序；accepted nonregular的read error只将该path改为rejected，不使全命令失败。 |
| Owner classification | `ClassifyPath`与classifier tests | app-owned优先preserve；`config/settings_data.json`、direct `sections/*.json`、任意`templates/**/*.json`写store overlay；`config/settings_schema.json`写`src/`；direct locale为`locale_needs_review`，nested locale为unknown；markets/assets/snippets JSON需review；`.json`大小写敏感，其他path关闭拒绝。这是dev snapshot独有classifier，不能误用cursor backfill owner模型。 |
| Semantic/report | `summarizePath`、`shopifyjson.Normalize`/`SemanticEqual`及Create tests | source先可normalize；target missing、read failure、semantic equal/changed有固定summary。Dry保留accepted semantic error；apply使用sorted path中最后一个blocker，且在任何write前返回。Apply失败的product report为零值，runtime trace/store仍由CLI authority输出并标记failed。 |
| Local apply | `applyWrites`与apply tests | 所有无semantic error的accepted path，包括semantic no-op，都先在各target同目录创建temp，normalize后写入、chmod `0644`、close；全部prepare成功后再按sorted path顺序rename。Prepare失败清理temp但保留已建目录；rename失败不rollback已rename owner，仅best-effort清理剩余temp。Source没有preimage freeze/final CAS/fsync，Rust不得藉Phase 5复用改变该可观流程。 |
| External/process boundary | neutral oracle与runtime source inspection | dry与apply都仅有3个本地provenance Git child，零Git remote、零Shopify child；snapshot不是Shopify readback，不能据此宣称Connector/Preview/Publish/Live或remote success。 |

Neutral oracle补充观察：dry的4个accepted path按`config/settings_data.json`、`config/settings_schema.json`、`sections/header-group.json`、`templates/index.json`排序，7个rejected亦按snapshot path排序；apply将四个target全部物化为`0644`、保留trailing newline并移除transport header。Invalid JSON apply exit1，owner未变，product `snapshot_root`/`apply`/path arrays回到零值，runtime为failed。Unix socket作为accepted `.json` nonregular时dry exit0，该path被改为无semantic的`cannot read snapshot content` rejection。上述观察使用中性store/domain/content，未执行真实pull或任何远程操作。

Dev snapshot的TDD冻结同样从可观失败开始：Rust contract首次因缺少`backfill::dev_snapshot`而编译失败；5个Python black-box首次都只得到unknown command；4个初始Go/Rust differential中Go oracle正常执行而Rust仍为unknown command。接入最小CLI后，help先转绿，其余4个black-box又因runtime capability allowlist尚未登记而失败；登记exact `dev-json-backfill`后继续以normalization edge differential发现lone surrogate replacement差异，并复用现有Go-compatible replacement primitive修正。最终focused Rust为6/6、black-box为6/6、differential为5/5，覆盖classifier、required/removed surface、dry/runtime、semantic no-op rewrite、`0644` mode、invalid zero report、snapshot/target symlink、nonregular read rejection、post-prepare target drift overwrite、temp prepare零rename、后段rename partial prefix以及invalid UTF-8、lone surrogate、U+2028/U+2029、duplicate last-wins与large integer。

Dev snapshot fresh closure：`cargo fmt --check`、strict Clippy与`cargo test --all-targets --all-features -- --test-threads=1`均exit0，63个test-result suites合计989 passed/0 failed/0 ignored；Python black-box为90/90；全量Go/Rust differential为74项，72项实际通过、2项仅因隔离审计环境未提供lineage namespace按设计skip。OpenSpec 1.11/1.10/1.7 strict、Python compileall、`git diff --check`以及92个第三方package license metadata均通过且缺失license metadata为0。Count-only leak gate扫描185个新项目普通文件且未读取`.env`，原module/公司品牌/真实store domain/非中性email/strong credential pattern均为0；6个文件仅含开源协议观察所需的公开Shopify bot identity，已单独分类。最终本地code/spec review为C0/I0；没有执行真实snapshot pull、Git remote、Shopify/auth/readback/Connector/Preview/Publish/Live或任何公开动作。

Evidence closure的JIT audit继续复用已登记的`cmd/shopify-theme/main.go`、`internal/backfillplan/backfillplan.go`与`internal/devbackfill/devbackfill.go`，并只追加读取`internal/runartifact/runartifact.go`及直接tests；两者SHA-256已登记在首轮表中。必要范围限定为`beginRuntime`、`finishRuntime`、`Run.Finish`/`Load`/manifest parity/artifact validation、cursor detached-worktree cleanup和dev temp cleanup；未审计其它命令的evidence-finalize、业务report或远程流程。

Evidence closure requirement traceability为：

| Contract | Source/test/oracle evidence | Frozen boundary |
|---|---|---|
| 产品report与runtime manifest是两个claim域 | `backfillplan.Prepare`、`devbackfill.Create`固定report vectors；`beginRuntime`按source prelude形成runtime vector；source-unavailable neutral oracle | report不追加dirty/detached/path/cleanup claim；runtime只按remote-unreadback→source-unavailable→dirty→detached记录实际来源事实，不能把二者合并成同一vector |
| first occurrence与consumer validation | `runartifact.Run.Finish`的`uniqueStrings`、`Load`、`ValidateManifestParity`、`ValidateArtifacts`及直接tests | runtime claim先trim、drop empty、按first occurrence去重；consumer显式重验terminal identity、manifest bytes、registered report hash/size与`remote_write=false`，不新增第二个evidence CLI |
| normal teardown与cleanup residue | `backfillplan.buildBinaryPatch`/`closeDetachedWorktree`、`devbackfill.applyWrites`及apply tests；neutral cleanup-failure oracle | normal cursor apply reaps每个fake direct child并移除private transaction；cleanup child失败保留一个worktree residue且owner未apply。Dev temp成功/失败按Phase 6冻结语义清理；patch只经child stdin传递，不生成额外patch file |
| raw child output hard boundary | `backfillplan.runGitBytesInput`静态source与cleanup-failure oracle确认source把失败CombinedOutput拼入error | 用户凭据边界优先：Rust保留process category、positive exit、operation context与recovery action，但不把raw stdout/stderr或其digest写入error/report/runtime/user output；differential显式断言该窄差异，不归一其它字段或残留 |

本轮修正了一个pre-audit OpenSpec假设：path/preimage/cleanup失败在source中是terminal error与filesystem residue，不会追加到产品report或runtime Cannot Claim。把它们改写成新claim会改变机器JSON合同，故已从requirement/tasks移除；这与Phase 6修正dev target CAS一样，是planned assumption校正，不是source/test/oracle冲突。

Evidence closure的TDD/characterization从三个独立观察面闭合：Rust consumer tests验证固定产品vector、runtime first-occurrence reducer与artifact/manifest二次校验；Python black-box证明normal cursor apply回收全部直接fake child且不留transaction/temp，并冻结cleanup failure的单一worktree残留；Go/Rust differential证明除raw child output hard boundary外，report、runtime safe fields、Git event order、exit与filesystem residue一致。Raw sentinel在冻结Go oracle的error/manifest中可观察，而Rust输出计数为0；这是用户凭据边界优先的已记录窄安全差异，不被归一成来源一致。

Fresh closure全部exit0：`cargo fmt --check`、strict Clippy和单线程全量Cargo tests通过，Cargo枚举的991个父测试全部通过；Python black-box为93/93；Go/Rust differential共76项，其中74项实际通过、2项因隔离审计环境没有lineage namespace按设计skip；Python compileall通过。OpenSpec 1.11/1.10/1.7 strict均通过，offline inventory记录92个第三方package且license metadata缺失0，`git diff --check`通过。归档后的count-only gate扫描187个普通文件且未读取`.env`，原module/公司品牌/真实store domain/非中性email/strong credential pattern均为0；7个文件只含开源协议观察所需的公开Shopify bot identity并单独分类。独立本地code/spec review为C0/I0。

本change没有未决backfill source/test/oracle冲突。三个与本change无依赖的deploy subslice仍隔离在各自change中：Theme Check空列表`null`/`[]`、after-identity child failure的exit/evidence投影、以及post-push remote mismatch的结构化SHA；它们不会被本次archive同步。没有执行真实Git remote、Shopify/auth/readback、Connector、Preview、Publish、Live、public repository/release、LICENSE选择或package publication，这些均保持`Cannot Claim`并继续作为独立授权门。

OpenSpec 1.11.0原生archive已将本change归档为`2026-08-28-freeze-backfill-orchestration`，同步current `backfill-orchestration` spec并新增8条requirements；归档后OpenSpec 1.11/1.10/1.7 `validate --all --strict`均为4/4通过。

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

Path decision持有canonical relative path、owner bucket/target与closed reason。Cursor semantic plan持有base/current/candidate bytes、mode、existence、materialized result和preimage identity；dev snapshot plan只冻结snapshot source bytes与semantic result，不取得target identity。公开report只投影safe summary，不输出raw敏感bytes。

Locale current authority必须来自同一composition materialization结果，不能由store shadow或mutable dist替代。Dry plan完成后外部文件变化不得修改prepared source bytes；cursor apply复验target preimage，dev snapshot apply则忠实保留无target CAS的来源行为。

替代方案是apply时重读snapshot source并重新规划；这会改变决策时点并允许TOCTOU重分类，拒绝。不得把cursor的target CAS移植到dev snapshot，因为这会改变已冻结的失败残留。

### 6. Cursor apply使用local Git patch；dev snapshot使用temp→rename

Cursor apply在任何mutation前先完成所有path/semantic错误汇总、governance source check和target snapshot；执行前再次验证governance与全部preimages。随后生成同一批frozen writes的binary patch并以structured `git apply --binary --whitespace=nowarn -`执行，以保留参考实现的mode/bytes与all-or-fail边界。

Dev snapshot apply同样先收集全部semantic blocker，但对所有可写path先在target同目录创建`0600` temp，写入冻结的normalized bytes、chmod `0644`并close；全部temp准备成功后才按sorted path顺序rename。它不执行target CAS、fsync或rollback：temp prepare失败时零rename并best-effort清理temp，后段rename失败时保留已完成的owner前缀并清理剩余temp。

Cursor不自行实现新的通用patch引擎；dev snapshot也不复用composition replacement transaction改变来源行为。Apply之后只报告actual local facts；cursor的Git status/write-path gate仍需单独冻结。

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
- [本地apply仍会修改用户source worktree] → 仅显式`--apply`启用，默认dry-run；cursor通过全批次preflight、final preimage复验、功能worktree和Git diff提供可恢复边界。Dev snapshot只保证temp准备阶段零rename，后段rename失败可能留下已完成前缀且不得宣称rollback；两者都绝不自动commit/push。
- [第三方依赖或源码权利不因clean-room重写自动清除] → 不复制源码；dependency metadata、版权、LICENSE、脱敏与public release继续作为独立发布前审查门。

## Migration Plan

1. 先以新增命令形式交付dry plan；未实现的后续slice保持不可调用，不建立stub成功路径。
2. Cursor/semantic/apply各自通过OpenSpec、Rust、black-box与differential后再开放对应行为；`--apply`在完整安全门通过前不进入正式CLI。
3. 每个完成slice创建本地commit；不push、不merge、不创建PR。
4. 若回滚，撤销对应本地commit即可；已执行的local apply保留为普通Git worktree diff，由操作者审查/恢复，不自动执行destructive cleanup。
5. 完整能力与无冲突requirements验证后才sync/archive；公开、LICENSE、package/release与remote action仍需独立确认。
