## Context

参见 `proposal.md` 的动机与 `specs/dev-runtime-orchestration/spec.md` 的行为合同。当前 package 已有 strict project/config、immutable composition plan/owners、replacement materializer、captured Git resolver 与 `check|build` CLI；尚无 `dev` production flow、preserving runtime、Shopify CLI adapter、watcher 或 long-lived child supervisor。

本设计的唯一行为来源是 ignored audit `task-dev-jit-audit.md`（SHA-256 `f23fd585adf1ee9e3d86ea376aa8e1c1fb7aa1bfd53ccdfd1d1f5b6ce4177643`），其 frozen source baseline 为 `6fae358a6dcecb51dbc77ae775e2bf3fa665b850`。审计确认源码、现有测试与中性 fake/oracle 观察没有冲突；本 change 不重新读取来源项目，也不复制源码、注释、业务 fixture 或 prior identity。

### Approved relative source locators

以下 locator 仅供实现 review 回到固定基线核对，不是新项目依赖：

- `cmd/shopify-theme/main.go:46-50,386-395`：error printing 与 exit-code consumer mapping。
- `cmd/shopify-theme/main.go:1625-1866`：完整 dev flags、ordering、watch gate 与 child/signal flow。
- `cmd/shopify-theme/main.go:1868-1900`：hydration process adapter。
- `cmd/shopify-theme/main.go:1902-2024`：Development lookup/bootstrap 与 single-Decode parsers。
- `cmd/shopify-theme/main.go:2026-2048`：manual cleanup text 与 watch rendering。
- `internal/devworkflow/devworkflow.go:59-147,158-214`：options、Plan/hydration/watch schema 与 hydration plan。
- `internal/devworkflow/devworkflow.go:217-445`：preserving materialization、TOML、dev argv 与 live-reload validation。
- `internal/devworkflow/devworkflow.go:447-690,710-835`：watch loop、build/runtime-owner/materialization、event delivery。
- `internal/devworkflow/devworkflow.go:884-1090,1141-1165,1438-1495`：worktree context/port、runtime containment 与 input signature。
- `internal/overlay/materialize.go:622-644`：late output suffix/purpose gate。
- `cmd/shopify-theme/main_test.go:1612-1943`：dry-run、hydration order/failure 与 pre-Shopify validation。
- `cmd/shopify-theme/main_test.go:1945-2106`：watch readiness、pre-ready failure 与 fatal child termination。
- `cmd/shopify-theme/main_test.go:2108-2490`：worktree allocation/manual cleanup、cwd、target declaration、parser 与 JSON guards。
- `internal/devworkflow/devworkflow_test.go:24-150,738-1684`：runtime gates、rebuild/runtime JSON convergence、cancellation、last-good、fatality 与 consumer-wait。

## Goals / Non-Goals

**Goals:**

- 在单 Cargo package 内实现 spec 的 config → inspect/live Prepare → preserving runtime/TOML → Development allocation → watcher readiness → direct-child supervision 顺序。
- 复用 current composition plan、owners、evidence 与 Git resolver；dev 不反向改变 source/overlay/store semantics。
- 用同步、结构化、可测试的 Rust process/watch/signal 边界忠实表达 inherit/capture/long-lived 三种 process family。
- 所有网络相关验证保持 fake-only，并让 stdout、files、declared remote effects、readback、Publish/Live 各自维持独立 evidence layer。

**Non-Goals:**

- 不提前移动 wrong-suffix gate，不把 permissive JSON 改 strict，不让所有 dry-run filesystem-pure，不在 ordinary return path join watcher。
- 不建立 process group、descendant cleanup、session/controlling terminal 或真实 PTY allocation；descriptor inheritance 不等于 PTY 支持。
- 不实现 deploy、target readback、Connector、Publish、Live、通用 backfill 或 Development theme garbage collection。
- 不引入 async runtime、shell command string、Cargo workspace、多 crate、legacy alias/config migration 或第二套规范系统。
- 不把 fake executable 或 caller-supplied differential executable 的通过结果当作真实 Shopify/auth/network/remote success 或 provenance 证明。

