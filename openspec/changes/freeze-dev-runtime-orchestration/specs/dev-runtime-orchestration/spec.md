## Purpose

定义 Shopify Theme Composer 如何在保留已审计顺序、文件副作用、子进程与证据边界的前提下准备本地 dev runtime、编排 Shopify CLI Development theme、持续收敛受管文件并监督直接子进程。

## ADDED Requirements

### Requirement: dev CLI 参数与早期错误顺序保持冻结

系统 SHALL 通过唯一 `shopify-theme-composer dev` 入口接收已审计的 `--root`、`--store`、`--out`、`--environment`、`--theme`、`--port`、`--live-reload`、`--watch`、`--dry-run`、`--json` 与 `--overlay-review-intent` options。省略 `--root` 时使用`.`；省略`--out`时使用project内`.runtime/shopify/<store>`。系统 MUST 在读取 registry、创建本地 artifact 或启动 Git/Shopify 前依次拒绝缺少 store、`--json` 未同时启用 `--dry-run`、review intent 未同时启用 dry-run，以及不属于 `hot-reload|full-page|off` 的 live-reload mode。

Flag validation 成功后，系统 SHALL 依次完成 registry/store/runtime resolution、runtime containment/type gate、missing-runtime live preflight、hydration、live Prepare、plan/target declaration、可选 Development allocation、watch readiness 和 Shopify child supervision；不得为了 Rust 重写移动这些可观察 gate。

#### Scenario: 早期 flag 错误没有副作用

- **GIVEN** 缺少 `--store`，或给出 `--json` 但未给 `--dry-run`，或给出 review intent 但未给 dry-run，或 live-reload mode 无效
- **WHEN** 执行 `shopify-theme-composer dev`
- **THEN** 系统输出对应产品错误类别并以状态 1 退出
- **THEN** 不读取 theme、调用 Git/Shopify、创建 runtime、写入 TOML 或写入 worktree state

#### Scenario: runtime root 类型在 hydration decision 时验证

- **GIVEN** flags 与 registry 有效，但 resolved runtime root 已存在为普通文件或 symlink
- **WHEN** dev 判断 runtime 是否需要 hydration
- **THEN** 系统拒绝该 runtime，并且不执行 Shopify pull/dev

#### Scenario: missing Git 在 Shopify 前阻断

- **GIVEN** flags、registry 与 runtime path 有效，但 composition governance 所需 Git executable 不存在
- **WHEN** dev 执行 Prepare
- **THEN** 系统在任何 Shopify 调用前返回 categorized error
- **THEN** 不把 Git lookup failure 改写为 hydration、Development allocation 或 child failure

### Requirement: dry-run JSON 与本地 artifact matrix 精确可判定

`dev --dry-run` SHALL 是 remote-dry 而不是 filesystem-pure：所有 dry-run 均可执行 composition 的四条只读 Git resolver startup，但 MUST 执行零 Shopify 调用。`--json` SHALL 输出 two-space-indented、newline-terminated 的 snake-case Plan JSON；空 worktree/theme optional fields MUST omitted。Missing-runtime row SHALL 报告 hydration required、hydration remote-read=false、remote-write=false，并报告 inspect-only expected materialized hash。

系统 SHALL 保留下列三行 artifact matrix：

| Case | Runtime | `shopify.theme.toml` | Worktree state |
|---|---|---|---|
| missing default runtime，normal dev | 不创建 runtime；只计算 expected materialization/hash | upsert | 不创建 |
| existing runtime，normal dev | 更新 managed bytes，保留 unmanaged bytes | upsert | 不创建 |
| missing default runtime，unique worktree dev | 不创建 runtime；只计算 expected materialization/hash | 以 unique environment upsert | 创建或更新 `.runtime/shopify/worktree-dev.json` |

#### Scenario: missing-runtime normal dry-run

- **GIVEN** default runtime 不存在且未进入 unique worktree dev
- **WHEN** 执行 `dev --dry-run --json`
- **THEN** 系统执行 governance Git lookup、写入或更新 `shopify.theme.toml`，但不创建 runtime 且不调用 Shopify
- **THEN** JSON 报告 hydration required 与 expected root hash，并以状态 0 退出

#### Scenario: existing-runtime normal dry-run

- **GIVEN** runtime 已存在且同时包含 managed path 与中性 unmanaged path
- **WHEN** 执行 `dev --dry-run --json`
- **THEN** 系统在 runtime 中更新 managed bytes、保留 unmanaged bytes并 upsert TOML
- **THEN** 系统调用零 Shopify；不得把 dry-run 泛化为 filesystem-pure

