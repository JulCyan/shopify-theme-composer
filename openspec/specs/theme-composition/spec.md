# theme-composition Specification

## Purpose
定义 Shopify Theme Composer 如何把严格验证的多站点配置、共享 source、受治理 overlay 与 store-specific JSON 冻结为可复算 plan，并安全生成带结构化 evidence 的 Shopify theme artifact。

## Requirements

### Requirement: CLI 暴露明确的 composition 入口

系统 SHALL 通过唯一 `shopify-theme-composer` binary 暴露 `check` 与 `build`；未实现的产品 slice不得success stub。`check`只接受默认`.`的`--root`、必填`--store`与可选`--json`，不暴露review intent。`build`另接受必填`--out`与optional `--overlay-review-intent`；empty表示absent，nonempty whitespace在composition `Inspect`拒绝。Composition intent只允许local `check|build|dev` purpose；check CLI不暴露该flag，build可选flag，dev的dry-run-only入口由dev spec定义。

无intent的ready build写normal replacement并`deliverable=true`。有效intent只在至少一个active+applicable+review-required patch存在时产生`review-only`；不要求patch selected，且不得bypass任何`invalid`。Review-only output只能是project内store-scoped `.runtime/.../<store>`，MUST NOT写`dist`，report/materialization均`deliverable=false`。

#### Scenario: 顶层帮助
- **GIVEN** 用户未请求任何远程能力
- **WHEN** 执行 `shopify-theme-composer --help`
- **THEN** stdout列出`check`与`build`且状态0，不修改项目文件

#### Scenario: 缺少或未知命令
- **GIVEN** 任意工作目录
- **WHEN** 不带命令或传入未知命令
- **THEN** stderr给出`missing command`或`unknown command`类别与上下文
- **THEN** 进程退出状态为1

#### Scenario: 命令级帮助保持冻结退出语义
- **GIVEN** `check`或`build`命令
- **WHEN** 传入`--help`
- **THEN** 帮助写入stderr，错误类别为`flag: help requested`
- **THEN** 进程退出状态为1

#### Scenario: required flag 缺少可用 value
- **GIVEN** `--store`或`--out`被省略、位于argv末尾、下一token是另一个option、使用empty `--flag=`或收到explicit empty string
- **WHEN** 解析`check`或`build`
- **THEN** stderr只输出产品类别`--store is required`或`--out is required`，stdout为空，状态1
- **THEN** 不泄露parser-specific `a value is required`文本，不调用Git或Shopify

#### Scenario: 单个连字符保持为 flag value
- **GIVEN** `--store -`或`--out -`后续`--root`缺值
- **WHEN** 解析argv，无论单个连字符使用独立token或`--flag=-`
- **THEN** stderr报告真正的`--root`缺值parser category，stdout为空，状态1
- **THEN** 不改写为store/out required类别，不调用Git或Shopify

#### Scenario: build review intent改变local artifact
- **GIVEN** active+applicable+review-required patch和valid nonempty intent
- **WHEN** build输出到store-scoped `.runtime`
- **THEN** status为`review-only`，current frozen review payload进入eligible intermediate layer，hash非空且`deliverable=false`
- **THEN** 不写`dist`，不调用Shopify/Git remote

#### Scenario: intent不能伪造或bypass
- **GIVEN** intent whitespace-only、purpose非local、没有applicable review-required target或任一patch invalid
- **WHEN** composition检查intent
- **THEN** 分别返回intent/target/blocked类别且无artifact write

### Requirement: Registry 使用严格的当前 YAML 合同
系统 SHALL 只从项目根目录读取 `stores-config.yaml`，拒绝未知字段、重复 key、多文档、credential-like key、缺失必填值与旧格式旁路。Registry SHALL 包含正版本号、`src`/runtime/dist defaults、至少一个 store、恰好一个已启用 golden store，以及安全且唯一的 store id。

#### Scenario: 有效多站点 Registry
- **GIVEN** defaults 指向 `src`、`.runtime/theme` 与 `dist`，并定义 `alpha-store`、`beta-store`
- **WHEN** 为已启用 `alpha-store` 生成 plan
- **THEN** plan 解析到 `src` 与 `stores/alpha-store`
- **THEN** evidence 包含 store id、`example.myshopify.com`、rollout 状态与 registry store 数量

