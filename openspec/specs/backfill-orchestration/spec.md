# backfill-orchestration Specification

## Purpose
定义 Shopify Theme Composer 如何把经过来源与范围确认的 deploy-side 或本地 snapshot JSON 变化规划回 source owners，并以默认 dry-run、local-only apply、结构化 evidence 和确定性安全门完成可审计的反向同步。

## Requirements

### Requirement: 唯一 backfill CLI surface 与解析顺序
系统 SHALL 在唯一 `shopify-theme-composer` binary 中提供 `backfill-plan`；该命令只公开 `--store`、`--root`、`--deploy-ref`、`--cursor`、`--run-id`、`--apply` 与 `--json`，默认 root=`.`、apply=false、json=false。`--store`、`--deploy-ref` 与 `--cursor` 按此顺序要求 raw nonempty；retired `--evidence-out`、removed `--base-ref`、legacy alias 与第二 binary MUST NOT 存在。

#### Scenario: required flags在runtime和Git前失败
- **GIVEN** 依次缺少store、deploy ref或cursor
- **WHEN** 用户执行`backfill-plan`
- **THEN** CLI以exit1失败、错误写入stderr、stdout为空，且不创建runtime、不启动Git或Shopify child

#### Scenario: help与removed surface不恢复compatibility
- **GIVEN** 用户请求`backfill-plan --help`，或传入retired/removed flag
- **WHEN** CLI完成Go-compatible flag解析
- **THEN** help以既定help-requested类别和exit1写stderr；removed surface以unknown flag失败，正式help只列当前flags

#### Scenario: Go FlagSet参数语义保持可观察一致
- **GIVEN** bool lexeme、repeated flag、option-looking scalar、first positional、lone dash与`--`组合
- **WHEN** CLI解析backfill参数
- **THEN** bool、last-wins、scalar消费与positional stop语义匹配已冻结Go行为，未知参数或非法值在任何runtime/Git副作用前失败

### Requirement: runtime与backfill report是结构化行为合同
系统 SHALL 在参数通过后创建 capability=`backfill-plan` 的本地 runtime，并把 plan report 注册为`backfill-plan.json`。Report wire order SHALL为stage、store、可选shopify_store、source_branch、source_commit、可选cursor_ref/cursor_commit、deploy_ref、commit_range、可选head_commit、apply、remote_write、accepted_paths、rejected_paths、semantic_diff_summary、可选path_provenance/artifact_excluded_paths、cannot_claim；`remote_write`恒为false。

#### Scenario: dry JSON返回report与runtime trace
- **GIVEN** cursor/deploy window可解析且用户传入`--json`但未传`--apply`
- **WHEN** backfill plan成功
- **THEN** stdout为单个machine-readable对象并包含report与`.runtime/backfill-plan/<store>/<run-id>` trace，exit0；owner files不变，runtime report/manifest可重新读取并通过hash/size校验

#### Scenario: human输出只陈述local事实
- **GIVEN** 同一成功dry plan未请求JSON
- **WHEN** CLI渲染human summary
- **THEN** summary包含store、cursor range、accepted/rejected count、apply=false、remote_write=false与runtime trace，不声称PR、cursor advance、Shopify readback、Publish或Live

#### Scenario: plan失败仍按已发生事实finalize
- **GIVEN** runtime已创建但后续Git、config、provenance或plan validation失败
- **WHEN** CLI完成failure finalization
- **THEN** exit为已冻结错误类别，terminal manifest标记failed并注册实际存在的安全report；raw child output、凭据、真实store数据与未验证事实不进入stdout/stderr/report/manifest

### Requirement: cursor window只接受first-parent内可审计来源
系统 SHALL把cursor与deploy ref解析为commit，要求cursor是deploy commit祖先且位于其first-parent chain，并按first-parent正序分析窗口。每个changed path MUST区分artifact lineage、可信Shopify operational commit/merge与unknown provenance；artifact吸收、保留operational delta、unknown与跨store lineage的结果 MUST保持可观察且确定排序。