## Decisions

### 1. Dev 作为 composition consumer，而不是第二套构建器

`dev` module 只编排已有 `project`、`composition::plan`、owner/evidence 与新的 preserving-runtime primitive。Missing runtime 的 inspect-only Prepare 计算 expected files/hash但不创建 runtime；existing/pulled runtime 的 live Prepare更新 owner-managed paths并保留其它 paths。Replacement build materializer 保持原样，不能被复用于 dev runtime，因为其 stale deletion 会删除 pulled/app-owned 内容。

Dev state 至少分为 immutable `DevPlan`、`HydrationPlan`、published runtime/owner snapshot、worktree context/port state 与 remote-effects declaration。CLI 只负责 typed options、stream ordering 和 exit adapter；orchestrator 决定 audit 顺序。替代方案是在 CLI handler 中直接递归 copy/调用 Shopify，会丢失 plan authority、owner write-back 与 failure-order testability，因此拒绝。

### 2. Missing-runtime preflight 与 late suffix gate保持两阶段

Orchestrator 先根据 runtime root existence/type决定 hydration。Live missing-runtime path执行 inspect-only Prepare，upsert TOML 并声明/执行 pull；pull 后才调用 live Prepare 的 preserving materializer。Store-suffix gate保留在该 live materialization入口，因此 contained wrong-suffix 能产生 `TOML → pull → retained tree → suffix failure → zero dev`。

不得把 suffix validation提升到 CLI、resolution 或 inspect-only Prepare。它看似更安全，但会改变已冻结远程副作用与错误顺序，需要独立用户决策。Hydration failure同样不 rollback partial tree；error只附 cleanup guidance和真实 child status。

### 3. TOML 使用最小 document upsert，文件写入边界独立

`shopify.theme.toml` 是 project-root local artifact，不是 credential store。实现使用一个 dev-scope TOML adapter，只 upsert audited environment/store字段并保留其它 document content；采用维护中的 `toml_edit::DocumentMut`，避免手写 TOML parser和无关全文件重排。写入使用 sibling temporary file、flush/sync与同目录 rename；这只保护单次 local update，不声明 host crash/power-loss 原子恢复。

TOML write发生在 spec冻结的位置，包括三个 dry-run rows。现有 runtime dry-run仍执行 preserving materialization；不得用全局 `if dry_run { return }` 删除本地副作用。`toml_edit` 及传递依赖进入 public release前许可证/第三方审查，不因此创建 LICENSE。

### 4. Process adapter 明确三种同步模式

所有 commands 由 `std::process::Command` 接收 executable path、逐项 argv、cwd和env override；不经过 shell。

- `pull`：spawn/wait，stdin/stdout/stderr `Stdio::inherit()`。
- `list|push`：stdin/stderr inherit，stdout piped/captured；保留 `Output` 即使 status non-zero，由 family-specific parser决定是否可接受。
- `dev`：stdin/stdout/stderr inherit并返回 `Child` 给 supervisor；不调用 `output()`。

`Command` 默认继承 parent environment；随后 `.env()` 写入两项 exact metadata即可获得 same-key last-wins，不能 `env_clear` 或复制 Git resolver 的净化策略。所有 family的 `current_dir`均设置为 selected project root。

官方一手依据（retrieved 2026-08-25）：