#### Scenario: Registry 结构不确定
- **GIVEN** YAML 含未知字段、大小写归一后重复 key、第二个 YAML document 或 credential-like key
- **WHEN** 执行 `check` 或 `build`
- **THEN** 系统在读取 theme 文件前失败
- **THEN** stderr 保留 `validate store registry` 类别和具体字段上下文，退出状态为 1

#### Scenario: Registry 路径绕过 canonical source 模型
- **GIVEN** `sourcePath` clean 后未解析到 `<root>/src`，或目标 store 的 `overlayPath` clean 后未解析到 `<root>/stores/<store>`
- **WHEN** 生成 composition plan
- **THEN** 系统 fail-closed，不读取或写入该替代路径

#### Scenario: 旧 Registry 不形成兼容入口
- **GIVEN** 项目仅有 `stores.config.json`
- **WHEN** 执行 composition 命令
- **THEN** 系统报告缺少 `stores-config.yaml` 并退出 1
- **THEN** 不创建迁移文件或 legacy mode

### Requirement: 输入树在 composition 边界被冻结

系统 SHALL 只接受Shopify roots `assets|blocks|config|layout|locales|sections|snippets|templates`下canonical UTF-8 regular files，拒绝root file、未知/hidden/generated segment、symlink、nonregular、duplicate与scan identity change。Canonical path拒绝empty/absolute/backslash/NUL/LF/empty segment/`.`/`..`及case-insensitive generated/dependency segment；CR本身不拒绝。Unix scanner保持capability-relative before/open/read/after identity；non-Unix在读取输入前fail closed。

冻结边界 MUST 同时覆盖manifest selection、version-2 registry/evidence、Git-reviewed identity以及current source/overlay/store payload的exact bytes、raw SHA、normalized Git mode和owner。Evaluator完成后materializer不得重读这些输入；overlay drift获intent授权时使用current frozen overlay bytes，而非Git reviewed bytes。

#### Scenario: 冻结合法 source 与空或 JSON-only store layer
- **GIVEN** `src`含最小Theme文件与唯一valid `theme_info`，store为空或只含allowed JSON，并有合法manifest/registry/evidence/current overlay
- **WHEN** 生成inspection
- **THEN** plan排序保存bytes、mode、hash、layer/owner及patch evaluation
- **THEN** 后续materialization不重新打开source、overlay、store、registry或evidence；期间修改任一输入不会改变frozen output

#### Scenario: 输入含 symlink 或 runtime code
- **GIVEN** 输入含symlink/nonregular/scan identity drift，或store含不允许runtime code
- **WHEN** 生成plan
- **THEN** 系统以`source-layer-invalid`、`store-layer-invalid`或`store_runtime_code` exact类别fail closed
- **THEN** 不创建output

#### Scenario: canonical path 保留 CR fidelity
- **GIVEN** allowed root的path含CR但不含NUL/LF/backslash
- **WHEN** freeze/hash
- **THEN** 保留原UTF-8 bytes并参与hash
- **THEN** 不因CR本身拒绝该path

### Requirement: Overlay manifest 决定精确 payload selection

系统 SHALL 读取exact-field version 2 `overlays/manifest.json`与JSON-only `overlays/patches.json`。Manifest SHALL 只使用`all|selected` include mode、canonical Shopify payload paths与互斥的all-store/explicit-store scope，并稳定产生selected/excluded/scope-excluded lists。Patch registry top-level required fields为`version`,`patches`，version exact 2且`patches` MUST 是array；每个patch required fields依次为`id`,`declaredState`,`placement`,`scope`,`reason`,`risk`,`changes`,`validationEvidence`,`exitCondition`，其中`changes`与`validationEvidence`均 MUST 是nonempty arrays。系统拒绝unknown/duplicate/missing/null/type mismatch、第二JSON value与duplicate patch/payload owner。Input object key order非语义，array order保留，最终patch/payload/finding canonical排序。

