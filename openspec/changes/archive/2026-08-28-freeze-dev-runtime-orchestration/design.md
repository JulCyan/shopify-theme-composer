## Context

本 change 以 frozen source baseline `6fae358a6dcecb51dbc77ae775e2bf3fa665b850` 为 provenance，并综合以下只读审计：JIT `f23fd585adf1ee9e3d86ea376aa8e1c1fb7aa1bfd53ccdfd1d1f5b6ce4177643`、contract A `99da8aca2b15bcead093210b66e79fd448bc8bdf49f90136723be194c27affbc`、contract B `6061117698efbb0f51d328a252b26373a0679a4e3b5a6ca6acbfe2bc58c279f8`、Audit C `0f0fab3ba81e2614043aba04cc7c355c2018eb47e0a19490f411229c6c8c6c70`。这些 ignored 材料只解释 provenance；所有运行时合同均已内联到 tracked specs/fixtures，archive 后不得依赖 `.superpowers/sdd`。

Audit C 已确认 source/tests/oracle 一致，并要求 current `theme-composition` 的八个 requirements 先或同 change 原生 MODIFIED。Current spec 在 sync/archive 前仍只代表已实现行为，本 change 不直接编辑它。

Task 7 watch closure只追加必要JIT locator；所有文件均来自同一baseline：

| Relative source locator | SHA-256 |
|---|---|
| `internal/devworkflow/devworkflow.go` | `d701909072cc5da452af6ffa3a08cb2de893967b79c406cfa01d995185e00e26` |
| `internal/devworkflow/devworkflow_test.go` | `939640f95a2b2a478646d8502b96c977387dc972ab603366cfd519e5825f2873` |
| `internal/devsync/devsync.go` | `e986b0ef9a6718a8fd48e9ab8ca06e52e9d92af95f9f248e1d5ad4689539b651` |
| `internal/devsync/devsync_test.go` | `c337d88e928a107b240be98c5a6ef1da43e719f1fd713d22891b91fa314006e8` |

Source与直接tests确认同一顺序：successful capture后才advance snapshot；decision先更新blocked set与working owner；source signature变化触发按path排序的blocked recheck；未解决block抑制rebuild；ordinary build error保留pending并重试；`PublishedCleanupError`安装已发布owners并warning；只有`RollbackFailedError`停止watcher。Rust实现已存在但tasks 7.5/7.6状态遗漏；focused重新验证为watch unit 32/32与lifecycle integration 12/12。Mutant映射覆盖metadata-only signature、capture-before-ready、failed candidate不install、owner gate只比较byte SHA而非`source_mode`、ordinary error不fatal以及rollback uncertainty不retry，未新增reason或state machine。

## Goals / Non-Goals

**Goals:**

- 在同一个 Cargo package 内先实现 composition patch/review prerequisite，再实现 dev consumer。
- 保持 synchronous straight-line phase、immutable data structs、现有 decision/event enums 与 typed transaction errors；不新增 orchestration state machine。
- 复用 current Rust capability-relative traversal、identity gate、NOREPLACE、proof-only recovery 与 rollback-lock floor。
- 让局部危险动作进入 `blocked/error` 后尽量继续 direct child；只在 exhaustive fatality contract 指定的情形停止。
- 用 exact neutral fixtures、fake process 与 mutation tests验证 machine contracts，分离 local、declared remote、readback、Publish、Live evidence。

**Non-Goals:**

- 不支持 legacy `--slot`、alias、v1 migration、lease state或四个 legacy Plan fields。
- 不移动 late suffix gate，不把 single-decode JSON 改 strict，不让 dry-run filesystem-pure，不改变 metadata-only signature。
- 不建立 async runtime、shell、PTY、process group/session、descendant cleanup、all-path watcher join或 remote cleanup。
- 不声称真实 Shopify/auth/network、Git write/remote、interactive terminal、crash durability、deploy/readback/Connector/Publish/Live。

## Decisions

### 1. Composition prerequisite先于dev consumer

`theme-composition` 的 MODIFIED delta负责 version-2 patch/evidence parse、local Git object evaluation、effective-state/intent gate、immutable payload/owners、two-view report与 review-only materialization。`dev` 只向 composition 传递 optional intent并消费 `PreflightStatus`、expected/success report、owners/hash；不得把 flag做成 no-op、always-error或 dev-local evaluator。Implementation task必须先完成 composition prerequisite，再接入 dev review-intent。

### 2. Dev使用phase函数而不是状态机

数据边界为 typed options、`HydrationPlan`、immutable final `DevPlan`、published runtime/working owners/runtime snapshot、worktree v2 state与 remote-effect declaration。Missing live runtime执行两个独立完整 `Prepare`：preliminary dry-run plan被丢弃；pull后final live `Prepare`重新读取 source/registry/governance并wins/fails；只把initial hydration的 required/command/remote-read三字段复制到final Plan。

### 3. Preserving publication复用current Rust floor

Dev preserving adapter按current plan owners替换managed paths并保留safe unmanaged/former-managed paths；它不能复用build replacement的stale deletion。所有scan/stage/lock/runtime/recovery/mutation都基于opened project/output capability，具备pre/open/current/post identity gates、NOREPLACE destination capture、actual moved identity记录与full merged hash readback。

RecoveryPaths只含identity-proven objects；mismatched/uninspectable replacement只是non-removable context。Rollback uncertainty停止cleanup/retry并保留verified lock/recovery；committed cleanup failure是带successful report的warning。Residual empty directories与byte/Git-class-equal文件的physical special bits按source-compatible behavior保留。

