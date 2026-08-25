## MODIFIED Requirements

### Requirement: CLI 暴露明确的 composition 入口

系统 SHALL 通过唯一 `shopify-theme-composer` binary 暴露 `check` 与 `build`；未实现的产品 slice不得success stub。`check`只接受默认`.`的`--root`、必填`--store`与可选`--json`，不暴露review intent。`build`另接受必填`--out`与optional `--overlay-review-intent`；empty表示absent，nonempty whitespace在composition `Inspect`拒绝。Composition intent只允许local `check|build|dev` purpose；check CLI不暴露该flag，build可选flag，dev的dry-run-only入口由dev spec定义。

无intent的ready build写normal replacement并`deliverable=true`。有效intent只在至少一个active+applicable+review-required patch存在时产生`review-only`；不要求patch selected，且不得bypass任何`invalid`。Review-only output只能是project内store-scoped `.runtime/.../<store>`，MUST NOT写`dist`，report/materialization均`deliverable=false`。

#### Scenario: 顶层帮助
- **GIVEN** 用户未请求任何远程能力
- **WHEN** 执行 `shopify-theme-composer --help`
- **THEN** stdout列出`check`与`build`且状态0，不修改项目文件

#### Scenario: 缺少未知命令或命令级帮助
- **GIVEN** 无命令、未知命令，或`check|build --help`
- **WHEN** CLI解析argv
- **THEN** 缺少/未知命令返回产品类别1；命令级help写stderr并返回`flag: help requested`状态1

#### Scenario: required flag缺值
- **GIVEN** `--store|--out`省略、无value、empty value或下个token是option
- **WHEN** 解析`check|build`
- **THEN** stdout为空，stderr只给产品required类别且状态1，不调用Git/Shopify

#### Scenario: 单个连字符仍是value
- **GIVEN** `--store -`或`--out -`后续`--root`缺值
- **WHEN** 解析argv
- **THEN** 返回真正的`--root` parser category，不改写为required类别

#### Scenario: build review intent改变local artifact
- **GIVEN** active+applicable+review-required patch和valid nonempty intent
- **WHEN** build输出到store-scoped `.runtime`
- **THEN** status为`review-only`，current frozen review payload进入eligible intermediate layer，hash非空且`deliverable=false`
- **THEN** 不写`dist`，不调用Shopify/Git remote

#### Scenario: intent不能伪造或bypass
- **GIVEN** intent whitespace-only、purpose非local、没有applicable review-required target或任一patch invalid
- **WHEN** composition检查intent
- **THEN** 分别返回intent/target/blocked类别且无artifact write

### Requirement: 输入树在 composition 边界被冻结

系统 SHALL 只接受Shopify roots `assets|blocks|config|layout|locales|sections|snippets|templates`下canonical UTF-8 regular files，拒绝root file、未知/hidden/generated segment、symlink、nonregular、duplicate与scan identity change。Canonical path拒绝empty/absolute/backslash/NUL/LF/empty segment/`.`/`..`及case-insensitive generated/dependency segment；CR本身不拒绝。Unix scanner保持capability-relative before/open/read/after identity；non-Unix在读取输入前fail closed。

冻结边界 MUST 同时覆盖manifest selection、version-2 registry/evidence、Git-reviewed identity以及current source/overlay/store payload的exact bytes、raw SHA、normalized Git mode和owner。Evaluator完成后materializer不得重读这些输入；overlay drift获intent授权时使用current frozen overlay bytes，而非Git reviewed bytes。

#### Scenario: 冻结合法输入与patch evidence
- **GIVEN** 合法source、JSON-only store、manifest/registry/evidence/current overlay
- **WHEN** 生成inspection
- **THEN** plan排序保存bytes、mode、hash、layer/owner及patch evaluation
- **THEN** materialization期间修改任一输入不会改变frozen output

#### Scenario: symlink runtime code或identity drift
- **GIVEN** 输入含symlink/nonregular/scan identity drift，或store含不允许runtime code
- **WHEN** 生成plan
- **THEN** 系统fail closed且不创建output

#### Scenario: canonical path保留CR fidelity
- **GIVEN** allowed root的path含CR但不含NUL/LF/backslash
- **WHEN** freeze/hash
- **THEN** 保留原UTF-8 bytes并参与hash

### Requirement: Overlay manifest 决定精确 payload selection