Patch id为lowercase kebab；state=`active|retired`；placement=`overlay-replacement|direct-src`；risk=`low|medium|high|critical`；reason/exitCondition trim后非空；validationEvidence非空。Scope为`stores`,`allStores`，allStores true要求stores empty，否则stores非空且unique。每个change required `path`,`oldVendor`,`currentPatched`且path canonical/unique；两个anchor required fields均为`locator`,`sha256`且hash exact lowercase 64-hex：oldVendor locator为full lowercase 40/64-hex commit revision与`treePath="src/<path>"`的`git-object`，currentPatched为full lowercase 40/64-hex blob objectId的`git-blob`。`direct-src`要求allStores、限定`.liquid|.js|.css|.scss`并从`src`冻结current bytes；replacement从`overlays`冻结current bytes。

每个top-level `validationEvidence` ref required fields为`path`,`sha256`；path只允许canonical `ops/...|specs/...`，同一array内path/ref不得重复，且每个ref都必须验证exact raw bytes SHA。Evidence required fields为`schemaVersion`,`patchId`,`result`,`reviewedVendorHashes`,`reviewedPayloadLocators`,`reviewedPayloadHashes`,`validations`,`reviewer`,`reviewedAt`；schemaVersion exact 2、result `approved`、patchId match、reviewer nonempty、reviewedAt exact valid UTC calendar `YYYY-MM-DDTHH:MM:SSZ`。三个reviewed map与registry-derived maps exact deep-equal/nonempty；每个validation required `kind`,`evidence`,`result`，validations/evidence arrays均nonempty且result全pass，kind=`test|theme-check|behavior-smoke|design-review|readback|other`；每个nested evidence ref同样required `path`,`sha256`，path仅canonical `ops/...|specs/...`，同一nested array内path/ref不得重复且raw hash匹配。

Manifest selection先于registry/evaluator：store out of scope使all payload进入scopeExcluded；in scope时`all`选全部，`selected`只选includes，excludes wins。Include/exclude必须指向existing regular payload且各自unique。每个patch scope MUST 是manifest scope的subset，不得声明manifest scope以外的store。`applicable = active && scope contains store`；`selected = selected payload count == patch payload count`且zero=false、partial=false并error。所有patch含nonapplicable/unselected/retired仍执行structure/evidence/Git/current-state evaluation；direct-src通常selected=false但applicability gate不看selected。

Patch registry为空时，source中不存在的selected overlay仍按managed additive进入artifact并由overlay owner描述。任何与source相交的replacement若没有valid registered patch owner，MUST产生`unregistered_overlay_replacement` error并阻断；nonempty entry不得再返回旧`patch-registry-entry-not-supported`。

#### Scenario: all mode 的 managed additive overlay
- **GIVEN** version 2 manifest对所有store启用、patch registry为version 2 empty array，且overlay payload在source中不存在
- **WHEN** 为`alpha-store`生成plan
- **THEN** payload出现在`selectedFiles`，owner layer为`overlays`
- **THEN** control files不进入artifact

#### Scenario: selected 与 excluded
- **GIVEN** selected mode精确include一个existing regular payload并exclude另一个，或target store不在manifest scope
- **WHEN** selection
- **THEN** evidence稳定列出互斥canonical sorted selected/excluded/scope-excluded paths
- **THEN** excluded/scope-excluded bytes不进入artifact

#### Scenario: exact replacement与direct-src entries
- **GIVEN** 两种placement的valid locators/evidence/current payload
- **WHEN** evaluator运行
- **THEN** 解析全部exact fields并按scope/selection派生applicable/selected，不把direct-src误判为additive

#### Scenario: strict registry或evidence failure
- **GIVEN** unknown/duplicate/null/trailing、wrong locator/type/mode/hash/path/calendar或任一nested evidence失败
- **WHEN** 解析/evaluate
- **THEN** patch为`invalid`且intent不能bypass

#### Scenario: partial selection失败
- **GIVEN** patch只有部分payload selected
- **WHEN** evaluate
- **THEN** `selected=false`并产生`partial_selection` error

#### Scenario: 未归属的 source intersection
- **GIVEN** empty registry下一个selected payload分别不在source或与source相交
- **WHEN** compose
- **THEN** 前者作为managed additive并由overlay owner描述；后者产生`unregistered_overlay_replacement`并阻断