#### Scenario: unique worktree dry-run

- **GIVEN** default runtime 不存在且 repository context 需要 unique worktree dev
- **WHEN** 执行 `dev --dry-run --json`
- **THEN** runtime 保持不存在，TOML 使用 unique environment，worktree context/port state 被创建或更新
- **THEN** 系统调用零 Shopify 并省略不存在的 remote theme allocation

### Requirement: missing-runtime hydration 与 late suffix gate 保持原顺序

Live dev SHALL 仅根据 runtime root 是否存在决定是否 hydration。Missing-runtime live path SHALL 先以 inspect-only Prepare 验证 governance，再在 stdout 声明 hydration，执行一次 pull，并保留 pull 已写入的本地文件；pull 成功后才执行 live Prepare、preserving materialization 与 output store-suffix gate。

一个包含于 runtime base、但末级 component 不等于 store id 的 `--out` MUST 保持 late rejection：preflight 可写 TOML，pull 可执行并保留本地 tree，post-pull materialization 随后返回 suffix error，且必须有零次 `theme dev` 调用。系统不得在本 change 把该 gate 前移。

#### Scenario: missing runtime 正常 hydration

- **GIVEN** runtime 不存在、preflight governance ready 且 `--out` 末级为 `alpha-store`
- **WHEN** 执行 live dev
- **THEN** stdout 的 hydration declaration 先于 pull stdout，pull stderr 保持在 stderr
- **THEN** pull 完成后 live Prepare 保留 pulled unmanaged bytes、写入 managed bytes并继续 dev

#### Scenario: blocking preflight 禁止 pull

- **GIVEN** runtime 不存在且 inspect-only Prepare 返回 blocking overlay finding
- **WHEN** 执行 live dev
- **THEN** 系统在 hydration declaration/pull 前失败
- **THEN** Shopify 调用计数为零

#### Scenario: contained wrong-suffix 在 pull 后拒绝

- **GIVEN** `--out` 位于 runtime base 内但末级不是 `alpha-store`，且 runtime 初始不存在
- **WHEN** 执行 live dev
- **THEN** 系统先完成 preflight、upsert TOML 与一次 pull，再在 post-pull materialization 返回 store-suffix error
- **THEN** pulled local tree 与 TOML 保留，`theme dev` 调用计数为零

#### Scenario: hydration failure 保留 partial files 和 exit code

- **GIVEN** pull 在写入部分中性 runtime files 后以状态 42 失败
- **WHEN** dev 等待 hydration child
- **THEN** partial runtime files 保留且不自动 rollback/cleanup
- **THEN** stderr 包含 categorized cleanup guidance，主进程返回状态 42

### Requirement: runtime materialization 保留 unmanaged 内容与 owner state

Live Prepare 与 existing-runtime dry-run SHALL 从 immutable composition plan 及其 sorted owners 生成 runtime。系统 MUST 更新 managed paths、保留不属于 plan owner inventory 的 pulled/app-owned paths，并把本次成功发布的 runtime/owner snapshot 作为 watch 的 last-good authority；不得用 build 的全量 replacement transaction 删除 unmanaged runtime 内容。

系统 SHALL 在 selected project root upsert `shopify.theme.toml`，并只创建 dev scope 的 `.runtime/shopify/<store>/`、TOML 与可选 worktree state。Watch 对 runtime JSON 的 accepted editor sync 可以写回其明确 owner 的本地 JSON source；这不形成通用 backfill 行为。

#### Scenario: preserving materialization

- **GIVEN** existing runtime 同时含旧 managed file 与不在 owner inventory 的中性 app-owned file
- **WHEN** live Prepare 或 existing-runtime dry-run 发布新 plan
- **THEN** managed file 等于 frozen plan bytes，app-owned file bytes 保持不变
- **THEN** owner state 与 published runtime snapshot 同步更新为本次 last-good state

#### Scenario: dev 不生成其它产品 artifact

- **GIVEN** dev Prepare 成功
- **WHEN** 检查本地副作用
- **THEN** 系统不生成 `dist`、deploy artifact、readback evidence bundle 或 backfill artifact

### Requirement: Shopify CLI argv、cwd、environment 与 stdio 精确冻结

系统 SHALL 通过 structured argv 直接启动 `shopify` executable，禁止 shell 字符串拼接。四类命令 MUST 为：

