## 0. 审计与脱敏基线

- [x] 0.1 锁定审计基线`6fae358a6dcecb51dbc77ae775e2bf3fa665b850`、Go oracle hash、`runBackfillPlan`/`backfillplan`/CLI tests相对locator与source file SHA-256；用count-only scan验证tracked artifacts不含原module、公司/品牌、真实store/account/content或凭据。
- [x] 0.2 建立逐requirement traceability表，分别标记source、test、oracle observation、neutral divergence与`Cannot Claim`；若三层冲突，只隔离对应subslice并继续其它任务。
- [x] 0.3 冻结temporary fake Git协议与neutral fixture约束：只允许`alpha-store`、neutral synthetic commits/author/content；仅exact third-party protocol predicate case可使用审计确认的公开bot identity，且不得进入report。event log只记录allowlisted env/argv/cwd/stdin/status且禁止枚举parent env；以fixture self-test和leak count验证。

## 1. Typed model 与pure path ownership

- [x] 1.1 先写RED Rust unit/integration tests冻结`PathDecision`/`SemanticSummary`/`Report` wire field order、omitempty/empty-array、neutral Cannot Claim，以及slash-clean、store JSON、direct locale、app-owned、code、invalid/NUL/outside path分类矩阵；运行focused Cargo test并记录因backfill module缺失而RED。
- [x] 1.2 核对RED不是测试拼写/API假设错误，并以冻结Go oracle/source tests验证每个status/bucket/target/reason expected；不得从Rust actual output回填expected。
- [x] 1.3 在单package内最小实现owned backfill model与pure classifier，复用project store overlay root和确定JSON serializer，不创建CLI stub、第二binary或workspace。
- [x] 1.4 运行focused classifier/model tests转GREEN，加入mutation cases杀死uniform JSON owner、locale-to-store shadow、app/code auto-owner、path不clean与report field reorder。
- [x] 1.5 运行fmt、strict Clippy、full Cargo、OpenSpec strict、diff-check与count-only leak scan；review C0/I0后创建`feat(backfill): 建立反向同步所有权模型`本地commit。

## 2. Cursor window 与provenance Git边界

- [x] 2.1 最小审计`analyzeCursorWindow`、commit identity/lineage helpers及cursor tests，冻结每类Git argv/cwd/stdin/output family、ancestor→first-parent membership→reverse window→per-commit provenance顺序和错误precedence。
- [x] 2.2 先写RED fake-Git与temp-repository tests覆盖valid operational accumulation、artifact absorbed/retained、unknown provenance、cross-store lineage、nonancestor/non-first-parent、malformed commit/path/output与child failure；记录exact child order/exit且raw sentinel count0。
- [x] 2.3 验证RED由missing cursor analyzer/process adapter导致，而不是fake错误；以caller-provided oracle比较approved window/provenance fields，不normalize canonical commit/path/order。
- [x] 2.4 最小实现structured Git cursor/ref/tree/blob/diff/lineage分析，复用现有Git executable与deploy lineage typed authority；不使用shell、libgit2/gix或network commands。
- [x] 2.5 运行focused/temp-Git/differential转GREEN，加入mutation覆盖跳过ancestor、全链非first-parent、host-order map、artifact一律吸收/一律保留、unknown自动接受与raw output泄漏。
- [x] 2.6 运行完整质量门与review后创建`feat(backfill): 冻结游标来源窗口`本地commit。

## 3. Semantic dry plan

- [x] 3.1 最小审计candidate/base blob、target snapshot、locale materialized owner与JSON reconcile tests，冻结read order、mode/existence/deletion、base/current/candidate semantics、pointer排序、written/no-op/blocked和accepted/rejected precedence。
- [x] 3.2 先写RED Rust contract tests覆盖store JSON non-overlap/conflict/no-op、invalid JSON、candidate deletion/mode、locale shared owner/new owner/missing frozen owner/current drift，以及多path preflight错误累积；证明dry-run owner bytes/modes不变。
- [x] 3.3 以source tests/oracle核对RED expected，发现JSON library语义冲突时停止该case并给三层证据，不更换成自认为更合理的merge。
- [x] 3.4 最小实现frozen semantic plan和prepared writes，复用composition materialized locale authority与现有JSON compatibility helpers；report只投影safe summaries，不持久化raw candidate/current/base bytes。
- [x] 3.5 运行focused semantic/temp-filesystem tests转GREEN，mutation覆盖把three-way降为two-way、plan时mutable reread、locale store shadow、deletion自动规划、单path失败丢失其它decision与mode忽略。
- [x] 3.6 运行完整质量门与review后创建`feat(backfill): 生成语义回填计划`本地commit。

## 4. 正式CLI、runtime与dry end-to-end