#### Scenario: 尚未冻结的 patch entry fail-closed
- **GIVEN** patch registry 含合法或结构无效的 nonempty version-2 entry
- **WHEN** 系统解析并 evaluate registry、evidence、Git anchors 与 current payload
- **THEN** 合法 entry 进入完整 patch evaluation，不返回旧`patch-registry-entry-not-supported`
- **THEN** 结构、evidence、locator、hash 或 current-state 无效的 entry 以对应 exact finding fail-closed，intent不能bypass

### Requirement: 外部进程边界只支持 captured Git resolver startup

Composition slice SHALL 只通过`external::process`与`external::git`的`std::process::Command` structured argv执行captured short Git commands，禁止shell、stdin、Git write/remote/network。Git executable使用维护中的`which` 8.x从initial PATH解析absolute并冻结；cwd保持caller cwd，repo selection只由argv。Composition内interactive inherited-stdio、long-lived signal forwarding与PTY不形成stub，其实现仅属于对应dev requirement。Inherited env先case-insensitive移除全部`GIT_*`，再exact设置`GIT_NO_REPLACE_OBJECTS=1`,`GIT_NO_LAZY_FETCH=1`,`GIT_TERMINAL_PROMPT=0`,`GIT_CONFIG_NOSYSTEM=1`,`GIT_CONFIG_GLOBAL=<platform-null-device>`。

Startup exact order为：

1. `git --no-replace-objects -C <canonical-root> rev-parse --show-toplevel`
2. `git --no-replace-objects -C <canonical-root> rev-parse --absolute-git-dir`
3. `git --no-replace-objects -C <canonical-root> rev-parse --path-format=absolute --git-common-dir`
4. `git --no-replace-objects --git-dir=<canonical-common-dir> rev-parse --show-object-format=storage`

Project root必须exact repository/worktree root，canonical root/git-dir/common-dir identity被冻结，storage仅`sha1|sha256`。每个vendor locator按registry patch/change顺序执行`cat-file -t <revision>`→`ls-tree -z --full-tree <revision> -- <treePath>`→`cat-file blob <resolved-id>`；`cat-file -t` MUST证明revision直接为commit，`ls-tree`结果 MUST 恰好是requested exact path、type blob、mode `100644|100755`，不得接受alias/path mismatch/tree/nonblob/其它mode。Payload执行`cat-file -t <objectId>`→`cat-file blob <objectId>`且objectId必须直接为blob。Object calls均用`--git-dir=<canonical-common-dir>`，每call前后复核repo identity；context/identity cancellation是whole-run error，普通invalid locator进入stable finding。

#### Scenario: 空 registry 仍初始化只读 Git resolver
- **GIVEN** preliminary registry/theme validation、manifest selection与version-2 `patches: []` parse均成功
- **WHEN** evaluator startup
- **THEN** fake Git按顺序只收到上述四条structured argv
- **THEN** 不调用Shopify、shell、Git write/remote、network、Connector、Publish或Live

#### Scenario: 单replacement patch调用九条Git
- **GIVEN** 一个valid replacement change
- **WHEN** evaluate vendor与payload
- **THEN** exact顺序为四startup、三vendor、两payload，SHA-1/SHA-256 object format均可

#### Scenario: repository identity 或 object format 不受支持
- **GIVEN** executable missing、root/identity drift或unsupported object format
- **WHEN** initialize/evaluate
- **THEN** 系统以`patch-evaluator-unavailable` fail closed，且无frozen source/store writable plan/materialization

#### Scenario: Git resolver startup 失败保留 partial evidence
- **GIVEN** common registry/theme/manifest/patch parse成功但Git startup失败
- **WHEN** `check --json`
- **THEN** stdout先输出governance status blocked、error code `patch-evaluator-unavailable`的two-space partial JSON与final LF并flush
- **THEN** categorized error随后写stderr，进程状态1
- **THEN** frozen source/store plan与materialization尚未开始

### Requirement: Layer precedence 与 store data 冲突可判定

