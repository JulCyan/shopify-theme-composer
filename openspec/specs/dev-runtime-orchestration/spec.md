# dev-runtime-orchestration Specification

## Purpose
定义 Shopify Theme Composer 如何消费 MODIFIED `theme-composition` 的 immutable inspection/plan/owners，在不新增 orchestration state machine 的前提下准备本地 dev runtime、编排 Development theme、持续收敛受管文件并监督 direct child。

## Requirements

### Requirement: dev CLI 参数、platform gate 与早期错误顺序

系统 SHALL 通过唯一 `shopify-theme-composer dev` 接收且只接收下表的nonlegacy flags；不得暴露`--slot`、alias、v1 migration或lease入口。Repeated scalar last-wins；标准parser在first positional停止并忽略该位置及后续tokens。

| Flag | Type/default | Contract/gate |
|---|---|---|
| `--root` | string `.` | project root，后续absolute |
| `--store` | string empty | semantic required |
| `--out` | string empty | empty=`<root>/<runtimePath>/<store>`；必须strict descendant |
| `--environment` | string empty | empty=`dev-<store>`；unique mode禁止explicit value但在materialization后检查 |
| `--theme` | string empty | optional；与worktree-dev在Prepare早期冲突 |
| `--port` | int `0` | normal 0→9292；nonzero 1..65535；unique explicit还须当前IPv4-loopback可bind |
| `--live-reload` | string `hot-reload` | trim后`hot-reload|full-page|off`；empty→default |
| `--worktree-dev` | bool false | unique Development context/state |
| `--watch` | bool true | 只影响live watcher，不进入Plan JSON |
| `--watch-interval` | duration `500ms` | syntactic <=0由watch normalize为500ms |
| `--watch-debounce` | duration `300ms` | syntactic <=0由watch normalize为300ms |
| `--dry-run` | bool false | remote-dry，不是filesystem-pure |
| `--json` | bool false | requires dry-run |
| `--overlay-review-intent` | string empty | nonempty requires dry-run；功能由MODIFIED composition提供 |

Public flag parse/type/help错误最先返回。其后`cfg(not(unix))` MUST 立即以categorized unsupported-platform status 1 fail closed，早于registry、Git、theme/runtime read、TOML/worktree/runtime artifact及Shopify。Unix semantic precedence依次为missing store→JSON guard→nonempty intent/dry-run guard→live-reload；随后registry/runtime gates、worktree/theme conflict、composition、worktree/environment conflict、port、TOML。Whitespace-only intent通过CLI nonempty guard后由composition在任何manifest evaluator/materialization/TOML/Shopify前拒绝。

#### Scenario: parse与semantic precedence
- **GIVEN** invalid port type且缺store，或依次叠加missing store/JSON/intent/live conflicts
- **WHEN** parse dev
- **THEN** parse error先于missing store；随后missing store→JSON→intent→live-reload，且零product side effect

#### Scenario: duplicate与positional semantics
- **GIVEN** duplicated store及leading/trailing positional
- **WHEN** parse
- **THEN** duplicated scalar使用last value；leading positional使后续store被忽略，valid flags后的positional与unknown-looking token被忽略

#### Scenario: worktree conflict phase
- **GIVEN** worktree分别与theme或explicit environment组合
- **WHEN** Prepare
- **THEN** theme conflict在materialization前拒绝；environment conflict在materialization后、state/TOML/Shopify前拒绝

#### Scenario: non-Unix earliest gate
- **GIVEN** public flags语法可解析且target non-Unix
- **WHEN** dev返回unsupported
- **THEN** registry/Git/theme/runtime/TOML/worktree/Shopify调用与mutation count全为0

### Requirement: dry-run Plan JSON 与 artifact matrix

`--dry-run --json` MUST exact two-space indent、one final LF、stdout仅Plan；failure不得输出partial Plan。Top-level field order/type/omit如下，internal `RuntimeOwners`与context path永不序列化；Plan不得包含`theme_name|slot|lease_path|legacy_slot`。

