## Context

见 `proposal.md` 的 Why。验证基线为 Composer commit `c8b161aad2356b508cf2e7b6acedbdf5cc64c700`、Dawn `v16.0.0` 与 Shopify CLI `4.7.1`。当前 specs 已覆盖 missing-runtime hydration、Development lookup/bootstrap、direct-child supervision、readback 与 backfill；本 change 先用两个独立个人店补齐远程多站证据，并只对实证冲突的 Development list argv 做一个明确的 requirement 修改。

执行前的显式 alias、只读 target preflight 已证明：中性 `alpha-store` 目标可访问且已有两个 Development themes；中性 `beta-store` 目标可访问且 Development theme 数为零。实际账号、domain、theme name/ID 与密码只存在于对话、CLI session 或 ignored/temp 数据中，tracked artifacts 只记录脱敏计数。

## Goals / Non-Goals

**Goals:**

- 在同一 Composer 项目与同一 worktree identity 下验证两个 store 的独立 environment、runtime、Development theme ID、readback 和 backfill 路径，并验证 point-in-time port allocation 在并发运行时避开已占用端口。
- 先对零 Development theme 的 `beta-store` 验证 exact no-match 后只创建一个 Development context，再验证 `alpha-store` 在存在非匹配 contexts 时不会误复用。
- 对每个 store 建立 `source → composition → Development theme → readback → semantic comparison → controlled backfill → rebuild` 的可审计闭环。
- 证明所有远程写入只落到非 Live Development role，受控停止后 direct child 被回收且端口关闭。

**Non-Goals:**

- 不增加错误文本匹配、Shopify CLI 版本分支、legacy mode 或其它兼容层；本次只改变完整列表的结构化 argv 与本地过滤边界。
- 不执行 theme delete、auth logout、Publish、Live、Connector、deploy 或公司店命令。
- 不把本地 HTTP smoke、Preview/Editor URL 生成或 readback 推导为远端视觉 UAT、Publish 或 Live。
- 不选择项目 LICENSE，也不扩大 Dawn 的 public redistribution 结论。

## Decisions

### 1. 使用一个 ignored 实验项目承载两个真实 target

从 exact committed baseline 建立一次性 ignored 实验项目，只在其未提交 registry 中把 `alpha-store`、`beta-store` 映射到两个个人 target。两个命令共享一个 v2 worktree state 与 Development context，但 environment、runtime root 和远端 theme ID 仍按 store 分离；state 记录 per-store port，但两个串行 dry-run 可以合法复用同一个当前可绑定端口。真正的并发隔离由后续 live smoke 证明：先启动一个 store 占用其端口，再要求另一个 store 的 point-in-time probe 选择不同端口。这比两个互不相关的实验目录更直接验证多站项目合同。真实 target 不进入 tracked diff、Git object、OpenSpec 或测试 fixture。

### 2. 零集合 target 必须先执行

先冻结 `beta-store` 的 read-only `theme info`、完整 theme list 与 Development role 零计数，再运行 Composer live dev。成功条件为 Composer 自行完成 missing runtime pull、完整 list 中 exact-name lookup no-match、一次 Development push、dev 启动和随后 read-only list 中恰一 exact context。任何额外 Development row、错误 role 或未能证明的 allocation 都停止该 target，不通过重复 push 绕过。

### 3. 所有 Shopify 命令绑定显式个人 identity

Composer child 通过 parent environment 继承显式 `SHOPIFY_FLAG_AUTH_ALIAS`；所有独立 readback/list/info 同样显式指定 alias 与 target。不得读取默认 auth status、运行 logout、传 `--verbose`、读取凭据文件或使用公司 session。用户明确提供并授权用于个人开发店的 storefront password 只在 Shopify CLI 的无回显 PTY prompt 中输入一次，不写入命令、环境变量、文件、tracked evidence 或最终报告；若 CLI 要求 Theme Access token、重新认证或其它未授权秘密输入，当前自动执行停止在输入前。