#### Scenario: 有效窗口累计operational JSON
- **GIVEN** cursor之后存在一个或多个可信operational JSON变化，且后续artifact lineage未吸收这些变化
- **WHEN** 系统分析first-parent window
- **THEN** path provenance按path和commit顺序记录first operational base、semantic base、latest kind与retained状态，该JSON进入可分类候选集合

#### Scenario: artifact吸收与保留分开处理
- **GIVEN** operational path之后出现governed artifact merge
- **WHEN** artifact tree已吸收该变化
- **THEN** path进入artifact-excluded而不backfill；若deploy merge仍保留相对artifact parent的operational delta，则以artifact commit为semantic base继续规划

#### Scenario: 不安全cursor或provenance停止自动化
- **GIVEN** cursor非ancestor、非first-parent成员、lineage属于另一store、commit identity无法证明或provenance unknown
- **WHEN** 系统分析window
- **THEN** 结构性window错误停止plan；仅path级unknown provenance形成rejected/deferred decision，`--apply`不得猜测owner或继续写入

#### Scenario: Git raw bytes与caller cancellation不改变对象边界
- **GIVEN** `resolveCommit`成功stdout或NUL path含noncanonical/non-UTF-8 bytes，或caller在context-bound ancestry/lineage child运行时取消
- **WHEN** 系统执行cursor window分析
- **THEN** commit/path原始bytes作为单个structured argv和排序authority保留，只在machine wire安全投影；取消终止并reap已启动child、停止后续调用且不泄漏raw stdout/stderr

### Requirement: routine JSON path ownership分类保持确定
系统 SHALL先对theme-relative path执行已冻结的slash/clean安全检查，再按exact owner优先级分类：direct `locales/*.json`属于共享`overlays/locales/...`；`config/settings_data.json`、direct `sections/*.json`与`templates/**/*.json`属于store overlay root；app-owned路径、代码、其它文件、invalid path与unknown provenance属于`no_backfill`。

#### Scenario: store与locale owner映射
- **GIVEN** 中性候选包含`templates/index.json`、`sections/header.json`、`config/settings_data.json`与`locales/en.default.json`
- **WHEN** path classifier使用alpha-store配置
- **THEN** 前三者映射到`stores/alpha-store/...`且reason=`store json path`，locale映射到`overlays/locales/en.default.json`且reason=`shared overlay locale`

#### Scenario: code、app-owned与invalid path不自动映射
- **GIVEN** 候选是Liquid/JS、已冻结app-owned命名、absolute/NUL/outside path或不属于允许JSON集合
- **WHEN** classifier求owner
- **THEN** decision为rejected、target_bucket=`no_backfill`、target_path absent，并保留closed reason；不得创建overlay/store shadow

#### Scenario: deletion与mode不被静默应用
- **GIVEN** accepted-class path在deploy candidate中已删除、Git mode不受支持，或locale不是regular mode
- **WHEN** dry plan或apply读取candidate
- **THEN** path变为rejected并产生closed semantic/error summary；dry plan保留证据，apply整体失败且不删除owner

### Requirement: semantic plan使用冻结base、current与candidate
系统 SHALL 对routine JSON生成确定的semantic summary，并区分semantic equal、changed、no-op、written与blocked。Store JSON使用cursor/provenance semantic base、当前owner与candidate；locale使用composition冻结后的完整共享owner，不能以未materialize的shadow替代。

#### Scenario: 非重叠JSON变化合并到完整current owner
- **GIVEN** base、current owner与candidate均为有效JSON，current与candidate修改不重叠
- **WHEN** 系统规划semantic backfill
- **THEN** materialized content同时保留current-only与candidate-only变化，decision accepted、write_action=`written`且JSON pointers稳定排序

#### Scenario: 相同结果保持no-op
- **GIVEN** current owner已经等于期望semantic结果且mode不变
- **WHEN** 系统规划backfill
- **THEN** decision仍accepted但write_action=`no-op`，apply不重写bytes或mode