- [x] 4.1 审计`runBackfillPlan`与runtime tests，冻结当前flags/default/Go FlagSet语义、required precedence、help/unknown surface、human/JSON output、runtime path/report registration/finalization和exit tree；明确Rust不暴露retired `--evidence-out`/`--base-ref`。
- [x] 4.2 先写RED CLI unit与Python black-box tests覆盖help exit1、missing flags zero side effects、bool/repeated/positional/double-dash、valid dry human/JSON、runtime artifact/manifest、failure finalization、zero Shopify/remote/write family；记录RED因command未接线。
- [x] 4.3 用冻结oracle运行相同neutral cases，逐字段比较report/runtime/child trace；normalization只允许产品命名、fixed rollout wording、retired surface、temp paths和safe diagnostic projection。
- [x] 4.4 最小接入`backfill-plan` parser/dispatch/orchestrator/runtime，使valid dry plan完成真实cursor+semantic流程；不得提供placeholder success或未实现分支的假report。
- [x] 4.5 运行Rust CLI、Python black-box与Go/Rust differential转GREEN，验证report wire/order/hash/size、source provenance、stdout flush、exit与zero unexpected actions。
- [x] 4.6 运行完整质量门与review后创建`feat(backfill): 接入本地回填计划命令`本地commit。

## 5. Local-only apply 与source stability

- [x] 5.1 审计`ExecutePrepared`、binary patch、governance/preimage复验、post-plan source/worktree gate与apply tests，冻结所有mutation前检查、final revalidation、Git apply argv/stdin/mode、actual status allowlist和failure residue。
- [x] 5.2 先写RED tests覆盖successful multi-write、no-op、preflight batch blocker、bytes/existence/mode/symlink drift、governance/source commit/dirty/detached drift、Git apply child failure、locale expected-vs-actual worktree paths及deferred locale不触发gate。
- [x] 5.3 验证RED expected来自source/tests/oracle，特别比较apply error后owner bytes/modes、runtime terminal状态、event order、exit code与raw output count0。
- [x] 5.4 最小实现显式`--apply`：冻结writes→全批次preflight→governance/preimage final check→structured local`git apply`→post-plan source/status gate；不commit、不push、不推进cursor、不调用Shopify。
- [x] 5.5 运行focused/temp-Git/black-box/differential转GREEN，mutation覆盖per-file直接写、first-write-before-later-error、skip-final-check、shell command、remote Git与false remote success claim。
- [x] 5.6 运行完整质量门与review后创建`feat(backfill): 实现本地安全回填`本地commit。

## 6. Dev snapshot JSON backfill

- [x] 6.1 Just-in-time审计`runDevJSONBackfillPlan`、`internal/devbackfill`与必要tests，冻结flags/required precedence、snapshot containment/tree scan、owner classification差异、semantic/apply、report/runtime与zero Git remote/Shopify边界。
- [x] 6.2 先写RED Rust/black-box tests覆盖neutral snapshot accepted/rejected、missing/unsafe/symlink/nonregular、dry/apply/preimage drift、human/JSON/runtime与removed surface；记录exact filesystem/process副作用。
- [x] 6.3 核对RED source/test/oracle一致性，无法确认的snapshot或owner行为不猜测并只隔离该case。
- [x] 6.4 最小接入`dev-json-backfill-plan`并复用parser/runtime/report与JSON semantic primitives，同时保留独立owner classifier和temp→rename apply；不把snapshot宣称为Shopify readback。
- [x] 6.5 运行focused/full Rust、Python black-box/differential转GREEN，验证zero Shopify、zero Git remote、owner bytes/modes/report hash与failure order。
- [x] 6.6 运行完整质量门与review后创建`feat(backfill): 接入开发快照回填`本地commit。

## 7. Evidence closure、teardown与完整验证

- [x] 7.1 先写RED/characterization report-runtime tests覆盖dry/apply/failure、产品固定Cannot Claim、runtime source claims exact order/first occurrence、remote_write=false、no raw child output/patch digest/author/email与zero Connector/Preview/Publish/Live claims。
- [x] 7.2 复用现有typed report writer与`Run::load`/manifest parity/artifact hash-size/terminal identity验证闭合evidence consumer；不新增source不存在的report字段、Cannot Claim或第二个evidence命令。
- [x] 7.3 Python teardown证明fake direct children reaped、temp files与in-memory patch input按source cleanup语义处理、normal path无残留；cleanup failure只保留safe terminal error与实际residue，不伪装rollback或追加来源没有声明的Cannot Claim。
- [x] 7.4 Fresh运行`cargo fmt --check`、strict Clippy、`cargo test --all-targets --all-features -- --test-threads=1`、全部Python black-box、全部Go/Rust differential、Python compileall与offline dependency/license metadata inventory，记录实际pass/fail/skip。
- [x] 7.5 Fresh运行OpenSpec current/1.10/1.7 strict、`git diff --check`和count-only brand/module/store/account/credential leak scan；扫描不读取`.env`且只输出计数。
- [x] 7.6 独立code/spec review达到C0/I0，列明未决source冲突与真实Git remote/Shopify/auth/Connector/Preview/Publish/Live/public release/LICENSE仍为`Cannot Claim`。
- [x] 7.7 仅在全部requirements实现验证且未决冲突不影响archive时执行OpenSpec native sync/archive/validate all并创建本地commit；不push、不merge、不创建PR/remote repository、不公开、不选择LICENSE或发布package。