### 4. 长生命周期进程逐店串行并保留真实交互

每个 Composer dev 使用 PTY 与 `--worktree-dev`，保留默认 watcher。Hydration source selection 只允许读取现有个人 Dawn 主题；reconciliation 目标为 local Composer artifact，并在确认前单独观察选中项。alpha 首次运行中 PTY 方向键未被 prompt 消费，实际采用默认 remote reconciliation；该事实不回写为成功假设，watcher 的 review gate 与独立 readback 继续按实际结果验证。首次 bootstrap/readback 逐店串行，主页、additive overlay asset 和 store-specific JSON 通过本地代理验证后发送一次 SIGINT，并证明 Composer/direct Shopify child 均退出、端口关闭。

两个 context 稳定后另做并发观察：先启动 beta 并保持端口占用，再启动 alpha，验证 alpha 选择不同 loopback port、两个 runtime 与 direct child 同时存活。该观察不新增产品级“多店并发 dev”状态机；Shopify 官方 multi-environment 同时执行命令列表不包含 `dev`，Go baseline `cmd/shopify-theme/main.go:1819-1834` 也仅为单次 invocation 启动一个 direct `shopify theme dev` child。若双代理 HTTP 暴露 Shopify token 生命周期问题，应保留原始状态与串行复验，不在 Composer 中增加 stderr 匹配、自动重登或账号级锁兼容层。

### 5. Readback 与回流分层比较

每个 Development theme 使用 explicit theme ID 回读到独立目录。比较 relative tree、regular-file count、raw byte diff、剥离 Shopify 自动生成 JSON header 后的 semantic diff、overlay exact bytes 与 store-specific owner 文件；不得用单一 hash 掩盖差异。

Backfill 先在两个独立 throwaway Git 项目分别 plan/apply，断言实际修改集合是 accepted targets 的 subset、mode/JSON semantic 结果一致且 `remote_write=false`；再在一个 combined throwaway 项目按 `beta-store → alpha-store` 顺序回流并重建两店 artifact，用于识别共享 source 与 store-specific owner 的真实交互。发现冲突时保留三层证据，不自行选 last-wins 修复。

### 6. Tracked 结果只保留脱敏聚合

OpenSpec 只记录每店 role/count、context relation、file counts、semantic diff counts、accepted/rejected counts、artifact hash 是否 distinct、child/port 状态和 `Cannot Claim`。提交前对 prospective index 进行 count-only domain、账号、theme ID、credential 与来源组织扫描；实际值和原始 CLI JSON 不提交。

### 7. 零 Development lookup 采用完整列表与本地 exact filter

三层证据在同一固定行为点发生冲突：

1. Go baseline `6fae358a6dcecb51dbc77ae775e2bf3fa665b850` 的 `cmd/shopify-theme/main.go:1932-1955` 对带 role/name filters 的 list 先检查 child status，非零立即停止；`main.go:1958-1993` 只有在 status 成功后才把空 JSON collection 解析为 no-match。
2. Go baseline tests `cmd/shopify-theme/main_test.go:2227-2266` 使用 status 0 的合成 JSON list，未覆盖真实 CLI 在零 Development collection 上的非零行为；原 Rust fake 也沿用了同一假设。
3. Shopify CLI `4.7.1` 在 `beta-store` 完整列表成功且 Development count=0 时，对 role-only 以及 role+name filters 都返回 status 1、stdout empty；同一 target 的无过滤 JSON list 返回 status 0。

因此不匹配 stderr 文本，也不忽略 status。List adapter 改为 exact `theme list --store <shopify-store> --json --no-color`；成功 collection 继续由既有 typed parser 只接受 exact context、role `development`、nonempty decimal ID 且恰一 match。真实 child nonzero、malformed JSON、duplicate exact match 或 invalid ID 仍停止。该修改保持产品流程 `lookup no-match → one bootstrap push`，同时有意偏离已证实无法完成零集合 bootstrap 的 Go argv。