系统 SHALL 读取exact-field version 2 `overlays/manifest.json`与JSON-only `overlays/patches.json`。Patch registry top-level required fields为`version`,`patches`且version exact 2；每个patch required fields依次为`id`,`declaredState`,`placement`,`scope`,`reason`,`risk`,`changes`,`validationEvidence`,`exitCondition`，拒绝unknown/duplicate/missing/null/type mismatch、第二JSON value与duplicate patch/payload owner。Input object key order非语义，array order保留，最终patch/payload/finding canonical排序。

Patch id为lowercase kebab；state=`active|retired`；placement=`overlay-replacement|direct-src`；risk=`low|medium|high|critical`；reason/exitCondition trim后非空；validationEvidence非空。Scope为`stores`,`allStores`，allStores true要求stores empty，否则stores非空且unique。每个change required `path`,`oldVendor`,`currentPatched`且path canonical/unique；两个anchor required fields均为`locator`,`sha256`且hash exact lowercase 64-hex：oldVendor locator为full lowercase 40/64-hex commit revision与`treePath="src/<path>"`的`git-object`，currentPatched为full lowercase 40/64-hex blob objectId的`git-blob`。`direct-src`要求allStores、限定`.liquid|.js|.css|.scss`并从`src`冻结current bytes；replacement从`overlays`冻结current bytes。

每个validationEvidence ref required fields为`path`,`sha256`，且都必须验证exact raw bytes SHA。Evidence required fields为`schemaVersion`,`patchId`,`result`,`reviewedVendorHashes`,`reviewedPayloadLocators`,`reviewedPayloadHashes`,`validations`,`reviewer`,`reviewedAt`；schemaVersion exact 2、result `approved`、patchId match、reviewer nonempty、reviewedAt exact valid UTC calendar `YYYY-MM-DDTHH:MM:SSZ`。三个reviewed map与registry-derived maps exact deep-equal/nonempty；每个validation required `kind`,`evidence`,`result`，validations/evidence arrays均nonempty且result全pass，kind=`test|theme-check|behavior-smoke|design-review|readback|other`；每个nested evidence ref同样required `path`,`sha256`，path仅canonical `ops/...|specs/...`且raw hash匹配。

Manifest selection先于registry/evaluator：store out of scope使all payload进入scopeExcluded；in scope时`all`选全部，`selected`只选includes，excludes wins。Include/exclude必须指向existing regular payload且各自unique。`applicable = active && scope contains store`；`selected = selected payload count == patch payload count`且zero=false、partial=false并error。所有patch含nonapplicable/unselected/retired仍执行structure/evidence/Git/current-state evaluation；direct-src通常selected=false但applicability gate不看selected。

Patch registry为空时，source中不存在的selected overlay仍按managed additive进入artifact并由overlay owner描述。任何与source相交的replacement若没有valid registered patch owner，MUST产生`unregistered_overlay_replacement` error并阻断；nonempty entry不得再返回旧`patch-registry-entry-not-supported`。

#### Scenario: all与selected/excluded/scope-excluded
- **GIVEN** manifest分别使用all、selected includes/excludes或store out of scope
- **WHEN** selection
- **THEN** 三个inventory互斥、canonical sorted，control files不进入artifact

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

#### Scenario: additive与unregistered intersection
- **GIVEN** empty registry下一个selected payload分别不在source或与source相交
- **WHEN** compose
- **THEN** 前者作为managed additive并由overlay owner描述；后者产生`unregistered_overlay_replacement`并阻断

### Requirement: 外部进程边界只支持 captured Git resolver startup

系统 SHALL 只通过`std::process::Command` structured argv执行captured short Git commands，禁止shell、stdin、Git write/remote/network。Git executable使用维护中的`which` 8.x从initial PATH解析absolute并冻结；cwd保持caller cwd，repo selection只由argv。Inherited env先case-insensitive移除全部`GIT_*`，再exact设置`GIT_NO_REPLACE_OBJECTS=1`,`GIT_NO_LAZY_FETCH=1`,`GIT_TERMINAL_PROMPT=0`,`GIT_CONFIG_NOSYSTEM=1`,`GIT_CONFIG_GLOBAL=<platform-null-device>`。

Startup exact order为：

1. `git --no-replace-objects -C <canonical-root> rev-parse --show-toplevel`
2. `git --no-replace-objects -C <canonical-root> rev-parse --absolute-git-dir`
3. `git --no-replace-objects -C <canonical-root> rev-parse --path-format=absolute --git-common-dir`
4. `git --no-replace-objects --git-dir=<canonical-common-dir> rev-parse --show-object-format=storage`