| # | Field | Type/omit |
|---:|---|---|
| 1–4 | `store`,`shopify_store`,`runtime_root`,`environment` | string always |
| 5 | `theme` | string omit empty |
| 6–9 | `port` int, `host` string exact `127.0.0.1`, `live_reload` string, `toml_path` string | always |
| 10 | `development_theme_command` | string array omit empty |
| 11 | `command` | string array always |
| 12–16 | `remote_write`,`overlays` bool；`overlay_status` exact `ready|review-only|blocked`；`deliverable` bool；`materialized_root_sha256` string | always |
| 17 | `overlay_evaluation` | object always；exact composition report shape |
| 18–19 | `worktree_dev`,`admin_json_protected` | bool always；后者dev false |
| 20–21 | `development_context`,`worktree_identity` | string omit empty |
| 22–24 | `theme_role` string；`theme_editor_sync`,`runtime_json_sync` bool | always；role development，两个bool true |
| 25 | `runtime_hydration_required` | bool always |
| 26 | `runtime_hydration_command` | string array omit empty |
| 27 | `runtime_hydration_remote_read` | bool always |

`overlay_evaluation`按MODIFIED composition exact camelCase order：`schemaVersion,store,purpose,manifestSchemaVersion,manifestId,includeMode,registrySchemaVersion,themeIdentity,reviewIntent,selectedFiles,excludedFiles,scopeExcludedFiles,patches,findings,deliverable,materializedRootHashAlgorithm,materializedRootSha256`；patch/finding/null/omit/map/array规则完全沿用composition，不得转成snake case。Hash exact `theme-tree-sha256-v2`；missing runtime报告managed virtual hash，existing runtime报告包含safe unmanaged files的full merged hash。

Exact fixtures按bytes加载，仅可替换TempDir root：

- `tests/fixtures/dev_contract/plan_missing_runtime.json`
- `tests/fixtures/dev_contract/plan_existing_runtime.json`
- `tests/fixtures/dev_contract/plan_unique_worktree.json`
- `tests/fixtures/dev_contract/dry_run_missing.txt`

Dry-run artifact matrix：

| Case | Git/Shopify | Runtime | TOML | State |
|---|---|---|---|---|
| missing normal | governance local Git；0 Shopify | absent；expected hash | upsert | absent |
| existing normal | governance local Git；0 Shopify | preserving write，unmanaged retained，full hash | upsert | absent |
| missing unique | governance local Git；0 Shopify | absent；expected hash | unique env upsert | v2 state write |

Review-intent consumer matrix（composition status/report是唯一authority）：

| Case | Status/report | Runtime/local effect | Remote effect |
|---|---|---|---|
| missing runtime + valid intent + dry-run | `review-only`、deliverable=false、managed expected hash nonempty；selected eligible patch materialized=true | runtime absent；TOML upsert；hydration required=true/remote-read=false | 0 Shopify；不进入hydration/list/push/dev/watch |
| existing runtime + valid intent + dry-run | `review-only`、deliverable=false、full merged hash | preserving publish managed review bytes，保留unmanaged；TOML upsert | 0 Shopify；不进入watch |
| applicable review-required，无intent | composition blocked | old runtime不变；Prepare在TOML前失败 | 0 Shopify |
| intent但无applicable review-required target | categorized ordinary error | 无materialization/TOML | 0 Shopify |
| nonapplicable review-required，无intent | ready unless其它finding blocks | source artifact可继续 | 按普通dry-run仍0 Shopify |
| applicable unselected review-required + valid intent | review-only；patch materialized=false | source bytes保留 | 0 Shopify |
| any invalid，含nonapplicable invalid | blocked；intent不能bypass | 无materialization/TOML | 0 Shopify |

所有review-only row MUST NOT产生`dist`、deploy/readback/backfill artifact或remote approval claim。Missing row hash只覆盖managed virtual artifact；existing row含unmanaged时full merged hash可不同。Owners仍只描述managed inventory。

`--watch`与timing flags不进入Plan，`runtime_json_sync=true`即使watch false。Human dry-run exact line order为plan→optional hydration→optional development command→command，bytes由tracked text fixture冻结。

#### Scenario: 三个exact Plan fixtures
- **GIVEN** 三行neutral setup
- **WHEN** dry-run JSON
- **THEN** output逐byte等于对应fixture，0 Shopify，且artifact严格遵循matrix

#### Scenario: no partial Plan
- **GIVEN** registry/composition/worktree/TOML任一失败
- **WHEN** requested JSON
- **THEN** stdout无partial Plan并返回categorized status 1

#### Scenario: review intent missing/existing exact rows
- **GIVEN** valid applicable review-required patch、intent与dry-run，runtime分别missing或existing+unmanaged
- **WHEN** dev消费composition expected/success report
- **THEN** 两行status/hash/runtime/TOML/owner/materialized结果精确遵循consumer matrix，且Shopify family调用为0