TDD 证据先让 fake 完整模拟真实边界：只要出现 `--role` 或 `--name` 就以 status 1 退出；无过滤时返回仅含非 Development rows 的完整 collection。RED 精确得到 list failure 与 zero push/dev；删除 server-side filters 后 GREEN 得到 `list → push → dev`、push count=1、delete count=0，原 nonzero-list gate 继续通过。

### 8. alpha-store 实证与 materialization 性能观察

alpha missing-runtime 选择个人 Dawn 草稿完成 hydration，共 346 个基础/overlay/store files，final materialization 后为 347 files；完整 list 返回两个非匹配 Development rows，Composer 只分配一次独立 context。代理首页 HTTP 200，overlay bytes exact，alpha store-specific exact，beta store-specific absent；一次 SIGINT 后 Composer/direct child 均退出且端口关闭。独立 explicit-ID readback 为 347↔347、relative set exact、60 raw JSON diffs；剥离 Shopify JSONC 自动头并解析后 semantic diff=0、mode mismatch=0、overlay exact、store-specific semantic exact。

alpha throwaway backfill plan/apply 为 17 accepted、330 rejected、15 semantic changed、2 semantic equal、`remote_write=false`。完整 Git porcelain 的 17 个路径与 accepted targets exact 相等，semantic/mode mismatch=0；回流后 build 为 ready/deliverable、347 files，与 readback relative set exact、semantic diff=0、mode mismatch=0。重建后的 68 raw JSON diffs继续只属于 JSONC/serialization 层。

debug binary 在 alpha final materialization 中持续占用单核。只读栈采样定位到 per-file publish verification 反复冻结并 hash 整棵 runtime，成本随 file count 近似二次增长；这不是网络阻塞或死循环。远程复验改用 release binary，并按三次连续样本报告中位数；若 release 仍不可接受，再以独立 RED 性能/调用次数合同做根因重构，不删除 identity/symlink/race 安全门。

### 9. beta-store、combined backfill 与并发观察实证

beta missing-runtime 使用个人 Dawn 草稿完成 hydration；完整 list 在 Development 零集合上 no-match，随后恰好一次 bootstrap allocation 并启动 dev。初次本地首页为 HTTP 200，runtime 为 347 files、overlay bytes exact、beta store-specific semantic exact、alpha store-specific absent；一次 SIGINT 后 parent/direct child 均退出且端口关闭。explicit-ID readback 为 347↔347、relative set exact、60 raw JSON diffs、JSONC semantic diff=0、mode mismatch=0。

beta 独立 throwaway backfill 为 17 accepted、330 rejected、15 semantic changed、2 semantic equal；实际 Git paths 与 accepted targets exact，semantic/mode mismatch=0、`remote_write=false`。combined throwaway 按 beta→alpha 应用后，共享 owner target=1、共享 semantic conflict=0、expected/actual union=33 且 exact；两店重建均 ready/deliverable、347 files、artifact hash distinct，各自与 readback relative set exact、JSON semantic/mode diff=0。两店 deploy dry-run 共执行 18 次 fake Git、0 Shopify，fake target/readback Rust tests 为 23 passed。

并发时两个 listener 分别占用 9550/9551，两个 347-file runtime 的 overlay、own store-specific 与 other-store absence 均通过，停止任一 child 不影响另一 listener。HTTP 重复样本中 beta 为 5/5 HTTP 200，alpha 为 3/5 HTTP 200、2/5 HTTP 401；401 正文属于 Shopify access token invalid。停止 beta 后 alpha 连续 5/5 HTTP 200。由此可证明 Composer 端口、runtime 与进程隔离，但不能证明同一账号下两个 Shopify CLI dev proxy 的 token 生命周期稳定；该并发代理结论标记 `Cannot Claim`，逐店串行真实闭环不受影响。