1. `shopify theme pull --store <shopify-store> --path <absolute-runtime-root> --no-color`
2. `shopify theme dev --environment <environment> [--theme <explicit-theme>] --path <absolute-runtime-root> --nodelete --theme-editor-sync --port <port> --live-reload <hot-reload|full-page|off> --no-color`
3. `shopify theme list --store <shopify-store> --role development --name <development-context> --json --no-color`
4. `shopify theme push --environment <environment> --path <absolute-runtime-root> --development --development-context <development-context> --nodelete --json --no-color`

Unique allocation 后，resolved `--theme <numeric-id>` SHALL 追加到 dev argv 末尾。所有 Shopify commands SHALL 以 selected project root 为 cwd，并继承 parent environment；后设置的 agent metadata MUST 覆盖同名 inherited values，其它 inherited keys 保持不变。

Metadata MUST 精确为：

- `SHOPIFY_CLI_AGENT_INFO=n:shopify-theme-composer|v:<CARGO_PKG_VERSION>|p:none|m:none`
- hydration：`SHOPIFY_CLI_AGENT_IDS=s:shopify-theme-composer|r:dev-runtime-hydration`
- lookup/bootstrap/dev：`SHOPIFY_CLI_AGENT_IDS=s:shopify-theme-composer|r:dev-hot-reload`

`<CARGO_PKG_VERSION>` MUST 是编译时真实 package version；未解析的 `i` tag MUST omitted。使用稳定非识别 product/operation label 代替旧 identity 是经批准的 deliberate sanitization divergence，不得复制 prior product/tool identity。

Pull 与 dev SHALL inherit stdin/stdout/stderr。List 与 push SHALL inherit stdin/stderr 但 capture stdout；系统不承诺或分配真实 PTY。

#### Scenario: hydration process contract

- **GIVEN** runtime missing 且 hydration 获准
- **WHEN** 系统启动 pull
- **THEN** fake executable 观察到 exact pull argv、project-root cwd、hydration metadata override 与分离的 inherited stdout/stderr

#### Scenario: lookup 与 bootstrap capture contract

- **GIVEN** unique worktree dev 需要查询或创建 Development theme
- **WHEN** 系统执行 list/push
- **THEN** stdin/stderr 继承且 stdout 单独 capture 用于单值解析
- **THEN** fake executable 观察到 exact argv、project-root cwd 与 hot-reload metadata override

#### Scenario: normal dev process contract

- **GIVEN** runtime、target 与 watch readiness 均已准备
- **WHEN** 系统启动 theme dev
- **THEN** fake executable 观察到 exact dev argv；显式 theme 保持在原 audited position，worktree allocation theme 追加在 argv 末尾
- **THEN** stdin/stdout/stderr 继承且 stdout/stderr 不被合并

### Requirement: Development JSON parser 保持 permissive single-decode

List 与 push stdout parser SHALL 分别只 decode 第一个 JSON array/object，默认接受第一个值中的 unknown fields，并且 MUST NOT 读取或拒绝其后的第二个完整 JSON value。Parser SHALL 保留 numeric/string decimal ID 输入；lookup 只接受 role 精确为 `development`、name 精确匹配 context、ID 非空十进制且恰好一个 match，重复 match 必须拒绝。Bootstrap 只接受 role `development` 与非空十进制 ID。

Lookup child MUST 成功退出后才可使用解析值。Bootstrap child 即使 non-zero，只要 capture 的第一个 JSON value 已证明有效 Development allocation，系统仍 SHALL 接受 allocation 并继续；不得在本 change 改为 strict EOF/unknown-field schema。

#### Scenario: permissive lookup value

- **GIVEN** list stdout 的第一个 array 含 exact Development context、numeric/string decimal ID 与 unknown field，随后还有第二个完整 JSON object
- **WHEN** lookup child 状态为 0
- **THEN** 系统接受第一个 exact match、忽略 unknown/trailing value、跳过 push并继续 dev

#### Scenario: duplicate lookup 被拒绝

- **GIVEN** 第一个 list array 含两个相同 context/name/role 的有效 Development entries
- **WHEN** parser 解析 lookup stdout
- **THEN** 系统返回 ambiguous allocation error，不执行 push/dev

#### Scenario: non-zero bootstrap 仍可证明 allocation

- **GIVEN** lookup 没有 exact match，push stdout 第一个 object 含 valid numeric Development ID、unknown fields 与 trailing second value，但 child non-zero
- **WHEN** 系统解析 bootstrap output
- **THEN** 系统接受已证明的 allocation、保留 state并继续 dev
- **THEN** malformed、missing ID 或 non-Development role 仍必须失败