#### Scenario: review matrix不能被dev改写
- **GIVEN** no-intent blocked、no-target intent、nonapplicable、unselected applicable或invalid finding
- **WHEN** dev消费composition status
- **THEN** dev不伪造eligibility/hash/owners，也不让intent bypass invalid或启动remote family

### Requirement: missing-runtime hydration、two Prepare 与 late suffix

系统 SHALL 使用 hydration argv exact `theme pull --store <shopify-store> --path <absolute-runtime-root> --no-color`。Initial `Lstat` 仅以 not-exist 判 required；existing directory 跳过，file/symlink 拒绝。

| Missing-live phase | Required action |
|---:|---|
| 1 | initial hydration plan 冻结 required/command/remote-read |
| 2 | independent preliminary `Prepare(DryRun=true)` 完整重读/evaluate；missing runtime 不 materialize 但可写 TOML/state |
| 3 | 丢弃 preliminary Plan，flush hydration declaration |
| 4 | 沿已验证 project capability 逐级检查/创建缺失目录，以 mode `0755` exclusive 创建 exact 空 runtime root，并冻结其 real-directory identity；既存/raced final path、symlink、非目录或 unsafe ancestor 必须在 Shopify 前 fail closed |
| 5 | child start 前重验同一 root identity，执行 pull |
| 6 | status 0 后重验 root 仍为同一 real directory，且其递归 tree 至少包含一个 regular file；missing、empty、file、symlink 或 replaced identity 均失败 |
| 7 | independent final `Prepare(DryRun=false)` 重新读取 registry/source/governance并 wins/fails，preserving publish |
| 8 | 仅把 initial hydration required/command/remote-read 覆盖到 final Plan |

Source/registry 在两个 Prepare 间改变时 final re-read 必须观察 later state；不得复用 preliminary Plan。目录创建、pull nonzero/start failure 与 status-0 invalid/no-op root 都保留已创建或 partial tree 和真实 status；不自动 cleanup/rollback hydration artifacts。TOML final symlink 在 phase 2 任何目录/remote effect 前失败。Contained wrong-suffix 保持 TOML→hydration declaration→empty-root creation→pull→retained tree→final materialization suffix reject→0 dev。

#### Scenario: final evaluation wins
- **GIVEN** fake pull 在两个 Prepare 间修改 managed source 或 registry
- **WHEN** final Prepare
- **THEN** final runtime/report 使用 later state，preliminary Plan reuse mutant 失败，而三 hydration fields 仍来自 initial plan

#### Scenario: pull receives exact empty root
- **GIVEN** initial runtime root 及其部分安全 ancestors 缺失
- **WHEN** Composer flush hydration declaration 并准备执行 pull
- **THEN** Shopify child 观察到 exact runtime root 已是 mode `0755` 的空 real directory，且 argv 保持冻结值

#### Scenario: creation race precedes remote
- **GIVEN** final runtime path 在 initial plan 后被并发创建、替换为 symlink/非目录或 ancestor 变得不安全
- **WHEN** Composer 尝试 capability-relative 创建并证明 root
- **THEN** 以 categorized status 1 fail closed，pull/list/push/dev count 全 0，现场保留供人工处理

#### Scenario: status0 runtime gate
- **GIVEN** pull status 0 但 runtime missing/empty/file/symlink、identity 被替换或递归 tree 没有 regular file
- **WHEN** post-child gate
- **THEN** retained local path、0 dev、status 1 与 manual cleanup category

#### Scenario: late wrong suffix
- **GIVEN** contained out 末级不等于 alpha-store 且 initial missing
- **WHEN** live dev
- **THEN** TOML、empty-root creation 和一次 pull 先发生，tree retained，suffix error 后 0 dev

#### Scenario: TOML symlink precedes remote
- **GIVEN** final `shopify.theme.toml` 是 symlink
- **WHEN** preliminary Prepare
- **THEN** startup artifact unsafe，runtime root 未创建且 pull/list/push/dev count 全 0

### Requirement: preserving runtime、owners、TOML 与 recovery floor

系统 MUST 复用current Rust capability/identity transaction floor并遵循以下managed classification：

| Existing path | Current plan | Outcome |
|---|---:|---|
| absent | yes | managed add，plan bytes/mode publish |
| present bytes+normalized Git executable class equal | yes | unchanged；不rewrite，identity/physical special bits保持 |
| present bytes或Git class不同 | yes | atomic managed replacement，plan wins |
| present | no | safe unmanaged preserved exact bytes/normalized mode |
| formerly managed但current无owner | no | indistinguishable unmanaged，不stale-delete |
| symlink/nonregular/unsafe/disallowed/identity drift | either | fail closed before commit |