系统 SHALL 按`src -> eligible overlays -> stores/<store>`构造artifact。Effective state precedence为：任一error=`invalid`；无error至少一warning=`review-required`；无finding=`ready`；clean retired=`null`。`invalid`压过intent/review。Text marker exact raw pair为`shopify-theme-composer-patch:<id>:begin|end`各一次且begin在前：direct-src always required；replacement仅comment-capable text且reviewed vendor hash != reviewed payload hash时required。新产品不接受继承marker的fallback、alias、migration、dual-marker或environment switch。

Eligibility矩阵如下：

| Patch/intent | Preflight | Materialized | Effect |
|---|---|---:|---|
| active+applicable+selected+ready，无intent | `ready` | true | frozen current payload进入artifact |
| active+applicable+review-required，无intent | `blocked` | false | 无writable plan/artifact |
| active+applicable+selected+review-required，有valid intent | `review-only` | true | current review payload进入local artifact |
| active+applicable+unselected+review-required，有valid intent | `review-only` | false | source bytes保留 |
| active+nonapplicable+review-required，无intent | 不单独阻断 | false | source bytes保留 |
| only nonapplicable review-required+intent | error no applicable target | false | 无artifact |
| any invalid | `blocked` | false | intent不能bypass |
| retired | clean null；residue/integrity invalid | false | never materialized |

Store layer只可覆盖`config/settings_data.json`、top-level `sections/*.json`、`locales/*.json`与`templates/**/*.json`；其它overlay/store same-path conflict或store runtime code MUST阻断。Store JSON可覆盖eligible patch中间bytes并成为final owner；patch row `materialized=true`只说明patch进入intermediate layer，不保证final owner仍overlay。

#### Scenario: store JSON 覆盖 source 或 overlay JSON
- **GIVEN** 三层提供允许的same JSON path
- **WHEN** compose
- **THEN** artifact使用store bytes，`CompositionPlan` final owner记录`stores` layer、原始source path、SHA-256、mode与`runtime_sync_writable=true`
- **THEN** eligible patch row仍准确记录intermediate materialization，不把patch materialized误称为final owner

#### Scenario: review intent eligibility
- **GIVEN** selected/unselected/nonapplicable/invalid patch矩阵
- **WHEN** evaluate with/without intent
- **THEN** status/materialized/effect精确遵循上表

#### Scenario: store 尝试覆盖 runtime code
- **GIVEN** store覆盖Liquid/asset等不允许path
- **WHEN** compose
- **THEN** 系统报告`store_runtime_code`或相应conflict finding并阻断materialization

### Requirement: Composition plan 与 JSON evidence 可复算

系统 SHALL 使用`theme-tree-sha256-v2`按path排序hash：algorithm header后逐file写`path NUL git-mode NUL sha256(bytes) LF`，拒绝duplicate/conflict/ancestor-file prefix和empty tree。Owners按runtime_path排序，exact fields为`runtime_path`,`layer`,`source_path`,`source_sha256`,`source_mode`,`runtime_sync_writable`,optional `blocked_reason`；review overlay owner为layer `overlays`、source `overlays/<path>`、writable=false、blocked reason `registered_overlay_requires_review`。Source/direct-src也不可runtime sync；store JSON/managed additive JSON按既有owner规则。

Evaluation JSON top-level field order为`schemaVersion`,`store`,`purpose`,`manifestSchemaVersion`,`manifestId`,`includeMode`,`registrySchemaVersion`,`themeIdentity`,`reviewIntent`,`selectedFiles`,`excludedFiles`,`scopeExcludedFiles`,`patches`,`findings`,`deliverable`,`materializedRootHashAlgorithm`,`materializedRootSha256`；schemaVersion exact2、manifest/registry schema version exact2。ThemeIdentity order为`name`,`author`,`version`,`sourcePath`,`sourceSha256`。`reviewIntent`和root hash不omit，absent/preflight为null；arrays non-null/canonical sorted，hash algorithm exact。Patch row order为`patchId`,`declaredState`,optional `placement`（v2实际存在）,`effectiveState`,`applicable`,`selected`,`materialized`,`reviewedVendorHashes`,`currentVendorHashes`,`reviewedPayloadHashes`,`currentPayloadHashes`,`findings`；effectiveState不omit；finding为`severity`,`code`,optional `path`,`message`；map keys sorted。Canonical evaluation为compact one-line+LF，outer check/dev JSON可two-space indent。