Project root必须exact repository/worktree root，canonical root/git-dir/common-dir identity被冻结，storage仅`sha1|sha256`。每个vendor locator按registry patch/change顺序执行`cat-file -t <revision>`→`ls-tree -z --full-tree <revision> -- <treePath>`→`cat-file blob <resolved-id>`；payload执行`cat-file -t <objectId>`→`cat-file blob <objectId>`。Object calls均用`--git-dir=<canonical-common-dir>`，每call前后复核repo identity；context/identity cancellation是whole-run error，普通invalid locator进入stable finding。

#### Scenario: 空registry只有四条startup
- **GIVEN** valid empty patch registry
- **WHEN** evaluator startup
- **THEN** fake Git只收到上述四条argv，无Shopify/shell/write/remote/network

#### Scenario: 单replacement patch调用九条Git
- **GIVEN** 一个valid replacement change
- **WHEN** evaluate vendor与payload
- **THEN** exact顺序为四startup、三vendor、两payload，SHA-1/SHA-256 object format均可

#### Scenario: resolver startup或identity failure
- **GIVEN** executable missing、root/identity drift或unsupported object format
- **WHEN** initialize/evaluate
- **THEN** typed inspection failure且无frozen writable plan/materialization

#### Scenario: resolver failure保留partial JSON evidence
- **GIVEN** common registry/theme/manifest/patch parse成功但Git startup失败
- **WHEN** `check --json`
- **THEN** stdout先flush two-space blocked governance partial JSON并以`patch-evaluator-unavailable`为error code，随后stderr category与status1
- **THEN** frozen source/store plan与materialization尚未开始

### Requirement: Layer precedence 与 store data 冲突可判定

系统 SHALL 按`src -> eligible overlays -> stores/<store>`构造artifact。Effective state precedence为：任一error=`invalid`；无error至少一warning=`review-required`；无finding=`ready`；clean retired=`null`。`invalid`压过intent/review。Text marker exact raw pair为`lp-patch:<id>:begin|end`各一次且begin在前：direct-src always required；replacement仅comment-capable text且reviewed vendor hash != reviewed payload hash时required。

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

Store layer只可覆盖`config/settings_data.json`、top-level `sections/*.json`、`locales/*.json`与`templates/**/*.json`；其它runtime code/conflict阻断。Store JSON可覆盖eligible patch中间bytes并成为final owner；patch row `materialized=true`只说明patch进入intermediate layer，不保证final owner仍overlay。

#### Scenario: store JSON覆盖source或eligible overlay
- **GIVEN** 三层提供允许的same JSON path
- **WHEN** compose
- **THEN** final bytes/owner来自stores，eligible patch row仍准确记录intermediate materialization

#### Scenario: review intent eligibility
- **GIVEN** selected/unselected/nonapplicable/invalid patch矩阵
- **WHEN** evaluate with/without intent
- **THEN** status/materialized/effect精确遵循上表

#### Scenario: store runtime code冲突
- **GIVEN** store覆盖Liquid/asset等不允许path
- **WHEN** compose
- **THEN** finding阻断materialization

### Requirement: Composition plan 与 JSON evidence 可复算

系统 SHALL 使用`theme-tree-sha256-v2`按path排序hash：algorithm header后逐file写`path NUL git-mode NUL sha256(bytes) LF`，拒绝duplicate/conflict/ancestor-file prefix和empty tree。Owners按runtime_path排序，exact fields为`runtime_path`,`layer`,`source_path`,`source_sha256`,`source_mode`,`runtime_sync_writable`,optional `blocked_reason`；review overlay owner为layer `overlays`、source `overlays/<path>`、writable=false、blocked reason `registered_overlay_requires_review`。Source/direct-src也不可runtime sync；store JSON/managed additive JSON按既有owner规则。

Evaluation JSON top-level field order为`schemaVersion`,`store`,`purpose`,`manifestSchemaVersion`,`manifestId`,`includeMode`,`registrySchemaVersion`,`themeIdentity`,`reviewIntent`,`selectedFiles`,`excludedFiles`,`scopeExcludedFiles`,`patches`,`findings`,`deliverable`,`materializedRootHashAlgorithm`,`materializedRootSha256`；schemaVersion exact1、manifest/registry schema version exact2。ThemeIdentity order为`name`,`author`,`version`,`sourcePath`,`sourceSha256`。`reviewIntent`和root hash不omit，absent/preflight为null；arrays non-null/canonical sorted，hash algorithm exact。Patch row order为`patchId`,`declaredState`,optional `placement`（v2实际存在）,`effectiveState`,`applicable`,`selected`,`materialized`,`reviewedVendorHashes`,`currentVendorHashes`,`reviewedPayloadHashes`,`currentPayloadHashes`,`findings`；effectiveState不omit；finding为`severity`,`code`,optional `path`,`message`；map keys sorted。Canonical evaluation为compact one-line+LF，outer check/dev JSON可two-space indent。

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