Owners按runtime_path排序并只描述current managed inventory；无sidecar/Plan owners。Managed mode为100644→0644、100755→0755 when written；equal file不normalize 0600/0700/setuid/setgid/sticky。Safe unmanaged进入merged tree；directories不hash。Sealed managed stage后merge、再scan/hash，success root hash覆盖full runtime。

Publication/recovery：

| Boundary | Floor/result |
|---|---|
| validate/setup | project/output capability-relative traversal；pre/open/current/post identity；exclusive 0600 lock、0700 stage/recovery |
| absent destination | NOREPLACE，new occupant不得overwritten |
| replacement capture | record/verify actual moved identity before cleanup/restoration |
| publish/readback | per-path gates；reverse rollback；full merged bytes/mode/hash与root/top-level identities验证 |
| recovery inventory | only identity-proven objects actionable；mismatch/uninspectable仅non-removable context |
| proven rollback | ordinary error；old state restored |
| rollback uncertainty | typed fatal；停止cleanup/retry并保留verified lock/recovery/context |
| committed cleanup failure | `PublishedCleanupError` warning携successful report；publication installed |
| failed pre-rename mkdir | residual empty directories MAY remain |

TOML exact adapter：

| Contract | Exact value |
|---|---|
| new header | `# Local Shopify CLI environments generated by shopify-theme-composer.` then `# This file is intentionally ignored by git.` then blank line |
| block | `[environments.<sanitized>]` then `store`,optional `theme`,`port`,`host`,`live-reload`,`nodelete=true`，one final LF |
| boundary | first latertrimmed real TOML table header `[x]`或`[[x]]` of any kind ends target block；preserve unrelated content |
| mode | new requested 0644；existing mode preserved |
| final symlink | reject before any remote |
| writer | sibling temp/write/sync/rename adapter；不是新recovery state machine |

Exact TOML fixture为`tests/fixtures/dev_contract/shopify_theme_new.toml`。

#### Scenario: preserving full merged runtime
- **GIVEN** managed changed/equal、safe unmanaged与former-managed paths
- **WHEN** publish
- **THEN** 分类结果、identity/mode、sorted owners及full merged hash精确符合表格

#### Scenario: destination/ancestor race
- **GIVEN** check后ancestor或absent/replacement destination被交换/占用
- **WHEN** mutation
- **THEN** capability/NOREPLACE gate阻止external overwrite，recovery只列identity-proven objects

#### Scenario: rollback uncertainty与cleanup warning
- **GIVEN** rollback proof丢失或commit后cleanup失败
- **WHEN** adapter返回
- **THEN** 前者fatal并保留lock/recovery；后者warning且successful report继续

#### Scenario: TOML exact fixture/table boundary
- **GIVEN** missing TOML或existing target后紧跟另一种table
- **WHEN** upsert
- **THEN** new bytes等于fixture；existing只替换target block并保留其它table/mode

### Requirement: Shopify process argv、cwd、env 与 stdio

系统 SHALL 只使用structured `std::process::Command`，无shell、PTY、process group/session/pre-exec。四类argv exact：

1. `theme pull --store <shopify-store> --path <absolute-runtime-root> --no-color`
2. `theme dev --environment <environment> [--theme <explicit-theme>] --path <absolute-runtime-root> --nodelete --theme-editor-sync --port <port> --live-reload <mode> --no-color`
3. `theme list --store <shopify-store> --json --no-color`
4. `theme push --environment <environment> --path <absolute-runtime-root> --development --development-context <context> --nodelete --json --no-color`

List SHALL request the complete theme collection without `--role` or `--name`; after child status success, the typed Development parser SHALL select only exact context name、role `development`、nonempty decimal ID且恰一 match。成功摘要和 retained-state recovery guidance SHALL 同样输出 exact `shopify theme list --store <shopify-store> --json --no-color`，不得建议已移除的 server-side filters。Unique allocation把`--theme <id>`追加到dev argv末尾。Cwd均selected project root；parent env inherited，仅下列keys last-wins override且不`env_clear`：INFO=`n:shopify-theme-composer|v:<CARGO_PKG_VERSION>|p:none|m:none`；hydration IDS=`s:shopify-theme-composer|r:dev-runtime-hydration`；其它family IDS=`s:shopify-theme-composer|r:dev-hot-reload`。Version为compiled package version，`i` omitted。