### Requirement: unique worktree Development lifecycle 只做显式分配和手工清理

Unique worktree dev SHALL 通过 `.runtime/shopify/worktree-dev.json` 记录并复用 audited development context 与 port allocation。系统 SHALL 在任何 list/push/dev 前输出 plan 与 remote target declaration；随后先 list exact context，仅在无 exact match 时 push Development theme，并把 resolved ID 追加到 dev argv。

Allocation 成功后 stdout SHALL 输出可操作的 manual list/delete guidance。停止 dev、bootstrap failure 或普通 child failure MUST NOT 自动执行 `theme delete`；local worktree context state 保留以便审计/重试。

#### Scenario: reuse existing exact context

- **GIVEN** worktree state 已解析 context/port，list 返回唯一 exact Development theme
- **WHEN** 启动 unique worktree dev
- **THEN** 调用顺序为 target declaration → list → dev，push 调用计数为零
- **THEN** dev argv 末尾包含 resolved theme ID

#### Scenario: bootstrap new context

- **GIVEN** list 成功但没有 exact context
- **WHEN** 启动 unique worktree dev
- **THEN** 调用顺序为 target declaration → list → push → dev
- **THEN** context/port state 保留并输出 manual cleanup guidance，不执行 delete

#### Scenario: bootstrap failure 不自动清理

- **GIVEN** push 未能证明有效 Development allocation
- **WHEN** unique worktree bootstrap 失败
- **THEN** 系统不启动 dev、不执行 delete，并保留已经写入的 local worktree state

### Requirement: watcher 在 child 启动前 ready 并按 last-good 收敛

Watch interval 默认值 SHALL 为 500 ms，debounce 默认值 SHALL 为 300 ms；任一 non-positive configured value MUST normalize 到对应默认值。Watcher SHALL 先冻结 input signature、解析 runtime、载入 owners并 capture 初始 runtime snapshot，然后发出 readiness；Shopify child MUST NOT 在 readiness 前启动，pre-ready fatal error 必须阻止 child start。

Source change SHALL 安排一次 debounced rebuild。Runtime JSON changes SHALL 先分类：owned且允许的 JSON edit 为 `applied` 并可写回对应 source；preserved app-owned JSON 为 `noop`；governed/conflicting edit 为 `blocked`。Recoverable rebuild error MUST 保留上一次 published runtime/owner snapshot 作为 last-good state。Runtime JSON decision event SHALL 等待 consumer 接收后才继续；一般 watch event 可保持 lossy。

#### Scenario: readiness gate

- **GIVEN** watch enabled
- **WHEN** watcher 建立初始 input/runtime/owner snapshots
- **THEN** readiness event 先于 Shopify child start
- **THEN** 初始 snapshot 失败时 child 调用计数为零

#### Scenario: debounced source rebuild

- **GIVEN** watcher ready 且受管 source 在 debounce window 内发生一次或多次变化
- **WHEN** debounce 到期
- **THEN** 系统发布一次收敛 rebuild event并在 child 继续运行时更新 runtime

#### Scenario: runtime JSON decision matrix

- **GIVEN** watcher 分别观察 owned allowed JSON、preserved app-owned JSON 与 governed/conflicting JSON 变化
- **WHEN** watcher 分类变化
- **THEN** events 分别为 `applied`、`noop`、`blocked`
- **THEN** 只有 `applied` 可以写回明确 owner source，`noop` 不改 source，`blocked` 保留 last-good runtime/owner state

#### Scenario: recoverable rebuild 保留 last-good

- **GIVEN** 已存在成功 published snapshot，后续 source rebuild 返回 recoverable error
- **WHEN** watcher 继续运行
- **THEN** runtime 与 owner authority 保持为此前 last-good snapshot，不把失败候选声明为已应用

### Requirement: supervisor 只管理 direct child 并冻结信号与等待边界

Unix supervisor SHALL 监听 parent `SIGINT` 与 `SIGTERM`，取消 watcher并把同一 signal 只转发给 direct Shopify child。转发后 SHALL 等待 direct child 最多约 5 秒；超时则 kill direct child 并 wait/reap。系统 MUST NOT 创建、拥有或 signal process group，也不得声称清理 descendants。