#### Scenario: ordered JSON与数值lexeme保持来源语义
- **GIVEN** current与candidate仅有对象key顺序、格式或等价任意精度number lexeme差异，或candidate含非重叠object增删与array替换
- **WHEN** 系统执行JSON reconciliation
- **THEN** 语义相等时逐字保留current并返回no-op；语义变化时保留current既有key位置、按candidate邻居插入新key、使用candidate array顺序，并返回排序后的RFC 6901 pointers

#### Scenario: JSON compatibility边界保持可观察一致
- **GIVEN** candidate含decoded后重复的object key、任意长度十进制指数、lone UTF-16 surrogate、string内invalid UTF-8 bytes或U+2028/U+2029
- **WHEN** 系统解析、比较或重新编码routine JSON
- **THEN** decoded重复key被blocked；等价大指数保持semantic no-op和current原字节；非法scalar/UTF-8按冻结replacement语义处理；重新编码的U+2028/U+2029使用JSON escape，且这些转换不得泄漏raw input bytes

#### Scenario: 深层JSON不因Rust caller stack提前终止
- **GIVEN** base、current与candidate是相同的10,000、10,001或10,002层nested array JSON
- **WHEN** 系统生成semantic plan
- **THEN** 三档均返回semantic no-op并逐字保留current，进程不得stack overflow；不得把whole-document scanner的深度常量误套到来源ordered-token路径

#### Scenario: locale current来自同一冻结materialization
- **GIVEN** direct locale的canonical owner存在、缺失或mode变化，而composition冻结结果包含、缺失或不同于该owner
- **WHEN** 系统冻结semantic current与target preimage
- **THEN** 只有同一governance commit的regular materialized file可作current；已有target与其bytes/mode不一致、冻结owner缺失或unsupported mode均blocked，store shadow与mutable dist不得替代

#### Scenario: 冲突或非法JSON阻断locale与apply
- **GIVEN** 三方JSON冲突、candidate/base/owner非法，或冻结materialized locale owner缺失/漂移
- **WHEN** 系统生成semantic plan
- **THEN** summary标记blocked/error；direct locale移入rejected，任何`--apply`全批次失败且其它planned owner也不写入

### Requirement: cursor apply是全批次preflight后的local-only变更
`backfill-plan` SHALL 默认dry-run。其`--apply` MUST在任何owner mutation前完成全部decision/semantic preflight、governance source stability与每个target bytes/existence/mode snapshot；执行前再次复验governance和全部preimages，再以结构化Git参数应用同一批冻结变更。Apply不得调用shell字符串、Git remote、Shopify、push、commit、PR或cursor mutation。

#### Scenario: successful local apply只修改accepted owners
- **GIVEN** 所有accepted writes通过preflight且preimage未漂移
- **WHEN** 用户显式传入`--apply`
- **THEN** 系统一次性应用冻结writes、保持`remote_write=false`、exit0；rejected/code/app-owned/deletion paths不变，Git status只包含planned owner paths

#### Scenario: target或source在prepare后漂移
- **GIVEN** 任一target bytes/existence/mode、source commit/worktree状态或locale governance在prepare与apply之间变化
- **WHEN** apply执行最终复验
- **THEN** 系统在mutation前失败，保留last known owner状态并给出可行动诊断；不得把部分写入、remote success或cursor advance写入evidence

#### Scenario: direct locale触发post-plan source gate
- **GIVEN** report包含accepted direct locale
- **WHEN** plan/apply结束前复验source与worktree changed paths
- **THEN** runtime start必须clean/attached、commit不得漂移，actual local changes必须exact等于written locale target集合；不含direct locale的deferred report不触发该写路径gate

### Requirement: dev snapshot JSON backfill保持独立本地入口
系统 SHALL在同一binary提供`dev-json-backfill-plan`，只接收store、root、snapshot、run-id、apply与json；snapshot必须是用户显式给出的本地theme root。该入口复用同一parser/runtime/report与JSON semantic primitives，但保留经审计的独立owner classifier和temp→rename apply流程；它不读取cursor lineage、不访问Shopify并保持remote_write=false。