Pull/dev inherit stdin/stdout/stderr；list/push inherit stdin/stderr且capture stdout，即使nonzero仍保留captured output。Declarations先flush。Missing executable只在对应family execution point出现。List 的真实 nonzero status 仍为失败；系统 MUST NOT 通过匹配 Shopify CLI stderr、忽略 status 或版本分支把错误转换为空集合。

#### Scenario: four process families
- **GIVEN** fake executable
- **WHEN** 各family执行
- **THEN** exact argv/cwd/env/stdio与capture/inherit semantics成立，无shell/PTY/group，list argv不含role/name filters

#### Scenario: zero Development collection bootstrap
- **GIVEN** Shopify完整theme collection调用status0，rows只包含non-Development roles且没有exact context
- **WHEN** worktree Development lookup解析该collection
- **THEN** 非匹配rows被忽略，系统恰执行一次Development push再启动dev，且不执行delete或Publish

#### Scenario: lifecycle guidance mirrors the executable list contract
- **GIVEN** Development theme lookup成功，或lookup/bootstrap失败后保留本地状态
- **WHEN** 系统输出成功摘要或人工恢复提示
- **THEN** list命令为exact完整collection argv，包含`--json --no-color`且不含`--role`/`--name`

#### Scenario: list nonzero remains terminal
- **GIVEN** 无过滤完整theme collection调用因network、auth或其它真实错误返回nonzero
- **WHEN** worktree Development lookup处理child结果
- **THEN** 系统保留已产生的本地证据并返回categorized failure，push/dev count均为0

#### Scenario: missing executable execution point
- **GIVEN** existing runtime local Prepare成功但无Shopify executable
- **WHEN** family开始
- **THEN** prior local artifacts/declarations保留，在该execution point返回status1

### Requirement: Development parser permissive first-value contract

List/push parser SHALL 各执行一次typed deserialize且不EOF/end check；first value unknown fields与complete trailing second value accepted。Lookup必须先status success，再要求exact context name、role `development`、nonempty decimal ID且恰一match；duplicate拒绝。Lookup first value top-level `null`为no match；array `null` row与nonmatching row的`name:null`/`role:null`按zero-value selection语义忽略，后续exact valid row仍可获胜；matching row的`id:null`仍malformed。Bootstrap先parse/prove role与decimal ID，即使child nonzero仍可接受allocation；top-level/theme/id/role `null`均不得形成allocation。ID number/string canonical decimal；malformed/missing/nondevelopment拒绝。除上述lookup null/default边界外，错误类型不得宽松转换。禁止`deny_unknown_fields`、EOF check或generic nonzero-first helper。

#### Scenario: permissive lookup/bootstrap
- **GIVEN** first array/object有unknown fields和trailing second JSON
- **WHEN** lookup status0或bootstrap nonzero但allocation valid
- **THEN** 分别reuse/accept exact allocation并继续

#### Scenario: duplicate/malformed rejection
- **GIVEN** duplicate lookup或invalid role/id
- **WHEN** parse
- **THEN** categorized failure且不dev

#### Scenario: lookup null/default no-match boundary
- **GIVEN** status0 list first value为top-level `null`，或array含`null` row、nonmatching `name:null`/`role:null` row与一个后续exact valid row
- **WHEN** lookup执行single typed first-value deserialize
- **THEN** top-level `null`与仅含null/default nonmatch的array返回no match；nullable nonmatch被忽略且后续exact valid ID获胜

#### Scenario: matching与bootstrap null保持invalid
- **GIVEN** matching lookup row为`id:null`，或bootstrap first value/theme/id/role任一必要边界为`null`
- **WHEN** 对应parser执行single typed first-value deserialize
- **THEN** 返回对应categorized parser failure，不产生lookup match或bootstrap allocation

### Requirement: unique worktree v2 state、port 与 manual lifecycle

系统 SHALL 只使用state path exact `<root>/.runtime/shopify/worktree-dev.json`与bytes fixture `tests/fixtures/dev_contract/worktree_v2.json`。JSON field order为`version,id,development_context`,optional `ports`，two-space+LF；unknown fields accepted，trailing JSON rejected。Version exact2；id exact32 lowercase hex；identity/env/context prefixes分别first16/first12/first6。Context exact `Development (<first6>-<safe-first-host-label>)`，safe Unicode letter/number/mark/hyphen，fallback unknown，≤50 Unicode runes。