归档前再次使用显式个人 alias 串行执行完整 theme list：alpha 为7 total/1 Live/3 Development、beta 为5 total/1 Live/1 Development，两店对本 worktree context 都恰有1个 exact Development match。一次并发 read-only list 中 alpha 曾返回 nonzero，但立即串行复查成功；因此最终角色与 context 证据采用串行结果，不把同账号并发 CLI 查询稳定性扩写为产品保证。

### 10. release existing-runtime 性能实证

在同一 347-file alpha runtime、同一 release binary、同一 dry-run final Prepare 条件下连续运行三次，样本为 2.850s、1.986s、1.958s，中位数 1.986s，3/3 exit 0、JSON plan 可解析且 fake Shopify invocation=0。该结果不触发新的性能重构；debug 近似二次增长仍作为后续独立优化线索，不在本 change 削弱安全验证。

## Risks / Trade-offs

- [交互式 pull 选择了非预期 source theme] → 选择前读取 role/name，pull 本身保持 read-only；记录实际选择类别，final Composer materialization 和独立 readback仍是结果 authority。
- [同一 worktree context 在两个 store 同名] → 这是 current contract；以 target、environment、runtime 和不同远端 theme ID 证明隔离，不把 context 字符串相同误判为跨店复用。
- [Shopify 为 JSON 注入注释] → 同时报告 raw diff 与语义 diff，不修改 Dawn 或硬编码平台头。
- [实验中断留下 Development theme 或 partial runtime] → 不自动 delete/logout/rollback；保留现场并报告 exact stop phase，避免破坏其它 session。
- [远端状态在两店之间漂移] → 每店在操作前后重新 list/info；证据只对当次观测有效。
- [串行 dry-run 为两店返回同一端口] → 这是 current point-in-time availability 合同，不是静态 reservation；以监听占用时 alpha 从 9550 转到 9551 以及两个 direct child 同时存活验证端口隔离。Shopify CLI 双代理 token 稳定性单独为 `Cannot Claim`。
- [本地 proxy 通过但远端视觉未知] → 每店串行本地 proxy 均通过；Preview/Editor 视觉继续 `Cannot Claim`，因为 Chrome 控制面未连接到指定无痕个人窗口，且不得回退到含公司会话的正常 Chrome。
- [同一账号并发 dev proxy 间歇返回 access-token 401] → 保留重复样本、停止一侧后的串行恢复与 CLI/Go source boundary；不匹配错误文本、不自动重新认证、不增加兼容锁，并把稳定双代理 HTTP 标记 `Cannot Claim`。
- [Development role filter 在零集合上返回非零] → 读取完整 JSON collection 并本地 exact filter；真实 list 非零仍停止，不匹配版本化 stderr。
- [debug materialization 近似二次增长] → 真实远程运行使用 release binary，至少三次同条件计时；只有证据证明 release 仍退化才修改安全验证算法。

## Migration Plan

1. 只读验证两店 identity、role 分布和零集合前置条件，创建 ignored 实验项目与双店 registry。
2. 对零集合冲突执行 RED→GREEN，使用 release binary 依次完成 `beta-store`、`alpha-store` 的 live dev、HTTP smoke、受控停止和 explicit-theme readback。
3. 完成独立及 combined backfill/rebuild，再运行一次两个已稳定 context 的并发观察，证明端口、runtime 与进程隔离，并单独记录 Shopify CLI token 稳定性结果。
4. 运行三次 materialization 计时、双站 dry-run、fake process、Rust/Python/differential/OpenSpec/脱敏门；Go/Rust 在 list argv 上的有意差异必须单独列示。
5. 若没有未裁决的产品行为冲突，归档/sync 本 change 并创建本地 commit；未经另行授权不 rebase、push、建 PR 或 merge。

本 change 没有 production migration。失败时停止对应远程步骤并保留 Development theme 与本地证据；不通过 delete、logout、Publish 或 Live 实施“回滚”。