Two-view合同：

| View | `deliverable` | root hash | patch materialized |
|---|---:|---|---:|
| `Inspection.Report()` preflight/blocked | false | null | all false |
| expected ready | true | managed expected hash | eligible true |
| expected review intent | false | managed expected hash | eligible review true |
| successful normal publish | true | verified hash | eligible true |
| successful review publish | false | verified hash | eligible review true |

Consumer MUST 先检查`PreflightStatus=ready|review-only|blocked`，blocked不得调用expected success。Current bytes/mode/owners在Inspect被冻结；materializer不重读输入。Review intent不会把Git reviewed bytes替代current frozen drift bytes。

Outer `check --json`继续保留current error envelope：common evidence尚不可构造的registry/theme/preliminary failure输出generalized zero/pre-report（empty store/source/store-root/status/theme identity、counts 0、`allowed_root_dirs=null`，无shopify_store/evaluation/owners）；manifest/patch control failure在common evidence已知时输出common partial+blocked governance+exact error code；preliminary与control同时invalid时earlier preliminary category wins且不启动manifest/Git。所有partial JSON均two-space+LF并先flush，stderr随后输出category。

#### Scenario: 非相邻 ancestor file collision
- **GIVEN** files `assets/a`,`assets/a-aux`,`assets/a/b`
- **WHEN** hash
- **THEN** prefix collision fail closed，无root hash

#### Scenario: check JSON 成功
- **GIVEN** 合法composition
- **WHEN** `check --root <root> --store alpha-store --json`
- **THEN** stdout只包含two-space indented JSON与final LF，stderr为空，进程状态0
- **THEN** JSON包含common registry、theme identity、allowed roots、selected/excluded/scope-excluded、findings、evaluation与hash-algorithm fields
- **THEN** JSON不包含materialized owners或`repository_hygiene`
- **THEN** preflight evidence标记`deliverable=false`、root hash null且不声称已经materialize

#### Scenario: intent two-view不可折叠
- **GIVEN** valid review intent
- **WHEN** 比较inspection和expected/success report
- **THEN** preflight全patch materialized=false/hash null，expected/success按eligible rows和hash更新且deliverable仍false

#### Scenario: 输入改变不影响immutable materialization
- **GIVEN** Inspect完成后source/overlay/store改变
- **WHEN** materialize
- **THEN** 使用frozen bytes/mode/owners；任何reread mutant失败

#### Scenario: common evidence 尚不可构造的 early failure
- **GIVEN** `--store`已通过flag validation，但registry、theme identity、top-level source/store validation或preliminary store JSON在common evidence前失败
- **WHEN** `check --json`
- **THEN** stdout先输出typed generalized zero/pre-report：empty store/source/store-root/status/theme identity、counts 0、`allowed_root_dirs=null`，governance schema/status empty且`materialization_allowed=false`
- **THEN** `shopify_store`、evaluation、error code、owners与`repository_hygiene`均缺席，stdout flush后stderr category，状态1
- **THEN** 不调用Git/Shopify，不创建`.runtime`、`dist`或其它artifact

#### Scenario: manifest 或 patch registry control failure 保留 common partial
- **GIVEN** registry/theme identity/top-level source/store validation与preliminary store JSON成功，但manifest或patch registry parse/selection失败
- **WHEN** `check --json`
- **THEN** stdout先输出known common project/theme fields、blocked governance与该control failure exact `error_code`
- **THEN** stdout flush后stderr category，状态1，且Git resolver/frozen plan/materialization均未开始

#### Scenario: preliminary 与 control input 同时无效
- **GIVEN** theme identity或preliminary store JSON invalid，同时manifest/patch registry也invalid
- **WHEN** `check --json`
- **THEN** earlier preliminary category wins，stdout为generalized zero/pre-report且`PlanError`无common evidence
- **THEN** manifest/patch selection与Git均未开始

#### Scenario: owners 保留为 structured plan API
- **GIVEN** source、selected overlay与store JSON完成resolver startup/frozen plan construction
- **WHEN** composition consumer读取`CompositionPlan`
- **THEN** owners按path稳定排序，包含layer、source path、SHA-256、mode与runtime-sync-writable
- **THEN** 后续materialization/dev/backfill tests消费structured API，`check --json`不序列化owners