New state在port selection前先atomic-write identity/context，port选定后二次write；existing state一次update write。Explicit unavailable或auto exhausted可保留valid no-ports state。Worktree state使用独立exact writer contract：new或existing destination成功atomic replace后的final mode均 MUST exact `0644`，parent directory requested `0755`；same-directory temp在rename前write all bytes、chmod `0644`、sync、close，pre-rename failure只清理identity-proven temp。Writer不保留existing `0600` mode，不fsync parent directory，也不声称host-crash/power-loss durability。State path仍复用current safe single-file capability/identity boundary；state symlink/unsafe required startup artifact在任何remote前fatal。

Base port precedencebuilt-in9296→positive registry default→positive store override。Explicit nonzero范围1..65535并point-in-time TCP4 bind `127.0.0.1`；auto window=`min(256,65535-base+1)`，cached port仅在window内复用，否则从`base + first8hex % window`开始circular probe首个available。

Live顺序为target declaration flush→list exact context→optional push→append exact ID→dev。State保留，无legacy discovery/migration，无automatic delete；输出exact manual actions `shopify theme list --store <store> --role development --json`与`shopify theme delete --store <store> --theme <exact-id>`。

#### Scenario: literal state与write order
- **GIVEN** deterministic synthetic id/context/port
- **WHEN** create state
- **THEN** first write先于port probe，second记录port且final bytes等于fixture
- **THEN** new与existing destination成功后mode均exact `0644`，parent requested `0755`

#### Scenario: port failure retains state
- **GIVEN** explicit unavailable或window exhausted
- **WHEN** select
- **THEN** valid identity/context state可保留且ports omitted，0 remote

#### Scenario: lookup push dev lifecycle
- **GIVEN** exact context existing或absent
- **WHEN** unique live
- **THEN** 分别list→dev或list→push→dev，ID appended，state retained，zero automatic delete

### Requirement: watch metadata signature、runtime capture、JSON decisions 与 fatality

Watcher MUST 遵循下列machine schemas/order/omit，并保持metadata signature与capability-safe runtime capture彼此独立：

| Type | Exact fields |
|---|---|
| `RuntimeJSONFile` | `path,sha256`；raw bytes internal |
| `Change` | `kind,path`,optional `before_sha256,after` |
| `Decision` | `status,runtime_path`,optional `source_path,source_sha256`,`change_kind,reason`,optional `owner` |
| `MaterializedOwner` | `runtime_path,layer,source_path,source_sha256,source_mode,runtime_sync_writable`,optional `blocked_reason` |
| `WatchEvent` | `type`,optional `message,runtime_root,rebuilds(nonzero),runtime_path,source_path,change_kind,reason` |

Enums exact：change `create|modify|delete`；decision `applied|no-op|blocked`；event `start|rebuild|warning|error|stop|runtime-json-applied|runtime-json-noop|runtime-json-blocked`。General events lossy/nonblocking；runtime decisions consumer-waiting。

Input signature exact扫描configured source root→selected store layer root→global overlays root；每root lexical WalkDir，每个nondirectory写`<scan-root>/<relative>|<size>|<mtime-unix-nanoseconds>\n`。不含directory/content/mode/inode/hash；same-size+same-mtime bytes与mode-only edit MAY missed，symlink由later composition处理。Runtime capture另递归拒绝symlink/nonregular，capture allowed roots下lowercase JSON exact bytes/raw SHA并忽略regular nonJSON；initial capture使用capability pre/open/read/post identity，unsafe则0 child；after-ready unsafe发recoverable error、保持snapshot/owners并skip tick。

Per tick order：

1. capability capture runtime；error则emit/skip tick；
2. diff sorted path并在成功capture后advance snapshot；
3. apply decisions sorted，consumer-wait；
4. updateblocked paths/working owners；
5. recompute metadata signature；error则emit/skip rebuild；
6. changed则pending、blocked recheck requested、deadline重置到latest tick+debounce；
7. due时sorted recheck unresolved blocks并suppress rebuild；
8. preserving rebuild，分类rebuild/warning/error/fatal。

Decision matrix：