Fatal watcher return SHALL cancel watcher、向 direct child 发送 `SIGTERM`、按同一 5 秒边界等待/kill，并 join watcher/child errors。Ordinary child exit 或 child start failure SHALL 请求 watcher cancellation，但 MUST 保留 audited non-join return behavior；不得在本 change 等待所有 watcher path 完成。

非已验证 platform MUST 在读取或修改 runtime、写入 dev local artifacts或启动 Shopify child 前 fail-closed，并标记 filesystem identity、signal 与 child lifecycle behavior `Cannot Claim`。

#### Scenario: parent SIGINT 转发到 direct child

- **GIVEN** watcher ready 且 direct child 正在运行
- **WHEN** parent 收到 SIGINT
- **THEN** direct child 收到 SIGINT，watcher cancellation 被请求并等待 child
- **THEN** 中性 child 正常按 SIGINT 结束时主进程返回状态 130

#### Scenario: direct child 忽略 TERM

- **GIVEN** direct child 记录 SIGTERM 但不退出
- **WHEN** parent SIGTERM 或 fatal watcher 触发 termination
- **THEN** supervisor 约 5 秒后 kill 并 reap direct child
- **THEN** 主进程返回状态 1，不声称 descendants 已终止

#### Scenario: ordinary child return 不 join watcher

- **GIVEN** direct child 正常退出或无法 start
- **WHEN** dev 返回 caller
- **THEN** supervisor 请求 watcher cancellation，但不等待 watcher 在所有 path 完成
- **THEN** complete watcher cleanup 保持 `Cannot Claim`

#### Scenario: fatal watcher 终止 child

- **GIVEN** watcher ready 后返回 fatal error且 direct child 仍运行
- **WHEN** supervisor 接收 fatal watcher result
- **THEN** direct child 收到 SIGTERM并按 5 秒规则被等待/kill
- **THEN** watcher 与 child errors 合并为 categorized failure

### Requirement: stdout stderr 与 exit status 保留 evidence 顺序

Live hydration declaration SHALL 先于 pull stdout；plan 与 remote target declarations SHALL 先于 list/push/dev output；manual cleanup guidance SHALL 在 Development allocation 后输出。Child stdout/stderr MUST 按其 family 的 inherit/capture contract 保持分离。

直接 child 的 `ExitError` numeric status SHALL 由主进程保留；missing executable SHALL 在对应 execution point 才出现。Missing Git 在 Shopify 前失败；existing-runtime missing Shopify 可以发生在 local Prepare、plan/target declaration 之后。Signal/forced-kill 与 internal categorized errors SHALL 按已冻结 mapping 返回，不得把 remote-write declaration误称为 Publish/Live 成功。

#### Scenario: direct child exit code 透传

- **GIVEN** theme dev child 分别写 stdout/stderr 后以状态 23 退出
- **WHEN** 主进程等待 child
- **THEN** stdout/stderr 保持分离，主进程状态为 23

#### Scenario: Shopify executable 在运行点缺失

- **GIVEN** existing runtime 的 local Prepare 成功但 PATH 中没有 Shopify executable
- **WHEN** dev 已输出 plan 与 remote target declaration并准备启动相应 Shopify family
- **THEN** 系统在该 execution point 返回 executable-not-found 类别和状态 1
- **THEN** 已有 local artifacts 保留，不声称 remote action 已发生

### Requirement: dev 验证仅使用 hermetic fake 并分层声明远程效果

实现验证 SHALL 使用中性 TempDir、临时 PATH 中的 fake `git`/`shopify`、Rust tests 与 Python stdlib black-box/differential harness。Fake evidence 可证明 argv、cwd、environment、stdio wiring、files、events、ordering、exit/signal behavior，但 MUST NOT 证明真实 Shopify auth/network/theme contents、真实 interactive terminal/PTY、browser hot reload 或 Shopify CLI version compatibility。

Dev Plan/报告 SHALL 区分：hydration 与 unique lookup 是 declared remote read；Development bootstrap 与 theme dev 是 declared remote write；publish=false。没有真实 readback 时不得声称 remote success；停止 dev 不得声称 Development theme 已删除。

#### Scenario: fake-only contract suite 全绿

- **GIVEN** Rust 与 Python hermetic suites 在 fake executable 上全部通过
- **WHEN** 生成阶段交付报告
- **THEN** 报告可声明 local runtime/argv/order/supervisor contract 已验证
- **THEN** real Shopify/auth/network、remote contents、true PTY、descendant cleanup、atomic crash recovery、deploy、readback、backfill、Connector、Publish 与 Live 均标记 `Cannot Claim`