#### Scenario: non-adjacent ancestor collision
- **GIVEN** files `assets/a`,`assets/a-aux`,`assets/a/b`
- **WHEN** hash
- **THEN** prefix collision fail closed，无root hash

#### Scenario: check JSON success与plan无副作用
- **GIVEN** 合法composition
- **WHEN** `check --json`
- **THEN** two-space JSON+LF含deterministic evaluation且preflight deliverable=false/hash null
- **THEN** owners保持structured API，不序列化；不创建runtime/dist，不调用Shopify/Git write/remote

#### Scenario: intent two-view不可折叠
- **GIVEN** valid review intent
- **WHEN** 比较inspection和expected/success report
- **THEN** preflight全patch materialized=false/hash null，expected/success按eligible rows和hash更新且deliverable仍false

#### Scenario: 输入改变不影响immutable materialization
- **GIVEN** Inspect完成后source/overlay/store改变
- **WHEN** materialize
- **THEN** 使用frozen bytes/mode/owners；任何reread mutant失败

#### Scenario: common pre-report与control partial precedence
- **GIVEN** common evidence前失败、common后control失败，或preliminary/control同时失败
- **WHEN** `check --json`
- **THEN** 分别输出generalized zero、known-common blocked partial，或earlier preliminary zero report；均先stdout flush后stderr且无materialization

#### Scenario: identical inputs不受遍历顺序影响
- **GIVEN** 两项目具有相同path/mode/bytes但creation order不同
- **WHEN** plan/hash
- **THEN** evaluation ordering与materialized root SHA完全相同

### Requirement: Materialization 是受 containment 保护的 replacement transaction

系统 SHALL 让normal build只写project内store-scoped `.runtime/.../<store>`或`dist/.../<store>`，先完整sibling stage、复核hash，再按current capability/identity/NOREPLACE/proof-only recovery floor发布replacement并删除stale artifact。Review-only只允许`.runtime/.../<store>`且non-deliverable，绝不写dist；它同样使用replacement transaction，dev preserving不属于本requirement。

Output拒绝root/project root/input overlap/wrong store/symlink ancestor/outside path。RecoveryPaths只含identity-proven objects；mismatch仅context。Rollback uncertainty保留verified lock/recovery并阻止cleanup/retry；committed cleanup failure携带successful publication report。

#### Scenario: normal first/replacement build
- **GIVEN** valid ready plan及不存在或existing output
- **WHEN** build dist artifact
- **THEN** bytes/mode/hash等于plan，stale/unknown root被replacement删除且deliverable=true

#### Scenario: review-only local materialization
- **GIVEN** valid intent与review-required patch
- **WHEN** build到store-scoped runtime
- **THEN** current frozen eligible review bytes被发布、hash验证、deliverable=false且dist不存在

#### Scenario: precommit failure与rollback uncertainty
- **GIVEN** existing artifact及injected stage/publish/rollback failure
- **WHEN** transaction执行
- **THEN** proven rollback保留old artifact；unproven restoration保留proof-only recovery/lock且禁止retry/cleanup

#### Scenario: unsafe output零副作用
- **GIVEN** outside/input overlap/symlink/wrong-store output
- **WHEN** materialize
- **THEN** stage/lock前拒绝，input/existing output不变

### Requirement: 本 change 的证据层级保持本地

系统 SHALL 把成功声明限定为config、capability/identity、local read-only Git object DB、plan/evaluator、local artifact与hermetic tests。Review intent只批准local non-deliverable artifact，不是remote approval。不得从local Git calls、fake process或artifact推导Shopify、Git write/remote/network、deploy、readback、backfill、Connector、Publish或Live；kernel-linearizable namespace CAS、host crash/power-loss durability与所有uninsertable race亦保持Cannot Claim。

#### Scenario: local composition全部通过
- **GIVEN** Rust、Python、mutation及optional differential gates通过
- **WHEN** 报告结果
- **THEN** 可声明local patch evaluation/artifact contract已验证
- **THEN** Shopify、Git write/remote/network、deploy/readback/backfill/Connector/Publish/Live及crash durability标`Cannot Claim`