| Owner/class | Create/modify | Delete |
|---|---|---|
| writable，current source bytes=owner SHA | strict/generated-header JSON；bytes equal `no-op/bytes_equal`；semantic equal `no-op/json_semantic_equal`；否则capability atomic replace `applied/source_updated` | matching source remove `applied/source_deleted`；absent `no-op/source_already_absent` |
| nonwritable/governed | equality仍no-op；change `blocked/<blocked_reason|owner_not_writable>` | absent no-op；否则blocked |
| owner但source bytes drift | semantic equal可no-op；否则 `blocked/source_changed_since_materialization` | same blocked |
| no owner，accepted store JSON，target absent | NOREPLACE create，synthesize writable owner，`applied/source_created` | `no-op/ownerless_runtime_removed` |
| no owner，accepted store JSON，target existing | equal no-op/adopt actual SHA；conflict blocked source_changed | ownerless removed no-op |
| no owner，app-owned preserve | `no-op/app_owned_runtime_preserved`，不block rebuild | ownerless removed no-op |
| no owner，other | `blocked/owner_not_found` | ownerless removed no-op |

Other exact reasons：`runtime_path_invalid|owner_path_mismatch|owner_source_path_invalid|change_kind_invalid|runtime_change_invalid|runtime_json_invalid|project_root_invalid|owner_source_path_unsafe|source_read_failed|source_write_failed|source_delete_failed`。Generated header只接受recognized leading block comment并保留其后JSON bytes；semantic equality忽略allowed header/format/key order/equivalent number但拒绝invalid/duplicate JSON。Owner drift只比较source byte SHA，`source_mode`不作gate。

Source ancestor unsafe→`blocked/owner_source_path_unsafe`；final leaf/bytes race在可分类时→`blocked/source_changed_since_materialization`，adapter failure用existing write/delete reason；capability traversal/NOREPLACE确保zero external/replacement mutation，child继续。Blocked bytes留在runtime；snapshot只在successful capture后advance；last-good只描述publication/owner authority。Applied/no-op owner changes在later recoverable rebuild failure后仍保留；failed build result不install。

Successful rebuild已经commit后若runtime snapshot refresh失败，new runtime/owners保持installed，emit recoverable error并保留previous snapshot；不得把该post-commit capture error误报为publication rollback。

Live watch始终以absent review intent重新消费composition；遇到review-required rebuild只进入ordinary recoverable blocked/error与last-good retry，MUST NOT隐式生成intent、review-only payload或remote approval。

Fatality exhaustive：

| Condition | Result |
|---|---|
| required startup artifact unsafe | readiness前fail，0 child |
| after-ready capture error | lossy error，skip tick，child continues |
| source signature read error | error，no rebuild tick，child continues |
| source ancestor/leaf race | blocked/error decision，child continues |
| ordinary composition/preserving error，old state proven | pending retry，child continues |
| `PublishedCleanupError` | warning，install success，child continues |
| rollback uncertainty/unproven restoration | fatal，retain proof-only recovery+lock，no retry |
| explicit fatal/unexpected watcher return | fatal supervisor path |

#### Scenario: metadata signature fidelity
- **GIVEN** same-size/same-mtime bytes edit或mode-only edit
- **WHEN** compute signature
- **THEN** signature MAY unchanged；content/mode/identity-hash mutant必须失败exact stream test

#### Scenario: runtime capture race after readiness
- **GIVEN** ancestor/leaf swap duringcapture
- **WHEN** identity gate fails
- **THEN** error、previous snapshot/owners retained、skip tick、external bytes不进入decision、child continues

#### Scenario: source race局部blocked
- **GIVEN** source parent/leaf在SHA check后交换
- **WHEN** apply
- **THEN** exact existing blocked/error reason、zero external/replacement write/delete、child continues

#### Scenario: fatality boundary
- **GIVEN** ordinary rebuild、cleanup warning、rollback uncertainty
- **WHEN** watcher分类
- **THEN** 前两者continue并分别retry/install；只有rollback uncertainty fatal

### Requirement: direct-child supervisor、signals 与 platform boundary

Supervisor SHALL 仅在watch readiness和Development allocation后注册signal。它只管理direct child，不建group/session/descendant ownership；one-slot signal可coalesce，repeated signal不加速约5秒deadline；simultaneous signal/watcher/child无priority contract。

| Selected source | Action/direct child | Return |
|---|---|---|
| parent SIGINT/SIGTERM | cancel；send same signal；约5秒后kill attempt；mandatory sole wait/reap | child Wait result；不join watcher |
| fatal/unexpected watcher | cancel；send TERM；same wait/kill/reap | join categorized watcher+child |
| ordinary child exit | cancel；Wait goroutine已reap | exact child result；不join watcher |
| child start failure | cancel；无Wait goroutine | start error；不join watcher |