- Rust [`std::process::Command`](https://doc.rust-lang.org/std/process/struct.Command.html)：structured args、cwd、environment和 inherit/capture process builder。
- Rust [`std::process::Child`](https://doc.rust-lang.org/std/process/struct.Child.html)：`try_wait`、`wait`、`kill`及必须显式 reap 的 ownership。
- Rust Unix [`std::os::unix::process::CommandExt`](https://doc.rust-lang.org/std/os/unix/process/trait.CommandExt.html)：platform process extension边界；本 change明确不调用 `process_group`、`setsid`或 unsafe `pre_exec`。

### 5. Agent metadata 使用官方字段语义和批准后的脱敏 identity

每个 Shopify Command精确覆盖：

- `SHOPIFY_CLI_AGENT_INFO=n:shopify-theme-composer|v:env!("CARGO_PKG_VERSION")|p:none|m:none`
- hydration IDs：`s:shopify-theme-composer|r:dev-runtime-hydration`
- lookup/bootstrap/dev IDs：`s:shopify-theme-composer|r:dev-hot-reload`

未解析 `i` omitted。`s`使用稳定非识别 product label、`r`使用 operation class，是明确批准的 sanitization divergence；不得从参考值推导或复制 prior product/provider/model/session identity。

字段顺序和 unknown处理的一手依据是 Shopify organization 的 [`shopify-use-shopify-cli` analytics attribution contract](https://github.com/Shopify/Shopify-AI-Toolkit/blob/main/skills/shopify-use-shopify-cli/SKILL.md)（retrieved 2026-08-25）。只引用 field semantics，不调用其 telemetry script，不复制文档正文，不把 metadata当作认证或凭据。

### 6. JSON parser有意只消费第一个 value

List parser对 `serde_json::Deserializer`只执行一次 typed `Deserialize`，push parser同理；两者都不调用 `Deserializer::end()`、不尝试第二次 deserialize，typed structs保持 serde默认 unknown-field acceptance。ID adapter只接受 JSON number或string中非空十进制形式并输出canonical decimal string。

Lookup先要求 child status success，再从第一个 array筛选 exact name/role并拒绝 duplicate。Bootstrap无论 status先解析第一个 object；只要它证明 valid Development allocation即可继续，否则把status/parse/semantic context组合为错误。这一 family-specific规则不能被通用“non-zero即错误”helper吞掉。

### 7. Worktree allocation是本地context/port state加显式remote plan

Worktree adapter使用 `.runtime/shopify/worktree-dev.json` 的audited schema和原算法确定/reuse context与port；每次写入采用同目录临时文件+rename，bootstrap失败也保留state。Orchestrator必须先flush plan/remote target declaration，再 list；无exact match才push，allocation ID追加到dev argv末尾。

停止/失败仅打印audited manual list/delete guidance，不执行delete。Remote effects在plan中分开声明：list/pull read，push/dev write，publish false。没有readback时这些是intent/call evidence，不是remote state evidence。

### 8. Watcher用同步线程、snapshot和双通道语义

Watcher使用标准线程、atomic cancellation和`std::sync::mpsc`；不引入async runtime或filesystem notification dependency。它复用安全scanner/owner model生成input signature与runtime snapshot，并以500 ms default interval轮询。Source changes在300 ms default debounce后重建；non-positive configured durations在进入watch loop前normalize。

一般watch events可用bounded/nonblocking send保留lossy行为；runtime JSON `applied|noop|blocked` decision使用consumer-waiting channel，确保分类结果被orchestrator消费后再继续。Recoverable rebuild只发error event并保留last-good published runtime/owners；fatal return进入supervisor termination path。Pre-ready error通过one-shot ready/result gate返回，child spawn只能发生在ready之后。

### 9. Unix signal handling只监督direct child

Unix使用 `signal_hook::iterator::Signals` 注册SIGINT/SIGTERM并由safe `pending()`迭代读取；不在raw signal handler执行allocation、lock或I/O。Coordinator同步轮询 `Child::try_wait`、signal pending和watcher channel。收到parent signal时设置cancellation并通过启用已有 `rustix` dependency的`process` feature调用 `rustix::process::kill_process`，target只由当前running direct child PID构造。

Supervisor以 `Instant` 计算约5秒deadline；期间重复 `try_wait`，超时调用 `Child::kill`，随后必须 `wait` reap。Fatal watcher使用SIGTERM和相同deadline，并join watcher/child errors。Ordinary child exit/start failure只设置cancellation后返回，不join watcher；这是as-is合同而非资源管理建议。

绝不调用 `kill_process_group`、`CommandExt::process_group`或`setsid`。因此grandchildren/descendants cleanup为`Cannot Claim`。非Unix或未通过独立identity/signal审计的平台在任何runtime mutation/Shopify spawn前fail-closed。

官方一手依据（retrieved 2026-08-25）：

- [`signal_hook::iterator::Signals`](https://docs.rs/signal-hook/latest/signal_hook/iterator/type.Signals.html) 与 [`iterator` module](https://docs.rs/signal-hook/latest/signal_hook/iterator/)：safe signal registration、nonblocking `pending()`和close handle。
- [`rustix::process::kill_process`](https://docs.rs/rustix/latest/rustix/process/fn.kill_process.html)：向单一PID发送signal；API仅在`process` feature下可用。
- [`rustix` feature list](https://docs.rs/crate/rustix/latest/features)：为现有dependency启用`process`，不采用`all-apis`或`pty`。

### 10. Exit adapter保留child status与stream ordering

`DevError`区分flag/config/governance/runtime/parser/watcher/supervisor与process family，并可携带真实 child numeric exit。CLI先按合同写/flush stdout declaration或dry-run JSON，再写categorized stderr；直接child exit code优先由main adapter返回。没有numeric code的internal error返回1；SIGINT neutral case保留130；forced kill error返回1。

Captured stdout不能与inherited stderr合并，pull/dev的inherited stdout/stderr同样保持分离。Missing executable只在对应command execution point出现；不能在startup无条件查找Shopify，否则会移动existing-runtime local artifact/declaration顺序。

### 11. Hermetic tests是唯一实现证据

Rust unit/integration tests覆盖plan、runtime/TOML、parser、watcher和supervisor；Python stdlib black-box在临时PATH放置fake Git/Shopify，记录argv/cwd/env/fd/events/files/exit。Differential harness可由环境变量显式提供caller-supplied audited executable；unset必须skip，invalid必须fail，normalization只替换不同TempDir root，不证明executable provenance。

所有remote family均只在fake executable中执行。Signal tests只创建可回收的direct fake child，使用bounded timeout并在failure teardown显式kill/wait。测试不得安装Shopify CLI、读取auth、连接network或触碰用户repo/store。

## Risks / Trade-offs

- [Late suffix会在本地写入并执行一次remote pull后才失败] → 用exact ordering regression和retained-tree assertion显式记录；early fix保持后续user decision。
- [Preserving materialization可能保留未知pulled文件] → 只替换plan owner paths并保存sorted owner snapshot；这是dev与build replacement的有意差异。
- [Permissive single-decode接受unknown/trailing JSON] → 用mutation tests锁定first-value semantics，同时继续严格验证role/name/decimal ID；strict parser留待独立change。
- [Ordinary return不join watcher] → cancellation必须发出，测试禁止无界资源；不能声称all-path cleanup。
- [PID signaling不拥有descendants且存在OS lifecycle边界] → 只在`try_wait=None`时signal direct PID、5秒后kill/wait；process-group redesign不进入本change。
- [Descriptor inheritance不保证真实TTY/PTY] → fake只验证wiring，真实terminal/interactive prompts保持`Cannot Claim`。
- [TOML/context writes不能抵抗power loss/SIGKILL] → 同目录temporary+rename降低partial write，atomic crash recovery仍`Cannot Claim`。
- [新依赖及feature增加release审查面] → 只引入`signal-hook`和`toml_edit`、仅启用rustix `process`；全部进入独立dependency/license gate。

## Migration Plan

这是尚未公开且当前没有dev实现的新capability，无legacy migration。实施按`tasks.md`的TDD slices逐项落地，每个slice先RED、再最小GREEN、fresh review；真实Shopify全部由fake contract替代。任何spec/source/test/oracle冲突都会让对应slice停止，不通过兼容mode掩盖。

全部local gates、hermetic differential、strict OpenSpec和泄漏审查通过后，才可用OpenSpec原生archive把本change同步到current specs。Rollback只回退本地feature branch commits；不修改current archived composition spec、来源项目或任何remote。