#### Scenario: plan 阶段无副作用
- **GIVEN** `.runtime`与`dist`均不存在
- **WHEN** 执行`check`
- **THEN** 两目录保持不存在，且不调用Shopify、shell、Git write/remote、network、Connector、Publish或Live
- **THEN** empty registry只执行已冻结四条read-only Git startup commands

#### Scenario: 同 bytes 不受遍历顺序影响
- **GIVEN** 两项目具有相同path/mode/bytes但creation order不同
- **WHEN** plan/hash
- **THEN** evaluation ordering与materialized root SHA完全相同

### Requirement: Materialization 是受 containment 保护的 replacement transaction

系统 SHALL 让normal build只写project内store-scoped `.runtime/.../<store>`或`dist/.../<store>`，先完整sibling stage、复核hash，再按current capability/identity/NOREPLACE/proof-only recovery floor发布replacement并删除stale artifact。Review-only只允许`.runtime/.../<store>`且non-deliverable，绝不写dist；其output-scope Validate error guidance只建议canonical project-local `.runtime/.../<evaluated-store>` target且不得建议`dist`，其它Validate error保留既有generic guidance。Review-only同样使用replacement transaction，dev preserving不属于本requirement。

Output拒绝root/project root/input overlap/wrong store/symlink ancestor/outside path。RecoveryPaths只含identity-proven objects；mismatch仅context。Rollback uncertainty保留verified lock/recovery并阻止cleanup/retry；committed cleanup failure携带successful publication report。

#### Scenario: 首次 build
- **GIVEN** valid ready plan与不存在的`dist/alpha-store`
- **WHEN** `build --root <root> --store alpha-store --out <root>/dist/alpha-store`
- **THEN** artifact bytes/mode与plan一致且control files缺席
- **THEN** stdout包含store、output path、preflight status、`deliverable=true`与root SHA-256，进程状态0

#### Scenario: replacement 删除 stale artifact 文件
- **GIVEN** existing output含上次artifact managed file与本plan不再包含的stale/unknown root
- **WHEN** normal build成功发布replacement
- **THEN** stale file与unknown root均不再存在，新artifact root hash等于plan hash

#### Scenario: review-only local materialization
- **GIVEN** valid intent与review-required patch
- **WHEN** build到store-scoped runtime
- **THEN** current frozen eligible review bytes被发布、hash验证、deliverable=false且dist不存在

#### Scenario: 发布前失败保留旧 artifact
- **GIVEN** existing readable artifact
- **WHEN** staging、hash或publish在commit前失败且rollback proof成立
- **THEN** old artifact bytes保持不变，进程状态1，并输出failure stage与recovery guidance

#### Scenario: rollback uncertainty保留proof-only recovery
- **GIVEN** existing artifact且publish failure后restoration无法证明
- **WHEN** transaction返回rollback uncertainty
- **THEN** 进程失败并保留identity-proven recovery/verified lock/context，禁止retry/cleanup

#### Scenario: 不安全输出没有部分副作用
- **GIVEN** outside/input overlap/symlink/wrong-store output
- **WHEN** materialize
- **THEN** stage/backup/lock前拒绝，input/existing output不变且状态1

### Requirement: 本 change 的证据层级保持本地

系统 SHALL 把成功声明限定为config、capability/identity、local read-only Git object DB、plan/evaluator、local artifact与hermetic tests。Review intent只批准local non-deliverable artifact，不是remote approval。不得从local Git calls、fake process或artifact推导Shopify、Git write/remote/network、deploy、readback、backfill、Connector、Publish或Live；kernel-linearizable namespace CAS、host crash/power-loss durability与所有uninsertable race亦保持Cannot Claim。

#### Scenario: 本地 composition 全部通过
- **GIVEN** Rust、Python、mutation及optional differential gates通过
- **WHEN** 报告结果
- **THEN** 可声明config、local patch evaluation/artifact contract与tested read-only Git resolver startup/object DB behavior已验证
- **THEN** Shopify、Git write/remote/network、deploy/readback/backfill/Connector/Publish/Live及crash durability标`Cannot Claim`