Direct signal-send与kill errors全部忽略（含non-`ESRCH`），但绝不能early return，必须wait/reap。Child positive exit preserved；signal/no numeric/internal fallback1。Non-Unix gate属于R1，不能推迟到project work后。

#### Scenario: ignored signal/kill error仍reap
- **GIVEN** ESRCH、non-ESRCH send error或kill error注入
- **WHEN** selected supervisor path
- **THEN** error ignored但sole child result mandatory wait/reap，early-return mutant留下unreaped child并失败

#### Scenario: fatal watcher TERM与join
- **GIVEN** fatal watcher且child running
- **WHEN** supervisor
- **THEN** direct child收TERM、约5秒后kill/reap，返回joined categories

#### Scenario: ordinary return nonjoin/direct-only
- **GIVEN** child exit/start failure
- **WHEN** return
- **THEN** cancellation requested但不join watcher，不signal process group/descendants

### Requirement: stdout、stderr、exit 与 evidence boundary

系统 MUST 按下表保持stdout/stderr/exit与evidence boundary：

| Phase/outcome | stdout | stderr/category | Exit/effect/evidence |
|---|---|---|---|
| early validation | empty | typed flag/platform/product | 1，zero project/remote effect |
| dry JSON | exact fixture JSON only | empty | 0；matrix local effects；0 Shopify |
| dry human | plan→optional hydration/development→command | empty | 0；commands仅plan |
| live hydration | declaration flush后pull stdout inherited | pull stderr+cleanup context | positive child code else1；partial tree retained；declared remote read only |
| live Prepare | plan→target flush | none yet | local runtime/TOML written；remote-write intent/publish=false only |
| list/push | allocation/manual lines；captured stdout不forward | child stderr/parser category | state retained；read/write declaration非readback |
| recoverable watch | no stdout | watch error | child continues；failed build未install |
| cleanup warning | no stdout | watch warning | success installed，child continues |
| runtime decision | no stdout | exact event fields | onlyapplied可mutate explicit local source |
| child exit/signal | inherited streams | returned error text if nonzero | exact positive child code else1 |
| fatal watcher | no new stdout | joined categories | terminate/reap；remote state unknown |
| missing executable | prior declarations remain | execution-point not-found | 1；zero call for missing executable |

Human OS wording/punctuation只需categorical；Plan JSON、argv/cwd/env/stdio、machine tokens、declaration key/order/flush与exit selection exact。Local publication、remote_write=true或fake call不得称remote success/readback/Publish/Live。

#### Scenario: direct child exit与stream separation
- **GIVEN** child写stdout/stderr并exit23
- **WHEN** wait
- **THEN** streams分离且main exit23

#### Scenario: recoverable与fatal output
- **GIVEN** watch recoverable error或fatal return
- **WHEN** render
- **THEN** recoverable仅stderr event且child continues；fatal joins category并terminate/reap

### Requirement: hermetic verification、mutation coverage 与 Cannot Claim

实现验证 SHALL 使用tracked exact fixtures、Rust focused/full tests、Python stdlib black-box与optional caller-provided oracle differential。Fixture仅包含`alpha-store`、`example.myshopify.com`、synthetic IDs和`<ROOT>`；tests逐byte比较，不canonicalize alias/semantic JSON。Differential unset explicit skip，invalid executable fail，normalization只替换TempDir root。

Mutation suite MUST覆盖11 requirements、MODIFIED composition prerequisite、two-Prepare reuse、legacy field reintroduction、TOML symlink/table swallowing、preserving ancestor/destination/recovery/rollback-lock、metadata signature strengthening、runtime/source races、source_mode gate、readiness、fatality、signal/kill error reap、process-group/all-path-join。Teardown证明fake children reaped，unexpected Shopify/delete/network/remote action count zero；unsupported cfg证明在registry/Git/mutation前失败。

真实Shopify/auth/network/theme、interactive PTY/browser、CLI compatibility、Git write/remote、descendants、crash/power-loss、uninsertable race、deploy/readback/backfill/Connector/Publish/Live保持`Cannot Claim`；ignored audits不作为release/runtime input。

#### Scenario: fake-only gates
- **GIVEN** local suites/fixtures/mutants通过
- **WHEN** 交付report
- **THEN** 可声明local contract verified，并列出所有remote/platform/durability Cannot Claim

#### Scenario: teardown无外部副作用
- **GIVEN** 任一success/failure test
- **WHEN** teardown
- **THEN** direct fake children已reap，unexpected Shopify/delete/network/remote counts为0