#### Scenario: dev snapshot dry plan
- **GIVEN** neutral local snapshot含允许JSON与不允许文件
- **WHEN** 用户执行`dev-json-backfill-plan --store alpha-store --snapshot <root> --json`
- **THEN** report分别列出accepted/rejected paths、apply=false、remote_write=false，并写入`.runtime/dev-json-backfill/alpha-store/<run-id>`；owner files不变且Shopify/Git remote child count0

#### Scenario: snapshot path与filesystem object边界
- **GIVEN** snapshot缺失、不安全、含symlink或nonregular leaf
- **WHEN** dry plan或显式apply运行
- **THEN** 系统按已冻结precedence使全命令失败或reject单个path，不跟随已扫描到的symlink，也不把local snapshot说成Shopify readback

#### Scenario: dev snapshot apply保留source的preimage与failure-residue语义
- **GIVEN** 全部semantic preflight已完成，owner随后漂移，temp prepare失败，或顺序rename在后续target失败
- **WHEN** `dev-json-backfill-plan --apply`执行
- **THEN** 系统使用冻结snapshot bytes且不执行target preimage CAS；temp prepare失败时owner零rename并best-effort清理temp，后续rename失败时保留已完成的owner前缀且不伪造rollback。Runtime MUST标记failed且不得宣称remote success

### Requirement: evidence与Cannot Claim不越过本地边界
系统 SHALL为每个成功创建的backfill runtime记录来源、window、decision、semantic result、apply事实与closed evidence。产品report MUST保持固定的local/remote否定事实：automation未push/未创建PR、cursor未推进、deploy branch未更新、Live theme未改变、范围外remote变化未处理以及全部配置store rollout未完成。Runtime manifest的Cannot Claim是独立来源事实域，只记录remote未readback，以及实际观察到的source unavailable、dirty或detached，并按first occurrence去重；path/preimage/cleanup失败只进入terminal error与实际filesystem residue，不得被重写成来源没有声明的新Cannot Claim或虚构rollback。

#### Scenario: dry与apply共享remote否定事实
- **GIVEN** dry plan或successful local apply
- **WHEN** report和manifest finalization完成
- **THEN** 产品report保持同一固定否定vector且report与runtime均为`remote_write=false`；runtime manifest另按实际source prelude记录自己的Cannot Claim。Apply只把本地written/no-op事实升级，不产生Connector、Preview、Publish或Live claim

#### Scenario: runtime来源限制与产品限制不混域
- **GIVEN** runtime在clean、dirty、detached或source unavailable项目开始，或调用者给出重复/空白的runtime claim
- **WHEN** runtime终结并由consumer重读manifest与registered report artifact
- **THEN** runtime claims按remote-unreadback→source-unavailable→dirty→detached的实际观察顺序出现并以trim后first occurrence去重；产品report仍保持自己的固定vector。Consumer必须重验manifest parity、artifact hash/size、terminal status、capability/store/run-id与`remote_write=false`

#### Scenario: apply与cleanup失败只报告实际残留
- **GIVEN** cursor target preimage失败、local `git apply`失败、detached worktree cleanup失败，或dev snapshot后段rename失败
- **WHEN** runtime finalization完成
- **THEN** report不得宣称remote success、rollback或cleanup complete；runtime标记failed并保留safe error category/action，filesystem保留来源实际残留。Raw child output、patch bytes/digest、commit author/email不得进入report、manifest error或用户输出

#### Scenario: fake process不能升级真实证据
- **GIVEN** tests通过temporary PATH fake Git或冻结Go oracle运行
- **WHEN** backfill contract通过
- **THEN** 只能声明local plan/artifact/filesystem/process合同通过；真实Git remote、Shopify auth/theme、Connector canonical binding、browser Preview/Editor、Publish、Live与public release均为`Cannot Claim`

#### Scenario: 脱敏与来源审计
- **GIVEN** report、fixture、stdout/stderr、runtime与Git event log
- **WHEN** contract tests和count-only leak scan执行
- **THEN** 只出现中性store/domain/commit/content；原module、公司/品牌、真实store/theme/account、员工信息、凭据与raw child output count0，source locator仅以baseline SHA和相对路径记录