### 4. TOML是独立single-file adapter

TOML精确header使用唯一product token `shopify-theme-composer`；target environment block在任一真实TOML table header处终止并保留其它table/content。Final symlink在hydration/lookup/dev等任何remote前失败。新文件requested `0644`，existing mode保留；writer使用same-directory temp/sync/rename，但不扩展为第二套recovery state machine或crash-durability声明。

### 5. Process adapter保持family-specific semantics

所有Shopify command使用`std::process::Command` structured args、selected project root cwd与parent env inheritance；仅两项metadata last-wins override，不`env_clear`。Pull/dev inherit三条stdio；list/push仅capture stdout。Declaration在child前flush；missing executable只在family execution point出现。List要求success后parse，bootstrap先用单次typed deserialize证明allocation，故可在nonzero status时继续。

### 6. Worktree v2是local context/port state

`.runtime/shopify/worktree-dev.json`只支持version 2、32 lowercase hex id、bounded context与ports map。新state在port selection前第一次写，选定port后第二次写；explicit unavailable/exhausted可保留无ports的valid state。Path unsafe/symlink在任何remote前fatal。Live flow为list→optional push→dev；theme deletion始终是manual guidance。

### 7. Watch签名与安全capture分离

Input signature忠实保持三个root的`path|size|mtime-ns` metadata stream，不引入content/mode/identity。Runtime capture另用capability-relative pre/open/read/post identity gate：initial unsafe阻止readiness/child；after-ready unsafe发recoverable general error、保持previous snapshot/owners并跳过本tick。Runtime source create/write/delete同样用capability/identity/NOREPLACE floor；ancestor/leaf race映射现有blocked/error reason并继续child。

Blocked editor bytes仍留在live runtime；last-good只描述publication/owner authority。Applied/no-op decision可先更新working owners，后续recoverable rebuild failure不回滚该decision state。`PublishedCleanupError`安装成功结果并warning；rollback uncertainty fatal。

### 8. Fatality边界穷尽且局部失败继续

| Condition | Result |
|---|---|
| required startup artifact unsafe | readiness/child前失败，Shopify child count zero |
| after-ready runtime capture或source signature error | lossy `error`，skip tick，child继续 |
| source ancestor/leaf race | existing `blocked/error` decision，零external mutation，child继续 |
| ordinary composition/preserving error且旧状态已证明 | pending retry，child继续 |
| committed cleanup failure | warning并安装成功结果，child继续 |
| rollback uncertainty/unproven restoration | watcher fatal，保留proof-only recovery/lock，terminate/reap child |
| explicit fatal/unexpected watcher return | terminate/reap child并join categories |

### 9. Direct-child supervisor保持synchronous ownership

Signal registration只发生在watch readiness和Development allocation之后。协调器不规定simultaneous signal/watcher/child优先级；只signal/kill direct PID。Send/kill error（包括non-`ESRCH`）被忽略，但约5秒deadline后仍必须kill attempt与sole wait/reap。Parent signal返回child result；fatal watcher joins watcher/child；ordinary child/start只cancel不join watcher。

### 10. Platform与evidence gate

`cfg(not(unix))`在public flags parse完成后立即返回unsupported status 1，早于registry、Git、theme/runtime read、TOML/worktree/runtime artifact及Shopify。Hermetic evidence只能证明local bytes、argv/cwd/env/stdio、event/order/exit；declared remote read/write不等于remote success/readback/Publish/Live。

## Risks / Trade-offs

- Metadata-only signature可漏掉same-size/same-mtime bytes与mode-only change；这是冻结合同，runtime capture安全floor不改变signature bytes。
- Late suffix在TOML与pull后失败并保留tree；这是as-is remote/local ordering，不在本change修正。
- Direct-child ownership不清理descendants，ordinary return不join watcher；相关cleanup保持`Cannot Claim`。
- Capability/identity/NOREPLACE tests只能证明可插桩interleaving，不能声称kernel-linearizable CAS或host-crash durability。
- Review intent只批准local review artifact，non-deliverable且dry-run-only；不构成remote approval。

## Migration Plan

无legacy migration。Task先提交composition prerequisite及mutation tests，再提交dev consumer slices；所有真实remote均由fake替代。完成11-requirement traceability、strict OpenSpec、full local gates、count-only leak scan与reviewer approval后才能native archive；不自动push/merge/publish。

归档前fresh closure复用同一工作树最新全量证据：fmt、strict Clippy、Python compileall与单线程Cargo全量均exit0，Cargo枚举991个父测试全部通过；Python black-box 93/93；Go/Rust differential 76项中74项通过、2项因隔离审计环境缺少lineage namespace按设计skip；offline inventory为92个第三方package且license metadata缺失0。OpenSpec 1.11/1.10/1.7 strict、`git diff --check`与count-only脱敏门均通过，本地code/spec review为C0/I0。没有执行真实Shopify/auth/network、Git remote、Connector、Preview/Editor、Publish、Live、public release、LICENSE选择或package publication。

OpenSpec 1.11.0原生archive已将本change归档为`2026-08-28-freeze-dev-runtime-orchestration`，向current specs新增11条`dev-runtime-orchestration` requirements并原生更新8条`theme-composition` requirements。归档后OpenSpec 1.11/1.10/1.7 `validate --all --strict`均为4/4通过；count-only gate扫描188个普通文件且未读取`.env`，原module/公司品牌/真实store domain/非中性email/strong credential pattern仍均为0，7个文件仅含开源协议观察所需的公开Shopify bot identity。
