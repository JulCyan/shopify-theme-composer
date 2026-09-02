# deploy-delivery-orchestration Specification

## Purpose
定义 Shopify Theme Composer 如何把已经验证的单店铺 composition artifact 转换为可审计的 deploy plan，并在显式确认后通过 Git lineage、Shopify GitHub Connector、Theme Check 与 readback 形成完整但不夸大的交付证据。

## Requirements

### Requirement: deploy CLI 参数、source class 与 dry-run 门

系统 SHALL只通过唯一高层`shopify-theme-composer deploy`入口接受下列workflow flags；不得提供旧binary alias、第二条高层deploy workflow、legacy deploy mode、bootstrap lineage开关或退休的兼容flags。同一binary还保留Plan可观察的`deploy-plan`与`deploy-lineage-merge`低层步骤；top-level help列出三者，但后两者不得被表述为完整交付入口。

| Flag | Type/default | Contract |
|---|---|---|
| `--root` | path `.` | project root，后续转为absolute clean path |
| `--store` | string empty | semantic required，必须是enabled registered store |
| `--source-class` | string empty | exact `dev|main|config|release` |
| `--feature-slug` | string empty | `dev|main`只能empty或`default`；`config|release`为空时从current source branch推导 |
| `--deploy-branch` | string empty | explicit canonical Connector branch；namespace不要求等于source class |
| `--dist` | path empty | empty=literal `<root>/dist/<store>`，不读取registry `defaults.distPath`；relative按root解析 |
| `--connected-root` | path empty | execute required；dry-run允许empty并以`<connected-root>`表示 |
| `--theme-check-mode` | string empty | exact `none|post|pre`；只有stop前被FlagSet Visit的显式empty拒绝，full normalized vector出现多于一次拒绝；stop后单个empty/bare只计数后忽略 |
| `--theme-check-config` | path empty | default `config/theme-check.deploy.yml`；显式值必须absolute |
| `--target-theme-id` | string empty | exact target selector，execute至少需ID或name之一 |
| `--target-theme-name` | string empty | exact target selector，ID优先 |
| `--target-connected-branch` | string empty | execute required；dry-run默认deploy branch |
| `--ops-purpose` | string empty | config/release neutral display purpose |
| `--confirm-live` | string empty | Live target必须exact等于resolved theme ID；非Live禁止 |
| `--run-id` | string empty | 先trim Unicode whitespace；empty时从UTC clock生成匹配regex `^[0-9]{8}T[0-9]{6}Z-[0-9]{9}$`的base candidate，collision后final selected ID可带下述decimal suffix |
| `--dry-run` | bool false | 强制不执行remote write |
| `--yes` | bool false | 唯一execute确认；缺失时effective dry-run |
| `--json` | bool false | 输出machine JSON |

Flag到effective value的normalization MUST逐字段冻结：`source-class,feature-slug,deploy-branch,theme-check-mode,theme-check-config,target-theme-id,target-theme-name,target-connected-branch,confirm-live,run-id`使用Go 1.26.4所带Unicode 15.0.0 tables的`TrimSpace`；`ops-purpose`在title conversion内先做同一trim；bool lexeme不trim。本文所有“Unicode whitespace/trim/case”均指这一冻结版本，不能直接委托给可能使用其它Unicode版本的Rust std tables。`store,root,dist,connected-root`保留raw bytes，不做全局trim：store按raw ID查询registry，root/dist按raw path解析。Connected root的blank语义分阶段：dry Plan只把raw exact empty替换为`<connected-root>`，whitespace-only是root下的literal relative path；execute在successful target list/Live gate之后才以同一TrimSpace判missing，nonblank仍使用raw path。Registry的store label/domain与Shopify list的name/role同样保留raw bytes。实现不得采用“所有string都trim”或“所有string都exact不trim”的统一策略。

Plan path resolution也逐byte冻结：root raw exact empty先变`.`，再`filepath.Abs`并`Clean`；dist raw empty变`Clean(<root>/dist/<store>)`，nonempty relative变`Clean(Join(root,raw))`，absolute raw不再Clean；connected root raw exact empty变sentinel `<connected-root>`，nonempty relative变`Clean(Join(root,raw))`，absolute raw同样不再Clean。因而whitespace relative与absolute path中可观察的dot segments不能由Rust统一canonicalizer改写；后续各consumer只按自己的Stat/path gate决定。

Dispatch在选择subcommand后 MUST先删除raw command args中每一个exact `--` token；因此`--`不保留Go终止flag的语义，删除后出现的flags仍可解析。随后deploy family复现Go `flag.FlagSet` contract：`-name`与`--name`均接受；string/path flag接受`=value`或紧随的一个token且即使该token形似option也作为value；bool flag bare出现即为true，也接受`=1|t|T|TRUE|true|True|0|f|F|FALSE|false|False`，其它bool lexeme拒绝，bare bool不消费后一个token；repeated scalar/bool last-wins；遇到first nonflag positional或exact `-`时停止并忽略它及全部后续tokens；stop前unknown flag或缺value失败。`theme-check-mode`例外地在上述删除之后、FlagSet parse之前扫描完整normalized argument vector，对exact `-theme-check-mode|--theme-check-mode`及其`=...`形态**只计数**；即使位于first positional/`-`之后，多于一次仍失败。Explicit-empty gate则只在FlagSet `Visit`确认该flag实际于stop前被解析时运行：stop前`--theme-check-mode=`失败、stop前bare missing value由FlagSet失败；stop后单个bare或`=empty`虽被count为1但被忽略，mode继续default `none`；stop后再出现第二个occurrence仍由full-vector count提前拒绝。不得把full-vector scanner升级成empty/value validator。

Effective dry-run MUST exact为`dry_run || !yes`。Dry-run仍执行runtime provenance与source branch gate及其`git fetch`，但MUST NOT调用Shopify target list、connected repository inspection、push、pull、Theme Check或任何远程写入。Execute必须显式提供target ID或name、connected branch与connected root，但保留下列exact validation/effect顺序。

Runtime前prefix MUST exact为：dispatch删除全部`--`→duplicate Theme Check mode full-vector count-only scan→FlagSet parse/Visit set→raw store exact-empty gate→source class TrimSpace/enum gate→仅Visit=true时explicit mode TrimSpace empty gate→load registry→raw store lookup/enabled gate→normalize feature slug并按class处理（只有omitted config/release在此运行preliminary branch child）→construct/validate deploy branch→runtime provenance三children→runtime fresh registry/path identity与mkdir。任何前项失败不得运行后项；尤其registry/load/theme-mode失败的preliminary count=0，不能把scoped branch child提前到registry authority之前。Nonempty invalid mode与relative config仍是本prefix之后的late Plan validation，不纳入此处。

`config|release`且normalized feature slug empty时有一个runtime前preliminary Git child：exact argv `git -C <root> branch --show-current`，使用无context short `Output`模式，stdin/stderr null、stdout capture、cwd不覆盖、parent env、无内部timeout/output cap且单次wait。它以Unicode 15.0.0 TrimSpace处理整个branch，要求prefix `<source-class>/`，再从suffix两端只trim`/`；derived slug只拒绝empty、`.`、`..`及任一ASCII `/\\ :~^?*[]`，允许internal dot、tab、其它Unicode whitespace与Unicode字符。显式slug以及`dev|main` preliminary count=0。成功推导后，runtime/source gate仍会再次执行各自branch/provenance命令，不能复用该结果或减少call count。

下表中的`provenance`是runtime前固定三项`rev-parse HEAD→status --porcelain→symbolic-ref --quiet HEAD`，`connected Git=5`表示identity的两项remote URL读取加head readiness的branch/status/HEAD三项均成功后才到达late failure；任一子步骤自身失败时只执行此前prefix：

Initial connected Git五项的exact order/process family为：`git -C <connected-root> remote get-url origin` CombinedOutput→`remote get-url --push --all origin` CombinedOutput→`rev-parse --abbrev-ref HEAD` CombinedOutput→`status --porcelain --untracked-files=all --ignored=matching` CombinedOutput→`rev-parse HEAD` stdout-only `Output`。五者使用`context.Background()`、structured argv、no cwd/env override、null stdin、无inner timeout/WaitDelay/output cap且single wait。最后HEAD只对stdout做Unicode 15 TrimSpace，success stderr被丢弃；trimmed result随后必须通过full lowercase SHA gate才能进入Plan。HEAD start/nonzero/cancel或noncanonical stdout使Plan construction停止且zero later child；不得换成CombinedOutput、移到identity/readiness之前、省略或复用其它HEAD观察。

| Request/failure | preliminary branch | provenance | new runtime dir/report | full source gate | Shopify list | connected Git | terminal phase |
|---|---:|---:|---|---:|---:|---:|---|
| duplicate scan/parse、raw store empty、source class、explicit-empty mode、registry load/store missing/disabled | 0 | 0 | no | 0 | 0 | 0 | pre-runtime error |
| dev/main slug constraint、explicit scoped slug导致的deploy branch invalid | 0 | 0 | no | 0 | 0 | 0 | pre-runtime error |
| omitted scoped slug branch detect/prefix/safety failure，或derived slug随后deploy branch invalid | 1 | 0 | no | 0 | 0 | 0 | pre-runtime error |
| unsafe run ID | conditionally 0/1 | 3 | no | 0 | 0 | 0 | runtime creation error before fresh registry load |
| explicit run ID collision | conditionally 0/1 | 3 | no new run dir/report | 0 | 0 | 0 | runtime creation error after fresh registry/path checks |
| dry nonempty invalid Theme Check mode或relative explicit config | conditionally 0/1 | 3 | yes/failed report | 1 | 0 | 0 | `plan-validation` |
| execute缺selector | conditionally 0/1 | 3 | yes/failed report | 1 | 0 | 0 | `target-identity-validation` |
| execute缺explicit target branch | conditionally 0/1 | 3 | yes/failed report | 1 | 0 | 0 | `target-connected-branch-validation` |
| execute selector/branch有效但connected root blank | conditionally 0/1 | 3 | yes/failed report | 1 | 1 | 0 | `connected-repository-identity` |
| Live target且nonempty invalid mode | conditionally 0/1 | 3 | yes/failed report | 1 | 1 | 0 | `live-theme-check-gate` |
| nonLive invalid mode，或任意通过Live mode gate后relative explicit config | conditionally 0/1 | 3 | yes/failed report | 1 | 1 | 5 | `plan-validation` |

Nonempty invalid Theme Check mode与relative explicit config都不得被“更早更安全”地移到runtime/source gate之前；只有explicit mode empty在runtime前拒绝。Unsafe/colliding run ID也不得在provenance prelude之前拒绝。以上所有local failure只停止本次deploy invocation及其尚未开始steps，不代表产品开发或其它slice终止。

High-level signal context的注册时点也是可观察边界：只有non-dry Plan成功构造后，CLI才以background parent注册`os.Interrupt|SIGTERM`并把该context交给executor；dry与全部pre-Plan路径不创建该context。Preliminary branch、runtime provenance、source initial gate、initial Shopify list及initial connected identity/head五项Git inspection均使用各自source-declared无context或`context.Background()`，不会因尚未存在的executor context取消；executor开始后的SourceCommit、source/target重验证及step children使用executor context，但`ValidateExecution`中的connected identity检查忠实保留内部Background例外，push step紧前的connected identity则使用executor context。不得为了统一Rust lifetime而提前注册一个global context或把所有call sites改成同一context。Cancel/signal只影响当前deploy invocation及其direct children，不表示终止其它产品开发slice；本change不声称pre-Plan graceful cancellation或descendant cleanup。

Executor `SourceCommit(ctx)`的process contract独立冻结：exact argv `git -C <adapter-root-or-dot> rev-parse HEAD`，使用传入executor context、stdout-only `Output`、structured/no cwd/env override、null stdin、无inner timeout/WaitDelay/output cap且single wait，成功stdout做Unicode 15 TrimSpace、成功stderr丢弃。Before/after call count与fallback按serial requirement；start/nonzero/cancel返回error，after error/empty回退before，noncanonical success只在report safe projection变为required sentinel。不得复用source gate CombinedOutput runner、用project/connected root替代adapter root、增加timeout或让stderr污染SHA。

内部步骤CLI也属于machine contract：

`deploy-plan`与`deploy-lineage-merge`各自使用独立source-compatible Go FlagSet parser，但进入它们之前仍经过global dispatch删除args中全部exact `--` token。两者都保留first positional或lone `-`停止flag parse且不检查剩余positionals、repeated flag last-wins、string flag吞下option-looking next token作为value；`--json`支持bare true及Go `ParseBool` exact 12 lexemes `1|t|T|TRUE|true|True|0|f|F|FALSE|false|False`，其它值parse error。Parser/required failure发生在runtime/provenance/evidence/Run之前。Approved retired divergence仍成立：`--evidence-out`不注册，bare、empty、nonempty及equals form都在FlagSet parse时作为unknown flag失败；不得为兼容source parser而恢复shim。

Low-level required scalar gate只比较raw exact empty，不TrimSpace。`deploy-plan`只要求raw `store`与`out`非empty；whitespace-only会继续到`beginRuntime` provenance/runtime validation或creator，而不能在parser gate归零副作用。`deploy-lineage-merge`只要求raw `store,dist,connected-root,expected-branch,artifact-evidence,expected-parent,run-id`非empty；whitespace-only `run-id`通过后由`beginRuntime` trim成empty并生成runtime ID，whitespace-only `expected-branch`先创建runtime并执行ReadEvidence/conditional ValidateReport/unconditional second Load，只有进入lineage Run后才由branch trim gate失败；whitespace-only `readback-base`不是exact empty，故不默认expected parent并在Run的late commit identity gate失败。其它required scalar也必须按各自真实consumer顺序失败；不得共享高层normalized-string validator或把所有whitespace error前移。

- `deploy-plan`自调用exact接受`--store <store> --root <root> --out <dist> --run-id <run-id> --json`；store/out按上述raw exact-empty gate必填。
- `deploy-lineage-merge`自调用exact接受`--store <store> --root <root> --dist <dist> --connected-root <root> --expected-branch <branch> --artifact-evidence <exact-run-report> --expected-parent <M0> --readback-base <D0> --run-id <run-id> --json`；除readback base可默认expected parent外，其余七项按上述raw exact-empty gate必填，bootstrap flag不存在。Default有late timing：CLI先用raw flag（omitted即empty）初始化early Report，只有artifact evidence/runtime全部通过并实际进入lineage `Run`后，empty readback base才默认expected parent；此前evidence/load/validation失败的report必须仍为empty，不能在parse阶段提前默认。Evidence/load side-effect与error precedence exact为`deployplan.ReadEvidence`（其内部只要求first loaded manifest status succeeded，不检查dirty/detached/source nonzero）→仅其success才额外`ValidateReport`→无论前两者结果都exact一次second `runartifact.Load(deploy-plan,store,run-id)`；second Load error只在此前evidence error仍nil时成为first error。其后才按first-error gate检查**second** manifest succeeded/clean/attached、artifact output与`--dist` absolute-clean parity并调用Run。Read/validate failure不得short-circuit second Load，Load failure不得覆盖更早evidence error；40个zero source commit仍可通过该gate并作为full lowercase SHA进入lineage Run，不能增加nonzero precheck。任一gate failure Run call=0且early report的raw omitted readback base仍empty。
- 自调用argv[0]优先使用当前executable absolute path；无法取得时fallback exact为`shopify-theme-composer`。不得通过shell或另一launcher执行。

#### Scenario: low-level FlagSet与raw-empty side-effect timing
- **GIVEN** 两个low-level command覆盖global exact-`--` removal、first positional/lone `-` stop、repeated last-wins、option-looking scalar value、JSON bare/12 bool/error；每个required scalar另覆盖exact empty与whitespace-only
- **WHEN** fake runtime/evidence/lineage seam记录provenance、new runtime、ReadEvidence、second Load与Run counters
- **THEN** parse或exact-empty required failure全部counter0；whitespace deploy-plan store/out进入后续真实consumer；lineage whitespace run-id创建auto-ID runtime，whitespace expected-branch在runtime+evidence+second Load后进入Run才失败，whitespace readback-base不default且在Run late identity失败。TrimSpace-required、positionals rejection、first-wins、option-looking reparse、non-Go bool、恢复evidence-out或统一early failure mutants失败

两项low-level direct invocation都属于正式可观察surface：`--json`时stdout是report fields与runtime trace fields合并后的single two-space JSON object及一个final LF；operation/runtime失败仍尽可能输出该对象并返回nonzero。`deploy-plan`只允许local composition/materialization与`.runtime/deploy-plan/<store>/<run-id>/...`evidence写入；`deploy-lineage-merge`只允许connected worktree的local Git object/index/merge mutation与`.runtime/deploy-lineage/<store>/<run-id>/...`evidence写入。二者都不得fetch/push Shopify/Git remote或调用Publish。高层executor可在memory捕获combined output以确认process结果，但不得把raw child output复制到diagnostic；成功后必须从exact runtime run重载、验证registered report，不能把child stdout当authority。

Source class规则有三层独立authority，不能统一成一个safe-slug validator：

- `dev`与`main`的feature slug固定为`default`，`feature_slug_source=default-feature-slug`；expected source branch分别为`dev`与`main`。
- `config`与`release`在未显式给slug时按preliminary child及其较宽derived grammar取得slug，`feature_slug_source=source-branch`；expected source branch exact为`<class>/<derived-slug>`。显式feature slug只做Unicode 15.0.0 TrimSpace且不单独运行derived validator，`feature_slug_source=explicit-feature-slug`；它仍须能通过后续source gate。
- 自动deploy branch exact为`deploy/<source-class>/<store-code>/<feature-slug>`；`store-code`是store ID最后一个`-`分段的小写值。
- 自动或显式deploy branch都须符合`deploy/<namespace>/<store-code>/<branch-slug>`四段grammar；后三段各自必须为nonempty ASCII `[A-Za-z0-9_-]+`、非`.`/`..`、无NUL/leading-trailing Unicode whitespace/slash/backslash或`:~^?*[`，且store-code必须匹配selected store。显式branch允许cross-namespace Connector binding，其末段不要求等于feature slug；因此derived/explicit feature slug可含dot或Unicode，只要另有strict explicit deploy branch且source gate exact通过。

#### Scenario: 未确认自动降级为dry-run
- **GIVEN** valid registered store、source branch与flags，但没有`--yes`
- **WHEN** 执行`deploy`
- **THEN** 产生`remote_write=false` plan并运行source branch gate，Shopify、connected repository与remote write调用数均为0

#### Scenario: execute identity prerequisites
- **GIVEN** `--yes`但依次缺target selector、declared connected branch或connected root
- **WHEN** 执行`deploy`
- **THEN** 在对应validation phase失败，零Shopify push/pull、零Git push且不得输出成功plan/report

#### Scenario: source class与slug precedence
- **GIVEN** `dev|main|config|release`、derived dot/Unicode slug、explicit slug及automatic/explicit deploy branch组合
- **WHEN** 构造plan
- **THEN** fixed/derived/explicit三层规则、expected source branch、feature slug source与deploy branch逐项成立；strict branch不错误收窄较宽feature slug，也不强制显式branch末段等于feature slug

#### Scenario: compatibility flags不存在
- **GIVEN** 旧environment/base-ref/deploy-ref/preserve/delivery/bootstrap flag或旧deploy command alias
- **WHEN** CLI parse
- **THEN** 返回unknown flag/command，零project/Git/Shopify side effect

#### Scenario: Go-compatible parser edges
- **GIVEN** repeated scalar/bool、12种explicit bool、option-looking string value、first positional、exact `-`及被dispatch删除的`--`
- **WHEN** deploy family parse
- **THEN** last-wins、bare/explicit bool、value consumption与stop/delete行为逐项符合本requirement；Clap默认的duplicate rejection、`--`终止或option-looking value rejection均不得泄漏

#### Scenario: Theme Check mode full-vector count不等于explicit parse
- **GIVEN** valid stop前flags后放置first positional或exact `-`，其后分别跟单个`--theme-check-mode=`、单个bare mode、两个mode occurrences；control把empty或bare放在stop前
- **WHEN** duplicate scan、FlagSet parse与Visit-based explicit-empty gate运行
- **THEN** stop后单个occurrence被忽略并采用default none，两个仍duplicate fail；stop前empty explicit fail、stop前bare missing-value parse fail。Full-vector-empty validator或只扫描parsed-prefix的mutants失败

#### Scenario: field-specific trimming
- **GIVEN** 前后含Unicode whitespace的semantic strings、paths、store ID及raw list name/role
- **WHEN** parse、registry lookup、target request与plan construction
- **THEN** 仅本requirement列出的semantic fields被trim；path/store/list bytes保持raw；dry whitespace-only connected root解析为literal relative path，execute才判missing，nonblank spaced path不被改写

#### Scenario: validation order保留runtime与call count
- **GIVEN** execute依次在runtime前参数、selector、declared branch、connected root失败
- **WHEN** 使用neutral fake Git/Shopify运行
- **THEN** 第一类无runtime；中间两类有failed runtime且list=0；root缺失有failed runtime且list=1；全部push/pull/Publish=0且不把这些local failure误报为流程整体终止

#### Scenario: pre-runtime validation exact prefix
- **GIVEN** duplicate/parse、empty store、invalid class、explicit-empty mode、registry load/missing/disabled、dev slug、omitted scoped branch、deploy branch与unsafe run ID逐点失败的cross-product
- **WHEN** deploy family启动
- **THEN** fake log严格符合本requirement prefix；registry前失败preliminary=0，只有omitted scoped slug到达该点才=1，deploy branch通过后才有provenance=3，任何实现都不能提前spawn、load、mkdir或复用child

#### Scenario: Plan前后context边界
- **GIVEN** injectable caller cancellation分别发生在initial list/connected inspection、executor validation、push前target/identity与step child
- **WHEN** 不发送真实OS signal而通过context seam观察
- **THEN** pre-Plan与ValidateExecution background例外不继承executor cancel；Plan后ctx-aware children被取消且单次reap，不能提前注册global signal context或把background例外统一改写

#### Scenario: lineage readback base late default
- **GIVEN** direct lineage省略`--readback-base`，artifact evidence依次在load/validate前失败或成功进入lineage Run
- **WHEN** runtime尽可能写early/final report
- **THEN** Run前failure的`readback_base`保持empty；只有进入Run后才等于safe-projected expected parent，parser-level eager default mutant失败

#### Scenario: ReadEvidence first manifest与lineage second Load provenance分层
- **GIVEN** 同一run在first `ReadEvidence`时manifest status succeeded但dirty/detached分别为true，并在second Load前由hook修复为clean/attached；反向control在first时clean/attached、second时漂移为dirty/detached；另有source commit为40个zero
- **WHEN** direct `deploy-lineage-merge`执行两次Load flow
- **THEN** first dirty/detached不在ReadEvidence拒绝，修复后second gate可继续；反向漂移只在second gate失败且Run 0；zero source不被新增nonzero gate前移，继续到lineage现有Git/source行为。把clean/attached/nonzero gate提前进ReadEvidence、缓存first manifest或跳过second Load的mutant失败

### Requirement: authoritative source branch gate 与重验证

每次deploy（含dry-run）MUST在composition、target resolution与connected repository mutation前按以下顺序建立`SourceBranchGate`；scoped omitted slug的preliminary branch child不代替第1步：

1. `git -C <root> branch --show-current`的whole output经frozen Go Unicode 15 TrimSpace后必须逐byte等于expected branch；
2. `git -C <root> fetch origin <expected>`；scoped `config/*|release/*`同一fetch还包含`main`；
3. 在nonserialized memory gate中冻结`HEAD`与`origin/<expected>`的trimmed command output；普通dev/main只要求二者逐byte相等，不新增full-SHA regex；
4. `git status --porcelain --untracked-files=all`必须empty；
5. `git rev-list --left-right --count HEAD...origin/<expected>`的trimmed output再按Unicode 15 `strings.Fields`拆成exact两项，每项用Go `strconv.Atoi` target-int signed decimal grammar解析且numeric值都必须0，同时HEAD等于origin head；因此`+0\t00`、`-0`或Unicode whitespace separators可pass，literal bytes `0 0`不是合同；
6. scoped source额外冻结`origin/main`并要求`git merge-base --is-ancestor origin/main HEAD`成功；scoped Plan/revalidation另要求该`main_head`为full lowercase SHA。

Source gate中所有Git command捕获combined output并使用typed argv，但忠实保留source的process边界：stdin不继承，cwd不覆盖，继承parent environment，只受传入context约束，不额外设置non-interactive env、WaitDelay、output cap或内部timeout，并单次wait/reap；高层CLI传入background context，因此本gate不能声称bounded network duration。Raw combined output仅在当前process内作为tainted bytes解析branch/SHA/status/count/ancestry exit；完整memory gate保留trim后的`current_branch,head,origin_head,main_head`用于source-compatible equality、status与fresh/frozen revalidation，但不得直接进入gate JSON、error、runtime、stdout或stderr。该限制不得被connected workflow的timeout合同悄悄改写。

上述source-gate `gitOutput` family对branch、fetch、HEAD、origin HEAD、status、rev-list以及scoped main HEAD的每份whole CombinedOutput都先应用同一frozen Unicode 15 TrimSpace；fetch的trimmed success bytes随后不用，whitespace-only status因此视为clean。Divergence parser在rev-list child完成后才做Fields/`Atoi`：signed leading sign、leading zeros与negative zero按Go target-int接受，positive/negative nonzero形成对应numeric evidence并最终diverged；missing/extra fields、nondigit或target-int overflow为parse error。不得用ASCII split、unsigned parser、literal `0 0`比较或arbitrary precision消除source overflow。

Persisted Gate JSON是上述memory gate的closed safe projection，MUST包含`expected_branch,current_branch_matched,origin_ref,head_identity_kind,head_matches_origin,worktree_clean,ahead_count,behind_count,status`，并按下列规则使用optional字段：

- `current_branch?`只在raw current branch逐byte等于validated expected branch时写入，值固定复用`expected_branch`；wrong-branch或branch child error时omit，不能写raw mismatch；
- `head?`与`origin_head?`各自只在对应memory value匹配40位lowercase hex时写入。`head_identity_kind` exact为`canonical-pair|noncanonical-pair|unavailable`：两者都为canonical时用第一类，只要两者均成功读取但任一noncanonical则用第二类，尚未同时成功读取则用第三类；equal non-SHA因此保留`head_matches_origin=true,head_identity_kind=noncanonical-pair`而不持久化两份raw值；
- scoped gate另包含`main_origin_ref`与`main_ancestor`；`main_head?`同样只在full lowercase SHA时写入，另以`main_head_canonical=true|false`区分validated SHA与已读取但noncanonical。尚未读取main时这四个optional字段均omit；
- Status exact为`passed|wrong-branch|dirty|diverged|needs-main-sync|error`；scoped main ancestry失败保留actionable `NEEDS_MAIN_SYNC`类别。Error与revalidation failure只允许fixed category、validated expected/origin ref、safe booleans/counts/identity kinds及已验证full SHA，不能格式化raw branch或noncanonical identity。

Execute在artifact-lineage step与push step之前 MUST分别重新执行完整memory gate，并要求fresh gate仍passed且memory-only `head,origin_head,main_head`逐byte等于frozen gate。重验证失败停止当前deploy，尚未开始的steps标记skipped；persisted evidence只写上述safe projection与`matched|drifted|unavailable`，不得为解释漂移泄漏raw frozen/fresh value；不得自动pull、merge或修复source branch。

#### Scenario: dirty包含untracked
- **GIVEN** expected source branch存在任一tracked或untracked change
- **WHEN** source gate运行
- **THEN** status=`dirty`，artifact/target/connected/remote steps均为0

#### Scenario: scoped source缺main祖先
- **GIVEN** current config/release branch与自身origin一致，但不包含fresh `origin/main`
- **WHEN** source gate运行
- **THEN** status=`needs-main-sync`并返回`NEEDS_MAIN_SYNC`行动建议，不自动rebase/merge/pull

#### Scenario: build后source移动
- **GIVEN** frozen gate passed，但artifact-lineage或push前HEAD/origin/main任一身份变化
- **WHEN** execute重验证
- **THEN** 对应step failed、后续skipped、零新增remote push，并仅保留safe drift status及已验证full SHA；noncanonical frozen/fresh raw身份不持久化

#### Scenario: source gate tainted identity安全投影
- **GIVEN** fake current branch或HEAD/origin output分别含synthetic credential sentinel，覆盖wrong-branch、equal non-SHA、diverged与child error
- **WHEN** memory gate比较、Plan投影、重验证与failure finalize
- **THEN** source-compatible call order/equality/status仍成立；matched current branch只投影validated expected branch，canonical SHA可保留，noncanonical identity只投影kind/match状态；sentinel及其trim/raw digest在error、Plan、report、runtime与stdout/stderr中count=0

#### Scenario: source gate whole-output trim与signed count grammar
- **GIVEN** branch/head/status/count fake outputs覆盖ASCII与Unicode15边界whitespace，count覆盖`+0\t00`、`-0`、positive/negative nonzero、missing/extra、nondigit及target-int overflow
- **WHEN** source gate运行
- **THEN** whole-output TrimSpace先统一发生，Fields exact2与Go Atoi numeric gate在rev-list child后执行；zero variants pass，nonzero diverged，shape/parse/overflow error，literal-`0 0`、ASCII-only或u64 parser mutants失败

### Requirement: deploy Plan JSON、ordered steps 与声明边界

Plan MUST使用snake_case、two-space JSON与one final LF；`project_root`、connected fetch/push URLs及内部artifact/lineage state不得序列化。External Git/Shopify child的unclassified/diagnostic stdout/stderr均视为可能含credential的tainted bytes，只能在当前process内解析，不得原样或经trim/hash后进入Plan、runtime manifest/report、step summary/evidence、stdout、stderr、diagnostic或error interpolation。Connected remote URLs同样只能在nonserialized secret-bearing value中用于exact equality/CAS。由artifact/lineage/readback requirement明确声明的Git object/archive/theme bytes是governed typed payload，可按各自合同产生artifact/root/input hash，不得与diagnostic channel混用。Theme Check raw version/text/JSON与offense check/message仍受更严格专用硬边界：它们可在memory内用于identity、parser与exact ratchet，但不得持久化原文或raw digest；只允许下述safe projection。

所有Plan/lineage/workflow/runtime/error共享一个closed allowlisted extraction，不能以credential keyword heuristic决定是否放行：

- validated expected/deploy branch可持久化；child current branch只有逐byte等于该validated expected value时才能通过复用expected value投影，否则required field用exact sentinel `<unavailable-or-mismatched>`、optional field omit；
- Git commit identity child value只有匹配ASCII `^[a-f0-9]{40}$`时才能进入SHA字段、后续child argv、evidence或error，SHA-256 hash字段则必须匹配`^[a-f0-9]{64}$`；已验证branch ref只能按validated deploy branch重新构造为`origin/<deploy-branch>`，不能复用child bytes。Source gate仍以memory-only raw完成source-compatible equality/frozen-fresh revalidation，不因serialization projection增加regex gate；其它child-derived identity在将被再次放入Git/self-command argv或成为governed commit前必须先classify，noncanonical时以fixed `noncanonical-git-identity`安全差异停止当前step，不能把raw跨process传递。Required identity/hash field在非canonical/读取失败时用exact sentinel `<unavailable-or-noncanonical>`，optional field omit，并以`matched|drifted|unavailable|noncanonical` safe status说明；
- child conflict/diff path只有valid UTF-8、非empty/absolute，且无NUL/LF/backslash、POSIX clean后逐byte不变、至少两段、首段属于`assets|blocks|config|layout|locales|sections|snippets|templates`，每段非empty/dot/dotdot/dot-leading且ASCII-lower后不是`node_modules|cache|tmp|logs|log`时可持久化或进入后续Shopify argv。其余path只能增加`conflict_paths_withheld=true|readback_paths_withheld=true|deploy_delta_paths_withheld=true`或safe count，不能写raw；若该path将成为跨low-level report的readback authority，lineage在完成原Git diff后以fixed `noncanonical-readback-path`失败，high-level不得用缩水集合继续push/readback。Push deploy-delta path仅是evidence，不进入argv：它按raw nonempty NUL entries计算`deploy_delta_path_count`与`deploy_content_changed`，持久化canonical sorted subset并设置withheld，而不因unsafe-only/mixed evidence path额外阻断原push flow；
- ordinary process evidence只允许safe process family/category、可用exit status、固定remote name `origin`、上述status、validated SHA、numeric count及canonical path。Summary、stop reason与error必须由fixed category/context/action构造，不能调用格式化raw child output的source helper。

Credential hard boundary对少数source会直接复用的noncanonical child identity形成approved early-stop divergence；normal full-SHA路径仍保持后文exact order。下列token在首次成为下一child argv前统一要求ASCII `^[a-f0-9]{40}$`，failure使用fixed category、zero next-child且raw/trim/digest count=0：

| producer | source会复用到 | Rust gate后才允许 |
|---|---|---|
| first-parent `rev-list` field | `show --format=%B` | inspected commit |
| lineage/theme-tree `ls-tree` oid | `cat-file blob` | blob oid |
| artifact `hash-object -w` stdout | `update-index --cacheinfo` | blob oid |
| artifact `write-tree` stdout | `commit-tree`（source epoch child仍先按source顺序运行且不接收tree） | artifact tree oid |
| native merge `write-tree`或`rev-parse HEAD` stdout | tree inspection/parents/trailer children | candidate/merge commit oid |
| governed readback `ls-tree` oid | `cat-file blob` | blob oid |

Source在这些malformed fake-output case仍可能spawn下一child；Rust为用户credential不跨process的硬要求提前停止，这是仅限tainted malformed output的approved security divergence，必须在differential normalization显式列出，不能用来掩盖canonical路径call/order差异。停止前已经写入的blob/tree/index/native merge residue不回滚，并继续受lineage Cannot Claim约束。

字段按下列顺序和omit规则稳定输出：

1. `store,source_class,feature_slug,feature_slug_source`
2. optional `source_branch_gate`
3. `deploy_branch,dist_root,connected_root`
4. `theme_check_mode,theme_check_config_path`
5. `requested_target,target_resolution`
6. optional `target`
7. `binding_matched`
8. optional `readback_paths`
9. `steps,remote_write,requires_confirm,live_write,publish_invoked,cannot_claim`
10. optional `deploy_ref,remote_deploy_ref,connected_head_before`
11. `run_id`

Dry-run MUST设置：target resolution为`error/target resolution not executed in dry-run`、target absent、binding false、remote/requires-confirm/live false、publish false、connected root未提供时为`<connected-root>`、deploy ref与remote deploy ref默认`origin/<deploy-branch>`。它不得把declared target/Connector信息伪装成readback。

基础step order exact：

1. `deploy-branch-sync`
2. `artifact`
3. `artifact-lineage-merge`
4. `push`
5. `readback`

`pre` Theme Check插在lineage与push之间；`post` Theme Check追加在readback之后；`none`不生成Theme Check step。每个step MUST包含`id,command,remote_write,required,summary`，execution report另带`status,evidence`。Command始终是structured argv，不得通过shell字符串执行：

- sync：`git -C <connected-root> pull --no-rebase --no-edit origin <deploy-branch>`
- artifact：当前`shopify-theme-composer deploy-plan --store ... --root ... --out ... --run-id ... --json`
- lineage：当前`shopify-theme-composer deploy-lineage-merge`及exact store/root/dist/connected/branch/evidence/parent/readback-base/run-id flags
- push placeholder：`git -C <connected-root> push origin <deploy-merge-sha>:refs/heads/<deploy-branch>`；只有executor实际进入push iteration且governed commit nonempty时，才为该iteration与top-level execution step替换为governed full SHA。Lineage成功不得提前改写未来step，因此pre Theme Check先失败时top-level push command仍必须是placeholder；嵌套`report.plan.steps`始终保留placeholder
- readback initial Plan argv exact为`shopify theme pull --store <requested-shopify-store> --theme <theme-identifier> --only <deploy-merge-readback-paths> --path <temp-readback> --force`；Plan构造时paths参数为空必须保留这一个literal `--only` placeholder，不能omit、展开为空或预先发明actual path。`<theme-identifier>`的value precedence exact为resolved `plan.Target.ThemeID` nonempty→requested target ID→requested target name→literal `<resolved-target-theme-id>`。Lineage完成时只把nonempty `plan.ReadbackPaths`带入working/nested Plan fields；直到executor实际进入readback iteration，才以同一store/theme/path/temp/force顺序重建该iteration及top-level execution command，并按report payload order为每项生成repeated actual `--only <path>`。若push或任一pre-readback gate先失败，top-level readback command MUST仍保留initial placeholder。嵌套`report.plan.steps`始终保留initial placeholder，不得在Plan阶段套用writer union、把actual argv反写进Plan或在consumer阶段排序/去重。Sync lineage identities/flags按source更新嵌套Plan是唯一相邻例外，不授权后续command mutation
- Theme Check声明模板：`shopify theme check --path <dist> --config <config> --fail-level error --no-color --output text`；它是Plan中冻结的canonical command，不是最终child argv

Plan `summary`不是自由文本，按step ID/mode逐byte固定：

- `deploy-branch-sync`: `Synchronize the connected deploy branch with native git pull`
- `artifact`: `Materialize and validate the deploy-ready Shopify theme artifact`
- `artifact-lineage-merge`: `Create the governed artifact commit and native two-parent deploy merge`
- `push`: `Push the exact governed deploy merge SHA with a non-force refspec`
- `readback`: `Pull scoped Shopify theme paths and compare exact governed bytes`
- pre `theme-check`: `Run Shopify Theme Check against the exact governed deploy candidate before push`
- post `theme-check`: `Run Shopify Theme Check against the exact governed deploy commit after readback`

Plan initial `cannot_claim` vector逐项逐byte、按下列顺序exact，不能使用company/store-count专属文案或“至少包含”式open schema：

1. `deploy branch push has not been executed`
2. `Shopify Connector readback has not been executed`
3. `Shopify theme push or publish has not been executed`
4. `all configured store rollouts have not been completed`
5. `Shopify connected branch is operator-declared and not independently read from Shopify`
6. `OpenSpec-native evidence finalization has not been completed`
7. `runtime path preflight does not bind subsequent directory creation or mutation to the validated root`

前六项属于execution state base；第七项是本change明确保留source filesystem timing的全局runtime safety suffix，每个成功创建runtime的Plan/report/manifest Finish都保留。Execution阶段只可按后文closed state/conditional limitation reducer替换前六项，不能删除该suffix或append临时child文本。这是truthful evidence divergence，不改变source filesystem mutation行为。

#### Scenario: three Theme Check orders
- **GIVEN** mode `none|pre|post`
- **WHEN** serialise plan
- **THEN** step IDs与位置exact符合上述序列，且仅push标记remote_write=true

#### Scenario: initial push/readback placeholder与theme identifier precedence
- **GIVEN** Plan分别有resolved target ID；无target但requested ID；仅requested name；三者均empty，并让initial paths empty；另在lineage后注入payload-order actual paths，且pre Theme Check text child在push前失败
- **WHEN** 构造initial Plan及executor的push/readback step command
- **THEN** 四个initial readback command的theme value依次为resolved ID→requested ID→requested name→`<resolved-target-theme-id>`，都exact含单个`--only <deploy-merge-readback-paths>`与末尾`--path <temp-readback> --force`；lineage只保存paths，readback iteration开始后才按payload order替换top-level command为repeated actual `--only`。只有push iteration开始时才把该top-level command的refspec换成governed SHA，pre Theme Check失败则push与readback都保留top-level placeholder；嵌套Plan始终保持两项initial placeholder。Initial empty/actual-path、name优先于ID、placeholder省略、lineage时提前mutation或consumer排序/去重mutant失败

#### Scenario: no shell execution
- **GIVEN** root/branch/theme包含可作为shell metacharacter的数据
- **WHEN** plan渲染human命令并执行fake adapter
- **THEN** display可以quote但child收到原始单个argv，无shell expansion或额外process

#### Scenario: dry-run exact machine evidence
- **GIVEN** neutral fake Git source gate与synthetic store
- **WHEN** `deploy --dry-run --json`
- **THEN** stdout逐byte等于tracked fixture，Shopify/connected calls为0，dynamic root与SHA仅按批准字段normalize

#### Scenario: credential-bearing remote URL不泄漏
- **GIVEN** fake connected fetch/push URL含synthetic userinfo与token且两者分别match或mismatch
- **WHEN** plan、execute、failure与diagnostic输出
- **THEN** internal exact comparison仍成立，但secret及其URL/digest在stdout、stderr、runtime tree与machine JSON中count均为0；mismatch只输出safe status与actionable generic error

#### Scenario: external child output全局视为tainted
- **GIVEN** source gate、connected pull/fetch/push、target list与readback fake分别把synthetic credential sentinel写到stdout/stderr并success、nonzero或cancel
- **WHEN** parser、step report、top-level error与runtime finalize运行
- **THEN** 只保留本requirement允许的safe category/exit/parsed facts；raw、trimmed raw与raw digest在全部用户可见及persisted bytes中count=0

### Requirement: deploy artifact materialization 与 governance

Artifact step SHALL以`CompositionPurpose::Deploy`重新读取registry/source/store/overlay authority，禁止review intent，并要求evaluation deliverable。它 MUST使用现有transactional replacement materializer写入exact dist root，随后重新扫描完整theme tree并冻结`theme-tree-sha256-v2` root hash、regular file bytes/modes、allowed roots、control-file leaks与composition evaluation。

Low-level `deploy-plan`在creator返回后 MUST无论creator success/failure都执行post-build source stability join。若runtime initial manifest为clean且attached，则以同一无context `InspectSource`三子命令policy重新读取commit/dirty/detached，要求commit等于initial、仍clean且attached；任一drift或reinspect error与creator error join，随后仍尽可能写report并把manifest finish为failed。Artifact可能已由creator committed/published，stability failure不得回滚或把该事实改成unpublished。若initial manifest已dirty或detached则exact跳过post-build child count=0，不把原本Cannot Claim升级成假稳定性证明。

Deploy artifact report使用closed schema，field order exact为`store,shopify_store?,store_status?,source_root,store_root,output_root,overlay_jsons,registry_stores,allowed_root_dirs,theme_root_dirs,overlays_enabled,overlays_root?,overlays_manifest_id?,overlays_mode?,overlay_file_count,overlay_files,overlay_evaluation,overlay_governance,artifact_root_algorithm,artifact_root_sha256,control_file_leaks,artifact_published,cleanup_warning?,remote_write,runtime_root?,report_path?`。只有`shopify_store|store_status|overlays_root|overlays_manifest_id|overlays_mode|cleanup_warning|runtime_root|report_path`八项使用empty-value omit；其余字段即使为false、zero、empty或null collection也必须存在。不得添加unknown field、改变顺序或把optional规则扩散到其它字段。

Artifact producer的副作用顺序也是合同。`CreateWithOptions` exact为materialize→构造partial report→读取artifact root的top-level `theme_root_dirs`→进入governance producer。`theme_root_dirs`使用source `os.ReadDir(root)`语义：按entry name raw bytes做lexical sort，只查看top-level，并只追加`DirEntry.IsDir()==true`的raw name；symlink-to-directory不follow且与regular/special entry一样排除。Unix non-UTF8 directory name作为raw Go string留在Report value中，machine JSON marshal时按Go `encoding/json`把invalid byte位置替换为U+FFFD；不得提前拒绝、用host iteration order或lossy filesystem conversion改变数组/order。Governance producer exact先验证deliverable evaluation→canonical JSON/hash→要求runtime capability/store identity匹配→`WriteArtifact(evaluations/<evaluation-sha256>.json)`并让manifest进入executing/注册evaluation→weak evaluation readback及canonical/semantic equality→fresh artifact theme-tree inspection→构造governance→完整`ValidateDeployGovernance`。因此invalid evaluation、canonicalization/runtime identity或`theme_root_dirs` failure均发生在evaluation write count 0；一旦WriteArtifact成功，随后的hash/readback/equality/tree-inspection/governance failure不得回滚evaluation file或manifest entry。Low-level creator仍把partial report/error交给既定post-build stability与finalizer流程；不能先完成tree/governance validation再写evaluation来消除source residue。WriteArtifact自身中途失败继续沿runtime substrate的file/in-memory/disk manifest residue矩阵，不被本段简化。

Deploy family共享下列runtime substrate，不能由各step各自发明：

- 本change只启用capability `deploy|deploy-plan|deploy-lineage`，run root exact为`.runtime/<capability>/<store>/<run-id>`；explicit run ID先trim，store ID不改写但必须已经等于自身trim结果。两类path token都必须非empty、非`.`/`..`、不以dot开头、不含slash/backslash或leading/trailing Unicode whitespace，并只含ASCII `[A-Za-z0-9_.-]`。注意runtime token允许internal dot，而branch safe segment不允许dot。
- Empty run ID从第一次UTC clock read生成`YYYYMMDDTHHMMSSZ-nnnnnnnnn` base candidate；final selected generated ID exact grammar为`<base>(-<positive-decimal-attempt>)?`。先Mkdir base；碰撞后按attempt 1、2、...构造`base-1`,`base-2`,...并选择首个Mkdir成功项，因此base与base-1已存在时final exact为base-2。Suffix形成后不再次调用base regex/safe-token validator（字符组合仍自然满足runtime token grammar），不得因final不匹配base regex而拒绝、从0开始、跳号或覆盖已有目录；无碰撞control final exact等于base。Explicit ID collision立即失败且不suffix。Identity validation在任何runtime mkdir前fresh reload registry并再次要求store registered/enabled；这次load独立于高层CLI先前的registry value，drift/error必须在不创建新run dir/report时停止本次invocation。Parent使用recursive mkdir requested mode `0755`、run dir使用single mkdir requested mode `0755`：process umask可以收窄新目录，existing parents保持原mode且不得chmod。Run dir成功创建后再读一次clock作为`created_at`；explicit ID没有generation clock read。Finish另读一次clock作为`completed_at`。拒绝root以下任一symlink ancestor。不得使用`ops/`、`.runtime/shopify-ops/`或`latest.json`。
- Runtime开始前按`git -C <root> rev-parse HEAD`→`git -C <root> status --porcelain`→`git -C <root> symbolic-ref --quiet HEAD`检查source provenance，三者使用无context `Output|Output|Run`，stdin/stderr null、前两项stdout capture、cwd不覆盖、parent env、无内部timeout/output cap且各自单次wait。Rev success只对whole stdout做frozen Unicode 15 TrimSpace并暂存commit，不在`InspectSource`内验证40-SHA；rev error立即返回InspectSource error且status/branch count0。Status success用raw `len(statusBody)>0`判dirty，完全不Trim，因此space/LF-only也dirty；status error立即返回且branch0。只有rev/status都成功才运行branch，symbolic-ref任意nonzero/start error只把detached=true并返回successful SourceState，不上升为InspectSource error。Prelude caller遇rev/status error才投影40个`0`、dirty=true、detached=true并追加三项provenance limitation；branch error只追加detached limitation并保留真实trimmed commit/dirty。Rev返回noncanonical nonempty bytes时仍先完成status+branch，随后`New`先走完整`resolveIdentity`（含需要时的generation clock、fresh registry与ValidateOutput），之后才在source-commit 40-lowercase-SHA gate失败，runtime mkdir count0；不得提前变成inspection-error fallback。该prelude位于source gate之前，不代替gate，也不使用gate的combined-output/context/trimmed-status合同：同一whitespace-only status在runtime prelude为dirty、在source gate为clean。Raw output只用于上述facts且不持久化。
- `run-manifest.json`是two-space JSON+one LF，field order exact为`schema_version,run_id,capability,store,source_commit,source_worktree_dirty,source_detached,created_at,completed_at,status,remote_write,artifacts,cannot_claim,error`。Schema exact 1；source commit必须40位lowercase hex；timestamps为UTC RFC3339Nano。Initial值为`completed_at=null,status=planned,artifacts=[],cannot_claim=[],error=null`。
- Artifact registry entry field order exact为`path,role,sha256,size_bytes,evidence_eligibility,sensitivity,content_type`，按path byte-lexicographic排序。Role closed enum为`input|report|evaluation|snapshot|readback|diagnostic|recovery-journal`；eligibility为`feature-evidence|runtime-only|prohibited`；sensitivity为`passed|blocked`且blocked必须搭配prohibited；content type为`application/json|application/jsonl|application/octet-stream|text/markdown|text/plain|image/png|image/jpeg`，octet-stream不得feature-evidence。Deploy reports/evaluations分别使用role `report|evaluation`、eligibility `feature-evidence`、sensitivity `passed`、content type `application/json`；SHA-256为64位lowercase hex，size为exact bytes。Shared artifact relative path先trim整体，再要求每段使用runtime token grammar，拒绝absolute/traversal/symlink与reserved `run-manifest.json`；两种write/register API都拒绝manifest中已有的duplicate path。`WriteArtifact`另用target `Lstat`要求filesystem target不存在，existing target为collision；它才为new nested parent执行recursive mkdir requested `0755`并保留umask/existing mode，再在atomic write前复验parent无symlink。`RegisterArtifact`语义相反：artifactTarget symlink preflight后要求target已经存在且能被plain `ReadFile`读取，按读得的exact bytes计算SHA/size并仅写manifest；missing/unreadable失败，existing regular file成功，source不加regular-file/size/open-time identity gate，故preflight→ReadFile窗口中的matching replacement可被注册。不得用“existing target统一拒绝”的helper合并两种API。
- Manifest/artifact写入exact使用同目录`CreateTemp`→立即注册无条件deferred `Remove(temp-name)`→`chmod 0644`→single write→close→rename。Chmod/write failure先best-effort close再返回；close/rename failure直接返回；凡CreateTemp成功，无论failure或rename success都在return时attempt同一个temp-name remove并忽略remove error。正常rename后该名字通常已不存在，但若hook在rename后、defer前以同名重建temp，source仍会删除该late occupant；不得实现成error-only cleanup。不调用file或directory sync，故不声明fsync或host-crash durability。`WriteArtifact`只在atomic write前做一次target `Lstat` absence check；若hook在该check后、rename前创建一个可被host rename替换的regular-file occupant，tested Unix行为是新artifact原子替换该late occupant，而不是`NOREPLACE` collision。Manifest atomic rename同样替换当时存在的manifest。Rust不得静默改为rename-no-replace/composition transaction；non-Unix replacement parity保持Cannot Claim。首次artifact把`planned`变为`executing`。Finish只接受`succeeded|blocked|failed`：success禁止error，blocked/failed要求trim后nonempty error；completed timestamp写入UTC，Cannot Claim trim、去empty、按first occurrence去重。Terminal run拒绝后续artifact/finish mutation。Writer在write/register/finish时只把当前in-memory manifest按canonical JSON写回；它不读取disk manifest、不做manifest parity readback，也不重算先前registered artifact bytes。因此首个artifact在注册后发生byte drift时，写第二个artifact或direct `Finish`仍可按source成功写入新manifest；只有随后显式`ValidateManifestParity`或`ValidateArtifacts`才在各自调用点失败。后续`Load`忠实保留source的Go-compatible lenient manifest decode：unknown fields忽略；known JSON key先exact再按frozen Unicode 15 `bytes.EqualFold`/SimpleFold匹配；duplicate按payload order依次decode，later successfully decoded value通常覆盖earlier value；JSON null把pointer/map/slice/interface置nil，对string/bool/number/struct等其它nonpointer value不作改变；invalid UTF-8/unpaired surrogate替换为U+FFFD；missing使用zero value。但任一known-field non-null type mismatch都会记录`UnmarshalTypeError`并使whole decode最终失败，即使同key earlier/later duplicate另有合法值；合法→wrong-type与wrong-type→合法都不得因“有一次成功”而通过。Permanent matrix MUST覆盖string/bool/int/slice/map/struct或其实际manifest equivalents的两种duplicate方向，以及null→valid/valid→null type-specific no-error control。`Load`自身只做resolve-identity prefix、manifest decode及schema/capability/store/run ID identity gate；它不重算任何registered artifact hash/size，也不检查consumer-specific status/provenance/metadata。每个consumer必须在冻结位置独立执行这些semantic gates与显式`ValidateArtifacts`；不得把rehash前移进writer或`Load`，也不得声称重新验证了manifest formatting/unknown-field byte parity。
- Source runtime reader的symlink/path preflight不是open-time binding。Post-run `Load` MUST先完整调用`resolveIdentity`：root empty→`.`后`Abs`，capability allowlist→store safe-token→clock provider selection→run ID trim/generation与safe-token→fresh `storeconfig.Load(rootAbs)`→store registered→enabled→`ValidateOutput`；只有这个prefix成功才进入`RejectSymlinksBelow(manifest)`→plain `ReadFile`→lenient decode/identity。Explicit nonempty run ID只选定clock provider而不调用generation clock；empty run ID才读一次clock派生ID。因此registry在run产生后被删除、损坏、移除store或把store禁用时，新`Load`必须在manifest symlink preflight/read之前失败；不得复用high-level旧registry snapshot。`ValidateManifestParity`同样preflight→plain ReadFile→canonical bytes比较；显式`ValidateArtifacts`逐entry先经`artifactTarget` path grammar/containment/`RejectSymlinksBelow`，再plain ReadFile→hash/size。`Load`、parity与artifact validation的filesystem read都没有fd-relative open、pre/open/post `SameFile`或post-read Lstat，因此preflight与ReadFile之间替换inode/ancestor/target为symlink时，只要最终bytes满足对应decode/identity或canonical/hash/size gate就可按source接受。Rust不得把这个shared substrate与前述strong deploy report reader混为一谈，也不得声称这些preflights绑定了read inode；进入post-run runtime reader的evidence保留`runtime manifest and artifact validation symlink preflight does not bind subsequent file reads` Cannot Claim。
- Runtime writer/create也忠实保留path-string preflight与mutation之间的identity gap。`New`在resolved target parent上按`RejectSymlinksBelow→MkdirAll→RejectSymlinksBelow→Mkdir(run)`运行，第二次check后ancestor仍可被换成symlink，使run mkdir落到validated root外。初始manifest随后直接对stored path执行`CreateTemp→rename`；失败cleanup的`RemoveAll(run path)`也重新解析ancestor，可能作用于换绑后的同名external path。`WriteArtifact`为`artifactTarget` preflight→target Lstat absence→MkdirAll parent→parent Reject→`atomicWrite`，最后check后parent swap可使CreateTemp/rename写到root外；`RegisterArtifact`与上述reader gap相同。后续`writeManifest`对已持有Run只按stored manifest path直接atomicWrite，不重绑run-directory identity。Rust在本slice不得无声改成dirfd/openat/handle-bound transaction或相反跳过preflight；filesystem hooks必须冻结每个window。所有runtime evidence保留上述global runtime safety suffix，公开前把安全加固作为独立审查门。
- Runtime failure residue也属于合同：initial manifest write失败后best-effort recursive remove整个new run dir并忽略cleanup error，故可能留下partial run tree但不会返回Run；artifact file atomic rename成功后才append in-memory registry/status，再写manifest，若manifest write失败则artifact file保留、disk manifest仍旧、同一Run memory已含该artifact且不得rollback；`RegisterArtifact` manifest failure同样保留in-memory registration与旧disk manifest；`Finish`在写manifest前已把in-memory completed/status/cannot_claim/error改为terminal，写失败后disk仍旧而同一Run再次Finish因terminal被拒绝。这些failure不调用fsync、不自动repair/reload/retry，也不能被Rust transactional instinct静默改变。

Report与对应evaluation MUST写入exact runtime run：`.runtime/deploy-plan/<store>/<run-id>/reports/deploy-plan.json`及同一run `evaluations/<evaluation-sha256>.json`。Deploy `ReadEvidence` MUST在冻结位置重新验证pre-Load evidence path、runtime identity、status=`succeeded`、artifact registry metadata、report single JSON/known fields与当前registered bytes；这些是分开的gates，不能合并进`Load`。它不检查manifest dirty/detached，也不拒绝40个zero的source commit。Direct lineage CLI在`ReadEvidence→conditional ValidateReport`后无条件执行第二次fresh `runartifact.Load`，且只有first evidence error为空时才采用second Load error并检查second manifest status succeeded/dirty=false/detached=false；仍不加nonzero source gate。Deploy report及workflow step report的strict known-field decoder拒绝真正unknown key与multiple JSON documents，但known key仍继承上述Go exact→Unicode SimpleFold、duplicate order、type-specific null、replacement与“任一known type mismatch使whole decode失败”语义；`DisallowUnknownFields`不能被误实现成case-sensitive、duplicate rejection或ignore-bad-duplicate。Latest fallback禁止。

Report reader与evaluation reader的filesystem identity合同故意不对称，不能统一成一个generic `read` helper：

- Report的pre-Load path gate exact为：store safe segment→evidence path nonempty→root `Abs`并canonicalize existing/missing-prefix target→relative path按该root resolve后`Abs`→existing final target `Lstat` symlink reject→canonicalize target→`Rel`并要求exact六段`.runtime/deploy-plan/<store>/<run-id>/reports/deploy-plan.json`→`RejectSymlinksBelow`。随后从target向上两层取得run root/run ID→执行上述fresh-registry `Load`→分别canonicalize actual run root与`runtimeRun.Path`并要求clean equality→status `succeeded`→显式`ValidateArtifacts` all→payload-order first matching report metadata gate。只有这一完整prefix通过，才再次对target `Lstat`并要求regular/non-symlink→`Open`→opened `File.Stat`；pre-Lstat与opened stat必须同时满足`os.SameFile`、完整mode、size与mtime相等。随后用`LimitReader(16 MiB+1)`读，要求不超过16 MiB并与manifest SHA/size一致；decode前再分别执行path post-`Lstat`与opened post-`File.Stat`，两者都必须与opened pre-stat满足同一`SameFile+mode+size+mtime` predicate。Path alias/final symlink在Load前失败；registry-invalid只在prepath成功后进入Load；run-root canonical mismatch在Load后、status/artifact read前失败。任一reorder、替换、metadata drift或超限在strict decode前失败。
- Evaluation ref先要求exact六段`.runtime/deploy-plan/<store>/<run-id>/evaluations/<sha>.json`、POSIX-clean path、safe store/run及path SHA与expected SHA一致，再canonicalize root、`RejectSymlinksBelow`、target `Lstat` regular/non-symlink→`Open`→`LimitReader(8 MiB+1)`。之后只做actual SHA、Go JSON decode、canonical materializer bytes与semantic validation；source没有opened/pre `SameFile`、opened `File.Stat`或read后`Lstat` gate。因此Lstat与Open之间的regular-file replacement若最终opened bytes本身满足SHA/canonical/semantics，evaluation reader可以接受；Rust不得把report gate削弱，也不得无声给evaluation补上更强identity/post-read gate。

Consumer对report字段的authority不是uniform strict：单独改report而不更新manifest registration时，任何byte变化都因registered hash/size不一致失败；若测试同时重写report bytes和对应manifest hash/size，`store|output_root|remote_write|artifact_published|overlays_enabled|overlays_manifest_id|overlays_mode|overlay_file_count|overlay_files|overlay_evaluation|overlay_governance|artifact_root_algorithm|artifact_root_sha256|control_file_leaks`仍是authoritative/derived projection，必须与requested store、referenced canonical evaluation、current governed artifact及false/true safety facts一致。`shopify_store|store_status|source_root|store_root|overlay_jsons|registry_stores|allowed_root_dirs|theme_root_dirs|overlays_root|cleanup_warning|runtime_root|report_path`只是source evidence-only字段；在report+registration一致共变时consumer按source接受，不得发明第二authority gate。

Loaded manifest的`artifacts`也保留source leniency：writer仍产生sorted unique且enum-valid entries，但post-run `Load`/`ValidateArtifacts`不做global sort、duplicate或role/eligibility/sensitivity/content-type enum gate；它逐entry验证safe path及当前bytes hash/size。Report/evaluation consumer按payload order选择第一个exact path entry并只对该entry检查required metadata；first duplicate metadata错误即失败，first valid时后续duplicate或额外unknown-metadata entry不会成为该artifact的第二authority，只要它们各自path/hash/size可验证即可。Rust不得把writer invariant误升格为post-run consumer invariant。

Materialization precommit failure不得改变已有dist；rollback uncertainty为fatal且保留proof-only recovery。Commit后`PublishedCleanupError` MUST返回committed report、`artifact_published=true`与`cleanup_warning`，不能把cleanup warning误报成未发布；但该error仍是operation failure。Low-level `deploy-plan`照常attempt report finalization：finalizer成功时report被写/注册、runtime terminal=`failed`、`--json`仍输出report+trace，top-level exit按error tree nonzero。若该low-level command由同一次high-level workflow作为artifact child调用，generic child boundary看到nonzero后立即返回，zero `loadRuntimeStepReport`、artifact step failed，lineage/push/readback child count全0；不得因stdout/report显示published就把warning当success继续deploy。未来独立consumer若检查该runtime仍必须执行status/artifact/report gates，failed runtime不能冒充succeeded authority。

#### Scenario: artifact authority closure
- **GIVEN** ready composition与safe dist
- **WHEN** artifact step成功
- **THEN** report、evaluation、runtime manifest与重新扫描root hash互相一致，`remote_write=false`且无Git/Shopify remote action

#### Scenario: artifact producer evaluation注册早于tree与governance后置验证
- **GIVEN** injectable seam依次让evaluation validation/canonicalization/runtime identity、`theme_root_dirs`、evaluation WriteArtifact、post-write hash/readback/equality、theme-tree inspection及final governance失败
- **WHEN** low-level deploy-plan creator与既定post-build/finalizer运行
- **THEN** evaluation/tree-root前置失败write0；WriteArtifact成功后的每个后置失败都保留evaluation file与manifest registration，随后按partial report与operation error继续finalizer。Inspect-before-write、governance-before-write、theme-root-dirs-after-write、后置失败rollback或跳过finalizer mutants失败

#### Scenario: theme root dirs排序、classification与JSON replacement
- **GIVEN** 以permuted creation order创建多个top-level真实目录、symlink-to-dir、regular file、special entry，并在tested Unix加入invalid-byte directory name
- **WHEN** artifact producer构造Report并编码machine JSON
- **THEN** `theme_root_dirs`只含真实目录，按raw name bytes lexical order排列；symlink不follow、其它non-dir排除，invalid byte在JSON string对应位置成为U+FFFD。Unsorted host iteration、metadata-follow、UTF-8 reject、pre-sort lossy replacement或数组dedupe mutants失败

#### Scenario: deploy report prepath、Load与run-root binding顺序
- **GIVEN** evidence path依次为wrong six-segment alias、final symlink、valid path+registry removed/disabled/corrupt、valid Load+canonical run-root mismatch及全valid control
- **WHEN** `ReadEvidence`运行并记录path、manifest、artifact与payload reads
- **THEN** alias/final symlink在Load前失败且manifest/artifact/payload read均0；registry failure只在prepath成功后进入fresh Load并保持manifest/artifact/payload read 0；canonical run-root mismatch发生在manifest decode成功后但status/`ValidateArtifacts`/payload前；control exact为prepath→Load→canonical run identity→status→ValidateArtifacts all→first metadata→strong payload read。Load-first、漏run-root compare、status/rehash前移或skip/double artifact validation mutant失败

#### Scenario: committed cleanup warning仍使本次workflow停止
- **GIVEN** materializer已atomic commit artifact但cleanup返回`PublishedCleanupError`，并分别直接运行low-level `deploy-plan --json`或由high-level artifact step调用
- **WHEN** runtime finalizer与generic child boundary运行
- **THEN** low-level report保留`artifact_published=true`与cleanup warning、runtime failed、JSON attempted且exit nonzero；high-level child在nonzero处停止，report loader0、artifact failed、lineage/push/readback0。Cleanup-warning-exit0、load-report-after-nonzero或continue-deploy mutants失败

#### Scenario: deploy-plan build后source漂移
- **GIVEN** runtime initial source clean/attached，creator分别success或error并在build中改变commit/dirty/detached
- **WHEN** creator返回且post-build stability join运行
- **THEN** 两路都重新执行InspectSource并terminal failed；已committed artifact事实保留，initial dirty/detached control则跳过reinspect且不能声称stable

#### Scenario: runtime InspectSource与source gate parser不可共用
- **GIVEN** rev输出canonical/noncanonical/whitespace且可error，status输出empty/space/LF/nonempty且可error，symbolic-ref success/nonzero/start error，并记录registry、ValidateOutput与mkdir counters；post-build reinspect复用同一matrix
- **WHEN** runtime prelude、source gate及clean-initial deploy-plan stability分别运行
- **THEN** runtime rev只Trim whole output、status按raw len判dirty，故whitespace status runtime dirty而source gate clean；rev error exact1 child、status error exact2、两者都触发40-zero+dirty+detached fallback，branch任意error exact3且只detached。Noncanonical rev完成3 children后仍先fresh registry/ValidateOutput、再SHA fail且mkdir0；post-build whitespace/error/branch矩阵遵循相同InspectSource parser。复用source-gate trim、branch-error fallback、noncanonical early reject或post-build另写parser mutants失败

#### Scenario: runtime identity、collision与terminal transition
- **GIVEN** fixed UTC clock、generated/explicit run ID、collision、unsafe dot-leading/traversal token及registered report/evaluation
- **WHEN** create、write、finish、load并validate runtime
- **THEN** exact path、requested/umask-derived modes、existing-parent preservation、atomic order、manifest bytes/status transition/collision suffix成立；explicit collision、unsafe path、terminal mutation与任何hash/size/parity drift失败

#### Scenario: generated run ID suffix不重走base regex
- **GIVEN** fixed clock生成base，分别让zero collision以及base与base-1目录已存在；另以explicit ID collision作control
- **WHEN** runtime选择run directory并写manifest identity
- **THEN** zero collision final/manifest ID exact为base，双collision exact为base-2且Mkdir attempts依次base→base-1→base-2；explicit collision立即失败且无suffix。Post-suffix base-regex/revalidation、attempt从0、跳号、overwrite或manifest仍写base mutants失败

#### Scenario: runtime write failure residue
- **GIVEN** injectable filesystem逐点让initial manifest、artifact后manifest、register后manifest与Finish manifest的atomic write失败，并分别让initial RemoveAll成功或失败
- **WHEN** 使用同一Run重试或从disk Load
- **THEN** initial路径best-effort cleanup；artifact/register的filesystem或memory已提交状态不rollback而disk manifest仍旧；Finish的memory terminal使retry拒绝而disk仍旧，exact符合本requirement且不自动repair

#### Scenario: writer不隐式readback旧manifest/artifact
- **GIVEN** 写入并注册首个artifact后改变其filesystem bytes，再写第二个artifact并对同一Run direct Finish
- **WHEN** 记录manifest/artifact reads与显式validators
- **THEN** 第二次write与Finish都只canonical serialize当前in-memory manifest并按source成功，期间旧manifest/首artifact read与rehash均0；随后显式`ValidateArtifacts`才因首artifact hash/size drift失败，显式`ValidateManifestParity`只在其调用点比较manifest。Implicit rehash、parity-on-write/finish或drift rollback mutant失败

#### Scenario: WriteArtifact与RegisterArtifact的existing-target语义相反
- **GIVEN** 同一safe unregistered path分别为existing regular file、missing target，并另给`WriteArtifact`一个existing target
- **WHEN** 调用`RegisterArtifact(existing)`、`RegisterArtifact(missing)`与`WriteArtifact(existing)`
- **THEN** register-existing经artifactTarget preflight→plain ReadFile/hash/manifest成功；register-missing在ReadFile失败且manifest不追加；write-existing在target Lstat collision失败且不mkdir/write。另以preflight后matching replacement证明Register仍按最终read bytes注册；uniform existing-target rejection、Register mkdir/write、Write overwrite或Register regular/size/identity hardening mutant失败

#### Scenario: runtime reader preflight与ReadFile间可替换
- **GIVEN** filesystem hook分别在Load manifest、ValidateManifestParity与ValidateArtifacts的`RejectSymlinksBelow`后/plain ReadFile前替换target inode、ancestor或symlink，并让最终bytes分别匹配或不匹配identity/canonical/hash/size
- **WHEN** shared runtime readers运行
- **THEN** source-compatible reader按最终ReadFile bytes及各自后置gate决定，matching replacement可接受；fd-relative open、SameFile/post-Lstat hardening或跳过preflight mutant失败，并保留identity-unbound Cannot Claim

#### Scenario: post-run Load fresh registry prefix与独立artifact rehash
- **GIVEN** 已存在explicit run ID的runtime，随后依次删除/破坏registry、移除store、禁用store或使output不合法，并注入可计数clock、manifest与artifact filesystem seams
- **WHEN** 新process调用`Load(root, capability, store, explicit-run-id)`，成功control再由consumer执行status/provenance→`ValidateArtifacts`→metadata/payload gates
- **THEN** exact Load prefix为root/capability/store/run validation→fresh registry registered/enabled→output validation→manifest symlink/read/decode/identity；每个prefix failure均manifest preflight/read 0、artifact read 0、explicit run ID generation-clock read 0。成功Load自身artifact read 0，只有随后显式`ValidateArtifacts`才按entry rehash；stale registry reuse、manifest-first、Load内rehash、skip/double-rehash或unconditional clock mutant失败

#### Scenario: runtime writer preflight与mutation间可换绑
- **GIVEN** filesystem hook分别在New parent precheck→MkdirAll、second precheck→run Mkdir、initial manifest write/failure cleanup、WriteArtifact parent check→CreateTemp/rename及repeated manifest write窗口换绑ancestor/parent
- **WHEN** source-compatible runtime创建、写artifact、finish或cleanup
- **THEN** path-string操作按当时filesystem解析并可落到换绑位置，已发生写入/cleanup不rollback；dirfd/openat identity hardening、recheck-every-op或skip-preflight mutants失败，global runtime safety suffix存在

#### Scenario: atomic rename保留late-occupant覆盖窗口
- **GIVEN** injectable hook在artifact target的absence `Lstat`之后、atomic rename之前创建regular-file occupant，并另行在manifest rename前替换旧manifest
- **WHEN** tested Unix writer继续rename
- **THEN** 两个replaceable occupant均被新bytes替换而不是报告collision；NOREPLACE或再次Lstat mutant失败，non-Unix行为不被宣称

#### Scenario: atomic temp-name remove在success/failure均无条件attempt
- **GIVEN** CreateTemp后分别注入chmod/write/close/rename failure、rename success、deferred remove error，并在一个success case于rename后以原temp name重建late occupant
- **WHEN** atomic writer返回
- **THEN** 每个CreateTemp成功case exact一次deferred remove；chmod/write failure先best-effort close，close/rename failure后remove，rename success也remove且会删除同名late occupant；remove error不覆盖原operation result。Error-only cleanup、success omit、remove-error override、remove-before-close/rename或double-remove mutant失败

#### Scenario: Go-compatible known-key fold与duplicates
- **GIVEN** runtime manifest、strict deploy report与step report含exact/case/Unicode SimpleFold key、valid duplicates、known字段wrong→valid与valid→wrong duplicates、null、invalid UTF-8/unpaired surrogate及真正unknown key
- **WHEN** Load或strict decode
- **THEN** known key按Go 1.26.4 fold/order/replacement处理，任一known type error都使whole decode失败；manifest忽略unknown，strict readers另因真正unknown或multiple document拒绝，case-sensitive/duplicate-rejecting/ignore-bad-duplicate Serde mutant失败

#### Scenario: artifact authority与evidence-only字段分层
- **GIVEN** 依次单改report bytes、共变report+manifest registration的authoritative字段、共变evidence-only字段、以及artifact bytes/mode或canonical evaluation/governance
- **WHEN** lineage/Theme Check/readback消费
- **THEN** 单改bytes因hash/size失败，authoritative/governed drift在相应remote step前失败，evidence-only共变按source接受；不得把所有字段一律升格为第二authority

#### Scenario: loaded manifest artifacts保持source leniency
- **GIVEN** post-run manifest把artifact entries重排、加入可验证duplicate或unknown-metadata entry，并分别让first matching report/evaluation entry metadata valid或invalid
- **WHEN** Load、ValidateArtifacts与specific consumer运行
- **THEN** global order/duplicate/enum不被新增拒绝；consumer使用first exact-path entry，first valid通过而first invalid失败，writer仍继续产生canonical entries

#### Scenario: report与evaluation filesystem race矩阵不同
- **GIVEN** injectable filesystem分别在report/evaluation的Lstat→Open、Open→read、read→decode窗口替换inode或只改变mode/size/mtime，并提供16 MiB/8 MiB边界bytes
- **WHEN** 两个reader按各自流程运行
- **THEN** report要求pre/open/post三点`SameFile+mode+size+mtime`及16 MiB manifest parity；evaluation只要求pre-Lstat regular/non-symlink及opened bytes的8 MiB/SHA/canonical/semantic gates，符合其hash的Lstat→Open replacement可接受；uniform `fs::read`、uniform-strong或uniform-weak mutant失败

#### Scenario: cleanup warning preserves published fact
- **GIVEN** replacement已commit但cleanup失败
- **WHEN** artifact step返回
- **THEN** report保留真实artifact identity和warning；不得恢复旧dist或输出`artifact_published=false`

### Requirement: governed artifact lineage 与native merge

Lineage step SHALL只在connected root当前branch等于deploy branch、worktree clean、HEAD exact等于frozen deploy parent且readback base是该parent祖先时运行。Low-level readiness不是high-level network readiness helper：它按exact Output-family顺序运行`rev-parse --is-inside-work-tree`并要求trim output `true`（child error与false同归not-worktree）→`branch --show-current` exact expected→`rev-parse HEAD` exact parent→`status --porcelain --untracked-files=all` exact empty→`rev-parse -q --verify MERGE_HEAD`。最后一项success表示已有merge并阻断，但任意nonzero、start或其它error都被当作“无MERGE_HEAD”并继续；随后才inspect parent完整theme tree。Status没有`--ignored=matching`，因此Git默认不报告的foreign ignored path仍可通过direct low-level readiness；不得复用connected sync helper改变该行为。它必须验证dist JSON及root hash，并沿connected first-parent history找到latest same-store governed deploy merge；missing、different-store、hidden-newer或diverged lineage均fail closed，不自动bootstrap或创建legacy compatibility history。

Low-level `Run`的pre-mutation validation/effect order也必须逐步保留：进入Run后才把empty readback base default为expected parent并初始化Report；随后依次验证store safe→expected branch Unicode TrimSpace nonempty→parent/readback/source full-SHA→artifact root SHA-256→`Abs(dist)`→`Abs(connected)`→source root nonblank/`Abs(source)`→inspect dist theme tree→EqualFold JSON validation→dist root hash equality→上述connected readiness children→CombinedOutput `merge-base --is-ancestor <readback-base> <expected-parent>`。只有这些全部通过才设置`current_branch`并运行`FindLatest(expected-parent)`；仅当base!=parent时再运行`FindLatest(base)`与divergence selection，之后才允许reuse或object/native-merge mutation。Invalid store/identity/path/dist/hash必须产生zero Git children；dirty/MERGE/readiness失败不得先inspect history；ancestry失败不得调用`FindLatest`。Rust不得先打开Git history、复用高层readiness或把readback-base ancestry移到latest discovery之后。

Product-neutral lineage version exact为`1`：

Low-level lineage Report写入`.runtime/deploy-lineage/<store>/<run-id>/reports/deploy-lineage.json`，field order exact为`stage,store,dist_root,connected_root,expected_branch,current_branch,parent_commit,readback_base,artifact_commit?,artifact_root_sha256,source_commit,outcome?,lineage_commit?,deploy_commit?,merge_command?,conflict_paths?,conflict_paths_withheld?,readback_paths?,readback_paths_withheld?,continue_command?,abort_command?,remote_write,cannot_claim,error?`；stage exact为`Shopify Theme Composer deploy lineage`、remote_write=false。`current_branch`与required SHA/hash fields按全局safe sentinel规则投影，optional commits只允许validated SHA；`conflict_paths|readback_paths`只含canonical allowed-theme paths，其它项设置对应withheld flag且error引导本地运行Git查看。Unsafe readback path使lineage terminal failure，不能把safe subset伪装成完整authority。失败仍保留safe known identity/evidence与error category；不得把local lineage误报成remote push/readback/Publish。

- Artifact commit有0或1个artifact parent，tree只含完整theme artifact。`GIT_AUTHOR_NAME`与`GIT_COMMITTER_NAME` exact为`shopify-theme-composer[bot]`，`GIT_AUTHOR_EMAIL`与`GIT_COMMITTER_EMAIL` exact为非邮箱形态的neutral Git ident `shopify-theme-composer.invalid`，author/committer date均exact为`@<authoritative-source-commit-epoch> +0000`；六个overrides last-wins，未覆盖的parent env保留。
- Artifact object construction必须保持exact mutation/order，不可改用worktree/index checkout、`git add`、fast-import或Git library：创建host temp index file→close→remove→注册best-effort deferred remove；以parent env追加`GIT_INDEX_FILE=<temp>`运行`git -C <connected-root> read-tree --empty`；按frozen files的byte-lexicographic path顺序，对每项先以exact file bytes作stdin运行`hash-object -w --stdin`，其Unicode-trim stdout经global full-SHA hard gate后再运行`update-index --add --cacheinfo <mode>,<blob-sha>,<path>`，该cacheinfo为一个comma-separated argv；全部完成后运行`write-tree`。随后按source顺序读取source epoch，直到即将spawn `commit-tree`前才对Unicode-trim tree stdout执行full-SHA hard gate，再运行`commit-tree <tree-sha> [-p <previous-artifact>]`，stdin为下述exact message。
- 上述`runGitEnv` family全部使用caller context、structured `git -C`且不设置cwd、parent env或声明的override env、stdin仅在non-nil时绑定、`Cmd.Output()` stdout capture、ExitError时才读取其captured stderr、无内部timeout/WaitDelay并single wait。Native merge是另一个CombinedOutput family，不能混为一谈。
- Source epoch child argv exact为`git -C <source-root> show -s --format=%ct <authoritative-source-sha>`，位置在`write-tree`之后、`commit-tree`之前；同样使用Output policy。Stdout先按frozen Unicode 15 TrimSpace，再只要求ASCII regex `^[0-9]+$`，不parse integer、不做range/overflow gate；通过的digits原样形成`@<digits> +0000`。Nonnumeric/raw sentinel只产生fixed safe category且不跨error/env/report，digits是可进入六个date env的typed allowlisted value。不得改用`%at`、libgit metadata、ASCII trim或u64 parse。`commit-tree` stdout再Unicode TrimSpace并要求full lowercase SHA，之后才reinspect artifact。
- 六个artifact identity/date env覆盖从parent env移除exact-case同名key，保留其它entries原顺序，再按key byte-lexicographic order append；不得把这一helper误换成connected network Git的EqualFold/ToUpper算法。
- Artifact commit message传给`git commit-tree`的bytes exact如下，按列出顺序且末尾一个LF：

```text
build(artifact): materialize <store> theme

Shopify-Theme-Composer-Artifact-Lineage-Version: 1
Shopify-Theme-Composer-Artifact-Store: <store>
Shopify-Theme-Composer-Artifact-Source: <full-source-sha>
Shopify-Theme-Composer-Artifact-Root-SHA256: <root-sha256>
```

- Deploy merge exact有两个parents：first是frozen connected parent，second是governed artifact commit。传给native `git merge -m`的message bytes exact如下，按列出顺序且末尾一个LF：

```text
chore(deploy): merge <store> artifact lineage

Shopify-Theme-Composer-Deploy-Lineage-Version: 1
Shopify-Theme-Composer-Deploy-Lineage-Store: <store>
Shopify-Theme-Composer-Deploy-Lineage-Branch: <branch>
Shopify-Theme-Composer-Deploy-Lineage-Artifact: <artifact-sha>
Shopify-Theme-Composer-Deploy-Lineage-Artifact-Root-SHA256: <root-sha256>
Shopify-Theme-Composer-Deploy-Lineage-Source: <full-source-sha>
Shopify-Theme-Composer-Deploy-Lineage-Bootstrap: false
```

- Native merge与后续`git commit --no-edit --no-gpg-sign`不得覆盖Git author/committer identity或date；它们由connected repository的正常Git配置与执行环境决定，因此merge SHA只在创建后冻结，不要求跨执行deterministic。只有artifact commit必须对相同parent/tree/source identity产生相同SHA。
- Low-level readback-base ancestry `merge-base --is-ancestor`、native merge与native commit exact使用caller-context `runGitCombined`：structured `git -C <connected-root>`、no cwd/stdin、CombinedOutput、无timeout/WaitDelay、single wait。Environment先保留整个parent env原顺序且不移除duplicate，再按exact顺序append `GIT_MERGE_AUTOEDIT=no`,`GIT_EDITOR=true`,`GIT_SEQUENCE_EDITOR=true`，由last occurrence生效；不得复用connected network Git的ToUpper removal helper或改成Output。该env不覆盖Git author/committer/date。
- Parser只识别上述exact product namespaces、known keys各一次且所有required value nonempty；任何foreign/unsupported namespace都不算governed lineage。不提供migration/dual-reader。

Governed history inspector必须使用Git CLI本身解释trailers并保持exact process/parser order，不能用Rust-native message parser替代：

1. Latest discovery先运行`git -C <connected-root> rev-list --first-parent <head>`，Output stdout经Unicode 15 TrimSpace后以Unicode Fields得ordered commits；逐commit inspection，undeclared才继续。遇到第一个declared lineage若store不同立即失败，不继续寻找更旧same-store lineage。
2. Deploy/artifact inspection先以Output读取`git -C <root> show -s --format=%B <commit>` raw message，再把完整raw stdout作stdin运行`git -C <root> interpret-trailers --parse`。其stdout经Unicode 15 TrimSpace→literal LF split；每个nonempty line只Cut第一个`:`，key/value分别Unicode TrimSpace。只有case-sensitive product namespace prefix声明lineage；declared unknown key、duplicate key或任一required empty/missing失败，nonnamespace/missing-colon line忽略。不得自行模拟continuation/whitespace/parser behavior。
3. Parent query exact为`show -s --format=%P <commit>`，Output→Unicode TrimSpace→Unicode Fields且每项full lowercase SHA。Artifact inspection按commit缓存declared/result/error，recursive 0/1-parent chain复用cache；deploy merge要求exact two parents及artifact second parent。
4. Theme tree query exact为`ls-tree -r -z --full-tree <commit>`；按NUL records，首TAB切metadata/path，metadata Unicode Fields exact三项，type exact blob、mode exact`100644|100755`。Path是任意non-NUL raw byte string，不要求valid UTF-8；它必须按Go string/path的byte-preserving语义做POSIX `path.Clean`逐byte不变、至少两段与ASCII allowed-root gate。例如raw `assets/\xff.bin`被source接受，不能在DTO/String decode处提前拒绝或lossy替换。每record按原ls-tree顺序运行`cat-file blob <oid>`并保留Output exact bytes；随后按raw path byte-lexicographic sort，以exact path bytes参与theme root hash；只有extension按frozen EqualFold命中JSON时才运行JSON validation，再`rev-parse <commit>^{tree}`。
5. 上述CLI沿用caller-context `runGitEnv` Output family、structured `git -C`、no cwd override、parent env、null stdin（仅interpret-trailers绑定message）、无inner timeout/WaitDelay、single wait；ExitError stderr只用于in-memory classification并受global taint projection。Native merge仍是独立CombinedOutput family。

Tests必须杀死自造trailer parser、CombinedOutput、line-ending/whitespace/continuation/duplicate差异、different-store继续向后搜、parent/tree query替代、cat-file reorder/parallel与Inspector cache omission mutants。Permanent raw-path matrix至少含valid UTF-8 control与`assets/\xff.bin`：两者独立完成原record-order `cat-file`、raw byte sort/hash；UTF-8-only、lossy replacement或path display bytes进入hash的mutant必须失败。

若artifact root与latest governed artifact相同，outcome=`reused`且deploy commit保持frozen parent；否则用native `git merge --no-ff --no-commit --no-edit --no-gpg-sign -m <message> <artifact-commit>`，验证candidate tree为合法theme tree后`git commit --no-edit --no-gpg-sign`。Theme tree JSON分类先取POSIX path extension，再按frozen Go 1.26.4 Unicode 15.0.0 `strings.EqualFold`与`.json`比较；因此`.json|.JSON|.Json|.jſon`都必须运行strict Shopify JSON validation，ASCII-lower-only分类不兼容。Conflict MUST保留native index并报告sorted conflict paths及exact manual `merge --continue`/`merge --abort` commands；系统不得自动选择内容或abort。

Lineage local mutation residue按mutation point冻结，不能由Rust补一个隐式transaction：temporary index在`CreateTemp`后的early close/remove failure可原地残留；成功进入Git index流程后deferred remove是best-effort且其error被忽略。`hash-object -w`、`write-tree`与`commit-tree`已经写入的Git objects在任一后续验证失败时均不回收。Native merge开始后，merge/conflict、candidate-tree validation或native commit failure可留下merge/index state；native commit成功后，parents/tree/trailers/artifact ancestry/readback-path validation任一失败可留下connected branch已移动到新commit。Report必须按已观察到的mutation point保留fixed local-residue Cannot Claim与manual inspect/recovery action；系统不得自动`merge --abort`、reset branch、prune objects或把failure解释为zero local side effect。

Artifact runtime source与high-level Plan source的equality gate忠实发生在lineage child返回之后：high-level在spawn前会fresh重验当前source gate，但artifact consumer只要求deploy-plan run succeeded、clean、attached，不把其manifest `source_commit`与Plan gate head比较；low-level直接用该manifest commit生成epoch、artifact trailer/objects并可能完成native merge。Child返回后，high-level才要求lineage report `source_commit`等于frozen Plan gate head。因此transient source drift后恢复，或report+manifest共变为另一个existing full SHA，可能先产生objects/index/branch mutation再被late mismatch拒绝。Deploy-plan自身initial↔post-build stability不关闭这个跨run window；Rust不得把equality gate前移成zero-mutation precondition，除非未来另列approved divergence。

Readback paths MUST为下列`git diff --no-renames --name-only -z`路径的sorted union：readback base→deploy commit、lineage first parent→lineage commit、以及存在时previous artifact→current artifact。Rename两侧因此都纳入。Union非空时保留整个sorted unique union，不能坍缩为单一路径。只有union为空时才读取deploy commit完整theme tree：若其中存在exact `layout/theme.liquid`则选择它；否则选择按raw path byte-lexicographic排序后的first file；tree为空则失败。不得无条件选择可能不存在的layout、在有layout时仍选lexical first，或产生empty readback set。

上述union是low-level lineage writer invariant，不是high-level consumer重新计算的第二authority。Report单独改byte而不改manifest registration仍因hash/size失败；report与registration共变后，consumer把字段分成三组：

- authoritative/gated：`store,dist_root,current_branch,remote_write,artifact_root_sha256,parent_commit,readback_base,source_commit,outcome,artifact_commit,lineage_commit,deploy_commit`，并重新inspect governed commits/parents/tree/trailers及merged/reused binding；
- evidence-only：`stage,connected_root,expected_branch,merge_command,conflict_paths,conflict_paths_withheld,continue_command,abort_command,cannot_claim,error`，共变时不建立第二authority；
- trusted-without-union-recompute：`readback_paths`只要求nonempty，且本项目的安全投影另要求`readback_paths_withheld` absent/false。Consumer不得重新运行三边diff来证明它仍等于writer union，也不在runtime report reader处强制writer的sorted/unique invariant；它把payload-order paths传给后续freeze，后续仍逐项执行canonical path、governed present-content或deletion-boundary gate。因而共变成nonempty canonical subset/alternate governed path可按source继续，empty、unsafe、缺content/deletion authority则失败。Duplicate present在freeze的第二occurrence、第二次Git query前因已存在`expected_files` key失败；duplicate missing不写入该map，因此两个occurrence都重复governed deploy-missing/deletion-evidence Git sequence并进入`expected_missing_paths`，最后由low-level verifier在temp root前拒绝duplicate。

Writer tests必须证明canonical sorted union；consumer tests必须单独证明上述leniency，不能把writer invariant升格为post-run reader invariant。

#### Scenario: unchanged artifact reuses lineage
- **GIVEN** latest same-store governed artifact root等于current dist
- **WHEN** lineage运行
- **THEN** outcome=`reused`，不创建artifact/merge commit，仍产生至少一个readback path

#### Scenario: readback path union与zero-delta fallback三支
- **GIVEN** 三边diff分别形成多路径nonempty union；或union exact empty且deploy tree分别含layout、不含layout但含多个files、以及empty tree
- **WHEN** low-level lineage writer选择readback paths
- **THEN** nonempty分支保留整个sorted unique union；zero+layout exact选择`layout/theme.liquid`；zero无layout选择raw-byte lexical first；empty tree失败且不产生readback set。Collapse-to-first、unconditional-layout、layout存在时仍lexical-first或empty-tree success mutants失败

#### Scenario: Git-native inspector与different-store stop
- **GIVEN** first-parent history含undeclared、first declared different-store与更旧same-store commits，message又含continuation/whitespace/duplicate/unknown namespace edge
- **WHEN** fake Git记录rev-list→show→interpret-trailers→parents/tree/blob calls
- **THEN** parser只采用Git interpret-trailers output与exact process order，first declared different-store立即失败且不访问更旧same-store；Rust-native trailer parser/continue-search mutants失败

#### Scenario: low-level readiness与native merge process独立
- **GIVEN** direct lineage root覆盖foreign ignored path、MERGE_HEAD success/nonzero/start-failure与parent tree failure，parent env含duplicate editor keys
- **WHEN** readiness、readback-base ancestry、native merge/commit运行
- **THEN** exact readiness calls/order与MERGE_HEAD error-as-absent行为成立，ignored path按Git default不可见；CombinedOutput family保留parent并尾部exact三项override，shared connected-ready/env helper mutants失败

#### Scenario: low-level validation先于history与mutation
- **GIVEN** cross-product让store/branch/SHA/hash/path/dist JSON/root hash、readiness与readback ancestry依次失败，并记录全部Git与filesystem calls
- **WHEN** direct lineage Run执行
- **THEN** pre-Git validation、readiness、ancestry、parent-history、optional base-history与reuse/mutation严格按本requirement排序；invalid artifact/hash为zero Git，dirty/MERGE在history前停止，ancestry在`FindLatest`前停止

#### Scenario: changed artifact creates exact two-parent merge
- **GIVEN** current dist hash变化且connected/root/source identities stable
- **WHEN** lineage运行
- **THEN** 创建deterministic chained artifact commit与exact two-parent native deploy merge，重新inspect trailers/tree/parents后才返回full commits；只对artifact SHA承诺跨执行稳定

#### Scenario: Unicode EqualFold JSON extension
- **GIVEN** candidate tree分别包含`.json|.JSON|.Json|.jſon` extension且body invalid，并有非fold-equivalent extension control
- **WHEN** artifact commit或native merge candidate tree验证
- **THEN** 四个EqualFold variants均按JSON拒绝，control按non-JSON处理；ASCII-only/lowercase-only classifier mutant失败

#### Scenario: lineage failure不回滚local residue
- **GIVEN** injectable failures覆盖temp-index close/remove/deferred cleanup、object写入后验证、native merge candidate validation、native commit与commit后parents/tree/trailer/ancestry/readback-path检查
- **WHEN** lineage返回terminal failure
- **THEN** temp index、unreferenced objects、merge/index state或已移动branch按实际mutation point保留，report只给fixed local inspection/recovery guidance且不自动abort/reset/prune；对应Cannot Claim存在

#### Scenario: exact artifact object construction与epoch child
- **GIVEN** sorted frozen files、optional previous artifact与source epoch输出分别为Unicode-whitespace-wrapped digits、very-long digits、nonnumeric或synthetic raw sentinel
- **WHEN** fake/local Git记录object construction
- **THEN** temp index→read-tree→每file hash/write-index→write-tree→exact `%ct` epoch→commit-tree→trim/full-SHA→reinspect顺序、stdin/env/process policy逐项成立；long digits不被Rust整数gate前移，nonnumeric/sentinel安全失败且不泄漏

#### Scenario: artifact source mismatch是late consumer gate
- **GIVEN** Plan gate head为A，deploy-plan manifest稳定记录另一个existing full SHA B，且lineage spawn前current source恢复A
- **WHEN** source revalidation通过、low-level lineage运行并返回source B
- **THEN** child可先产生artifact objects/native merge，随后high-level因B不等于A拒绝并保留local-residue Cannot Claim；pre-spawn equality/zero-mutation mutant失败

#### Scenario: lineage report consumer authority分层
- **GIVEN** 单改lineage report bytes，或共变report+manifest registration后分别改变authoritative、evidence-only、nonempty canonical readback subset/alternate、empty/unsafe/unproven readback path
- **WHEN** high-level consumer读取并进入下游freeze
- **THEN** 单改bytes与authoritative drift失败；evidence-only共变按source接受；nonempty canonical subset/alternate不重算union但仍经过content/deletion gate；empty/unsafe/unproven path失败

#### Scenario: lineage writer unique但co-mutated consumer duplicate不提前硬化
- **GIVEN** normal writer sorted-unique control，以及manifest registration与report一起共变为duplicate present或duplicate governed-missing path
- **WHEN** runtime consumer不fresh diff/union/dedupe而传给freeze/readback
- **THEN** present的首项执行一组`ls-tree`+`cat-file`、第二项在其Git query前失败；missing的两项各执行deploy-missing与完整deletion-evidence sequence，再由low-level expected-missing duplicate gate在temp/Shopify均0时失败。Consumer-side sorted/unique gate、missing第二项短路或进入Shopify的mutant失败

#### Scenario: native conflict stops only this deploy
- **GIVEN** artifact与connected theme edits产生native conflict
- **WHEN** merge运行
- **THEN** report含sorted paths、continue/abort guidance并保留index；push/readback skipped，未触发自动abort或remote write

### Requirement: serial execution、CAS push 与failure truthfulness

Execute SHALL构造schema version 1 report，初始`status=incomplete`、`deployment_status=not_started`、steps pending、Theme Check status按mode为`not_requested|pending`。它必须串行执行steps；任何失败将当前step标记failed、后续skipped，并保留safe-projected source commit before/after、fixed stop reason与已有allowlisted evidence。`SourceCommit()` raw output可在memory用于before/after fallback，Report required `source_commit_before|after`在full lowercase SHA时保留，否则exact为`<unavailable-or-noncanonical>`。Native pull的L0/D0/M0先保持source call prefix。High-level sync-result identity gate只在returned `DeployRef` (M0) nonempty时运行，并在任何值进入plan/Git/self-command前同时要求M0、`RemoteDeployRef` (D0)、`ConnectedHeadBefore` (L0)为full lowercase SHA；任一失败将sync step改failed、后续skipped并直接返回，zero `SourceCommit after`。若returned M0 exact empty，source跳过三项gate与全部plan/flag update，忽略同一Result中empty/malformed L0/D0，把sync step标passed并继续下一step；这不是更严格Rust可补的“incomplete result” rejection。后续只有真正即将作为argv/authority使用的identity仍受global full-SHA hard gate。Plan/step中commit identity只在validated SHA时出现；branch ref字段只能是从validated deploy branch重建的`origin/<deploy-branch>`。

Connected sync MUST使用non-interactive native pull，冻结`L0` local head、`D0` origin head与`M0` merged head，并证明M0同时descend L0/D0、worktree仍ready、source root fetch到相同D0且remote CAS未移动。Conflict不自动abort。`ValidateExecution` exact order先为resolved target→request branch equality→target branch equality→connected-root nonempty/non-sentinel→plain `os.Stat` accessible且`IsDir`→deploy branch nonempty→Background readiness→frozen origin nonblank→Background origin identity compare。`os.Stat`跟随symlink，只要求最终target directory；不得改成Lstat/symlink rejection或把filesystem/readiness换序。

Readiness exact先以Background运行`git -C <root> rev-parse --abbrev-ref HEAD`，再运行`git -C <root> status --porcelain --untracked-files=all --ignored=matching`。两者structured argv、no cwd/stdin/env override、CombinedOutput、无inner timeout/WaitDelay、single wait；whole combined bytes先按frozen Unicode 15 TrimSpace，branch逐byte等于deploy branch，status再按literal LF split，只允许empty lines与`!! .shopify/` prefix rows，任何其它tracked/untracked/ignored row均阻断。由于是CombinedOutput，success child写stderr也会污染whole normalized value并可使branch/status失败；不得换成stdout-only Output或raw/no-trim parser。

上一段只描述executor `ValidateExecution`的两项readiness；它随后才做两项origin identity compare且不再读取HEAD。Plan前initial inspection则使用本spec已冻结的identity→readiness→stdout-only HEAD五项prefix，不能把两处顺序或child count统一。

Connected origin identity的fetch/push children随后也按exact order运行`remote get-url origin`→`remote get-url --push --all origin`，复用同一Background/no-timeout CombinedOutput family。Fetch whole output按冻结Go Unicode 15.0.0 `TrimSpace`规范化；push也先whole-output TrimSpace，再按literal LF拆行并对每行再次TrimSpace。规范化后必须exact一条nonempty push URL且逐byte等于规范化fetch URL；任一规范化URL含CR、LF或NUL均malformed，successful stderr同样污染CombinedOutput。Fetch/push normalized identities在计划时冻结，execute与push前重新比较，但raw与normalized bytes都只存于nonserialized in-memory secret container，相关command output不进入普通captured diagnostic，identity error不得格式化URL。Source没有project/connected distinct-repository gate：二者为同一repository时仍按相同readiness/lineage/CAS流程处理，不得在Rust中新增拒绝。

Connected origin identity也是离散sample，不是actual network-child binding：Plan、`ValidateExecution`与push紧前各自读取`remote get-url`，但native pull/source fetch/push/post-push或ambiguous `ls-remote`继续使用literal remote name `origin`；实现不锁`.git/config`，也不把frozen raw URL作为argv。最后一次identity sample之后若config被换绑到另一repository，并在network children期间保持自洽，source可能仍让push/ref readback通过。执行过connected network Git child的report必须保留`connected origin identity samples do not bind subsequent Git network children` Cannot Claim；Rust不得无声改成credential-bearing URL argv或声称sample证明了实际remote。Injectable fake必须覆盖identity→push间swap并恢复/保持的新remote情形。

Native pull failure order MUST保持source的非短路观察：先freeze L0，运行pull并保留`pullErr`，随后无论pull成功/失败都运行`rev-parse origin/<deploy-branch>`读取D0；D0 read error优先于pull error。只有D0成功且pull失败时才运行`git diff --name-only --diff-filter=U -z`检查conflicts；conflict-inspection error又优先于普通pull failure，存在conflict则保留index与manual abort guidance，不存在则返回generic pull failure。L0/D0/M0 raw identity与pull/conflict diagnostic仍受taint边界：原call/error precedence先成立；随后只有full lowercase SHA可继续进入ancestor/self-command，conflict path只按global canonical allowlist投影，其余设置withheld status。

Sync在source-origin fetch/D0 equality后还执行exact local object availability boundary。先以caller context运行`git -C <source-root> cat-file -e <M0>^{commit}` CombinedOutput；成功即short-circuit且不fetch。任意error category都被该probe吞掉并继续运行`git -C <source-root> fetch --no-tags --no-write-fetch-head <connected-root> <M0>` CombinedOutput，再运行相同cat-file probe复验。三者structured argv、no cwd/stdin/env override、无inner timeout/WaitDelay、single wait；不得套network noninteractive env、改用object copy/Git library或区分初次probe错误后不fetch。Local fetch可能已经把objects写入source object database；fetch后任一failure不rollback、不写FETCH_HEAD，并append `source object database may retain objects from local commit-availability fetch after failure` Cannot Claim。Raw diagnostics只保留safe category。

在上述local object availability之前，sync必须先把connected D0映射到source root的tracking ref。Exact顺序为sync mode/readiness→2分钟network family运行`git -C <source-root> fetch origin refs/heads/<deploy-branch>:refs/remotes/origin/<deploy-branch>`→caller executor context、no-timeout CombinedOutput family运行`git -C <source-root> rev-parse origin/<deploy-branch>`→Unicode 15 whole TrimSpace并逐byte要求source D0等于connected D0→local availability。Availability成功后才以15秒stdout-only remote-ref family运行`git -C <source-root> ls-remote --refs origin refs/heads/<deploy-branch>`，并要求canonical result逐byte等于frozen connected D0，成功后才返回sync result。这个final CAS的repository root必须是source root，不是connected root；两个root即使origin不同也不替换root或重采样connected origin identity。Fetch使用non-interactive env、null stdin、no cwd、250ms WaitDelay/single wait；lookup则no cwd/env override、null stdin、无inner timeout/WaitDelay、single wait，success stderr会污染combined result。Destination refspec不可省略或改成branch shorthand/FETCH_HEAD-only；lookup不得提前、改成stdout-only Output/15秒remote-ref runner；tracking mismatch必须在availability child0停止，final CAS lookup error或mismatch也必须停止而不能返回success。

Connected native pull、source deploy-ref fetch与push默认timeout 2分钟、wait delay 250ms；exact remote ref helper拒绝nonpositive timeout且zero child，正常使用15秒`context.WithTimeout`、250ms `WaitDelay`与`git -C <root> ls-remote --refs origin refs/heads/<deploy-branch>`。该child structured argv、no cwd、null/uninherited stdin、non-interactive env、`Cmd.Output()` stdout-only parse、single wait；successful stderr被discard且不能污染valid stdout，nonzero时只由`ExitError`内部captured stderr参与in-memory classification。若derived command context deadline exceeded且parent context仍nil error，分类为internal timeout；parent cancel/deadline不冒充internal timeout，按wrapped child/context category失败。不得复用identity/readiness CombinedOutput runner。

Remote-ref parser先按frozen Go Unicode 15.0.0 `TrimSpace`处理whole stdout，empty=not-found；再按literal LF split且必须exact一行；最后按Go Unicode 15.0.0 `strings.Fields`语义（一个或多个IsSpace rune均为separator）拆成exact两项，第一项必须full lowercase SHA，第二项必须exact ref。因此single/multiple ASCII space、tab、CR与Unicode 15 whitespace均可作为field separator，literal-tab-only parser不兼容；malformed raw line不得进入error。

Remote-ref helper的repository root由call site决定且属于authority contract，不能从adapter default、project root或最近一次Git child推导：

| call site | exact `git -C` root | context family |
|---|---|---|
| sync local availability后的final D0 CAS | `<source-root>` | sync caller context进入15秒stdout-only helper |
| push command前D0 preflight | `<connected-root>` | executor context进入15秒stdout-only helper |
| push child success后的post-ref verification | `<connected-root>` | executor context进入15秒stdout-only helper |
| direct ExitError ambiguous readback | `<connected-root>` | 独立15秒`WithoutCancel` outer context再进入stdout-only helper |
| readback content通过后的final remote CAS | `<connected-root>` | executor context进入15秒stdout-only helper |

四个connected-root call不得因sync特殊支使用source root而被统一；sync也不得反向改用connected root。Source/connected roots指向不同fake origin时，各call必须只接受本表authority的response。

以上network Git commands的non-interactive environment必须复现下列algorithm，而不能只断言几个最终变量：

1. Lookup从parent env尾部向前扫描，key按frozen Unicode 15 `strings.EqualFold`比较，因此last equal-fold entry wins。`GIT_ASKPASS`与`SSH_ASKPASS`只用Unicode TrimSpace判断blank；nonblank value原bytes保留，blank fallback `/usr/bin/false`。是否存在SSH askpass也只由该blank test决定。
2. `GIT_SSH_COMMAND`与`GIT_SSH` lookup结果都先Unicode TrimSpace，后续使用trimmed value。无command但有`GIT_SSH`时，把整个trimmed executable作为一个shell argument：外层single quote、内部apostrophe替换为exact `'"'"'`，再追加` -oBatchMode=<mode>`；两者都empty时使用`ssh -oBatchMode=<mode>`。
3. SSH askpass absent时`mode=yes,SSH_ASKPASS_REQUIRE=never`，present时`mode=no,SSH_ASKPASS_REQUIRE=force`。Existing command用Go regexp exact `(?i)(-o\s*BatchMode\s*=\s*)(yes|no|ask)`替换全部matches，只改value并保留每个prefix的原case/ASCII-`\s` whitespace；无match时追加` -oBatchMode=<mode>`。
4. 移除被override的source entries时，对`=`前key运行frozen Unicode `strings.ToUpper`再与ASCII override map key exact比较；这一步不得误写成前述EqualFold lookup。保留其它source entries原顺序，随后按exact顺序append `GIT_TERMINAL_PROMPT=0,GCM_INTERACTIVE=never,GIT_ASKPASS=<value>,SSH_ASKPASS=<value>,SSH_ASKPASS_REQUIRE=<value>,GIT_SSH_COMMAND=<value>`。
5. Native pull再通过同一ToUpper/exact removal helper last-wins覆盖`GIT_MERGE_AUTOEDIT=no,GIT_EDITOR=true,GIT_SEQUENCE_EDITOR=true`；这三个map append之间的顺序因source map iteration不属于合同，但最终process environment的last-wins values属于合同。

这些policy不适用于前述source branch gate fetch。Tests必须覆盖duplicate/case/long-s env keys、whitespace-only与raw-preserved askpass、trimmed SSH command/executable、apostrophe quoting、multiple BatchMode matches、无match append及editor override values。

Child cwd/context policy也按call family冻结。Sync/pull/source-fetch commands依靠structured `git -C <root>`且不设置child cwd；remote-ref同样no cwd但必须使用上一段stdout-only Output family。Generic artifact、lineage与push command设置cwd为adapter project root（仅root nonempty时），stdin null/uninherited、stdout/stderr combined capture、parent env继承并single wait；artifact/lineage只受caller executor context约束且没有额外timeout/WaitDelay，push另有2分钟timeout、250ms WaitDelay及上述non-interactive env。Readback与Theme Check沿各自requirement的Shopify process policy。不得把sync的no-cwd override套到self-command、把remote-ref统一成CombinedOutput，或给artifact/lineage偷偷增加network timeout。

Execution `Step.evidence`是closed safe schema，generic map编码按key byte-lexicographic排序。任何step失败只能保留对应success/ambiguous allowlist中在failure point前已观察的字段，再加required `failure_phase`、optional `process_category`与optional `exit_status`；`process_category` closed enum为`start|nonzero|cancelled|timeout|io|decode|validation`。不得出现`output|pull_output|source_fetch_output|*_error`、raw/trimmed output或其digest。Failure phase closed enums为：

- sync：`local-head|pull|remote-head-after-pull|conflict-inspection|identity-validation|merged-head|local-ancestry|remote-ancestry|connected-readiness|source-fetch|source-remote-head|commit-availability|final-remote-cas|result-identity`；
- artifact：`command|runtime-report-load|report-decode|governance-validation|structured-result`；
- lineage：`source-revalidation|artifact-authority|command|runtime-report-load|report-decode|report-binding|governed-commit-validation|readback-path-authority`；
- push：`source-revalidation|target-revalidation|artifact-authority|command-binding|remote-preflight|parent-ancestry|governed-binding|deploy-delta|origin-revalidation|push-command|post-push-remote-binding`；
- readback：`artifact-authority|path-authority|expected-freeze|pull-polling|result-construction|final-remote-cas|artifact-reachability`；
- Theme Check：`input-freeze|snapshot-materialization|cli-identity|text-process|json-process|text-parse|json-parse|consistency|ratchet`。

Passed evidence必须逐step使用以下exact key sets；不得省略success-required key或添加source child output：

- sync：`connected_head_after_pull,local_head_before,non_interactive=true,post_pull_validation="passed",pull_command,pull_status="succeeded",remote_cas_head,remote_head_after_pull,remote_head_status="resolved",source_fetch_status="succeeded",source_remote_head,sync_mode`，其中mode closed为`up-to-date|fast-forward|local-ahead|merge`；failure另可有canonical `conflict_paths`、`conflict_paths_withheld`与rebuilt `recovery_abort_command`；
- artifact：`artifact_published,artifact_root_sha256,deliverable,evaluation_ref,evaluation_sha256`；
- lineage：`artifact_commit,artifact_root_sha256,deploy_commit,lineage_commit,outcome,parent_commit,readback_base,readback_paths,readback_paths_withheld=false,source_commit`，outcome closed为`merged|reused`；
- push：`deploy_commit,deploy_content_changed,deploy_delta_path_count,deploy_delta_paths,deploy_delta_paths_withheld,post_push_verification_status="passed",push_command_attempted=true,push_command_status="succeeded",push_command_succeeded=true,push_result,remote_sha`，push result closed为`updated|up_to_date`；changed与count基于raw nonempty NUL entries，paths仅为canonical sorted subset；
- readback：`artifact_commit,artifact_root_sha256,expected_missing_paths,final_remote_cas_status,final_remote_sha,readback_attempts,readback_expected_deploy_commit,readback_expected_source,readback_poll_interval,readback_poll_timeout,theme_id,theme_name,verified_paths`；`expected_missing_paths` key always present，remote no-deletion=`[]`、remote deletion=payload-order array、local/non-remote=`null`。Remote-write success要求CAS=`passed`且artifact commit存在；local/non-remote seam exact为CAS=`not_applicable`、`final_remote_sha=""` key仍present，仅omit `artifact_commit`。Remote lookup unavailable同样必须保留present empty SHA并标CAS failed；mismatch保留actual canonical SHA/CAS failed；remote match后artifact identity missing保留governed canonical SHA/CAS passed但step失败。不得用Option/omitempty/drop-empty移除required empty final SHA或expected-missing key；
- Theme Check使用专用closed schema，不复用ordinary process evidence。

Ordinary failure不能把“memory中已经观察”泛化成“允许写入evidence”。下表把required `failure_phase`及optional `process_category|exit_status`称为diagnostic keys；表中domain keys以外全部absent。Safe credential divergence只可删掉source raw字段，或在下述固定位置以status/withheld/sentinel替换；不得把attempt count、delta、child output、loaded report prefix或其它memory observation升格为新evidence。

Sync partial evidence使用下列closed prefixes：

- `P` exact为`local_head_before,remote_head_after_pull,pull_command,non_interactive=true,pull_status,remote_head_status`；两个status分别只为`succeeded|failed`与`resolved|failed`，required SHA按全局canonical-or-sentinel规则；
- `M=P+connected_head_after_pull`；
- `R=M+post_pull_validation="passed"+sync_mode`；
- `S=R+source_fetch_status="succeeded"+source_remote_head`；
- full sync success exact为`S+remote_cas_head`，与上面的success key set相同。

Sync failure phase到domain evidence的映射exact为：`local-head=empty`；actual pull attempt完成且D0 resolved后的`pull=P`，其中successful conflict inspection还exact加入`conflict_paths,conflict_paths_withheld`，source观察到nonempty conflict时才加入rebuilt `recovery_abort_command`；`remote-head-after-pull=P`且remote status failed；`conflict-inspection=P`；`merged-head=P`；`identity-validation|local-ancestry|remote-ancestry=M`；`connected-readiness=M+post_pull_validation="failed"`；`source-fetch=R+source_fetch_status="failed"`；`source-remote-head=R+source_fetch_status="succeeded"`，只有source remote lookup成功后发生mismatch时才再有`source_remote_head`；`commit-availability=S`；`final-remote-cas=S`且只有lookup成功后发生mismatch时才再有`remote_cas_head`；high-level `result-identity=empty`，因为source在RunStep success后的三SHA gate失败分支没有把returned result evidence赋给report step。不得用uniform failure reducer清空这些逐步增长的prefix，也不得在earlier phase预填later key；同样不得因child返回了nonempty success evidence就把`result-identity`升格为full prefix。

其余step的failure shape exact为：

| step/failure point | domain evidence（diagnostic keys除外） |
|---|---|
| artifact command nonzero，或ShellAdapter内部`runtime-report-load|report-decode|governance-validation`在构造successful StepResult前失败 | empty |
| artifact RunStep success后high-level发现`structured-result` missing，或对returned ArtifactReport执行第二次`governance-validation`失败 | exact allowlisted artifact result keys `artifact_published,artifact_root_sha256,deliverable,evaluation_ref,evaluation_sha256`；returned arbitrary/unknown map key仍被closed schema丢弃 |
| lineage 任一`source-revalidation|artifact-authority|command|runtime-report-load|report-decode|report-binding|governed-commit-validation|readback-path-authority` failure；只有全部report/binding/governed gates通过后才构造success result | empty |
| push `source-revalidation|target-revalidation|artifact-authority|command-binding|remote-preflight|parent-ancestry|governed-binding|deploy-delta|origin-revalidation` failure，或`push-command`的start/pre-spawn-cancel/`exec.ErrWaitDelay`等non-ExitError | empty；即使delta已算出，origin revalidation failure也不得泄漏delta |
| push direct ExitError | exact ambiguous key set；不得改成empty |
| push child success后post-ref lookup/mismatch | exact success prefix，加failed post-verification fields；lookup失败无`remote_sha`，mismatch有actual canonical `remote_sha` |
| readback `artifact-authority|path-authority|expected-freeze|pull-polling|result-construction` failure | empty；已知attempt count也不得写入 |
| readback content Result成功后的`final-remote-cas` | exact readback success key set去掉`artifact_commit`，并按本requirement前述unavailable/mismatch分支保留required final SHA/CAS值 |
| readback final CAS成功后的`artifact-reachability` identity missing | exact readback success key set去掉`artifact_commit`，final SHA为governed canonical、CAS passed |
| Theme Check在ratchet result构造前的任一failure，包括candidate/baseline input、snapshot、identity、text/JSON process/parse/consistency/stability failure | empty |
| Theme Check actual ratchet comparison不通过 | 本spec Theme Check safe evidence段定义的full ratchet evidence exact key set；不得清空 |

这里的empty通常表示JSON evidence只含diagnostic keys，不是省略required `failure_phase`。唯一source-faithful例外是successful candidate/baseline run后的after-identity child failure：source主动丢弃child cause并返回empty StepResult，因此该step省略整个`evidence` key。Artifact/lineage child成功产生的stdout、runtime report existence和readback polling attempts仍可控制error/exit/call order，但都不改变各自冻结的empty shape。

Lineage high-level consumer还必须重新绑定outcome，而不是只信report或做merge-base近似。它先对`report.lineage_commit`执行完整`InspectDeployMerge`，核对artifact/store/root，再执行exact parent query。`merged`要求`deploy_commit=lineage_commit`且lineage first parent exact为frozen `M0=plan.deploy_ref`；`reused`要求`deploy_commit=M0`，随后额外以workflow CombinedOutput family运行`git -C <connected-root> rev-list --first-parent <deploy_commit>`，stdout按frozen Unicode TrimSpace/Fields解析，并只检查validated `lineage_commit`是否为其中一个field。该rev-list fields不再进入其它child argv。不得用merge-base、inspector cache或report assertion代替此extra reused call；merged path不得多跑该reused rev-list。

High-level artifact/lineage step report loader保留另一个独立TOCTOU窗口：exact顺序为`runartifact.Load`→manifest status succeeded、clean、attached→`ValidateArtifacts`全部entries→payload-order first exact report entry metadata→plain `os.ReadFile(<run>/reports/<name>)`。它不调用`ValidateManifestParity`，最后ReadFile也不复验manifest hash/size、inode或与刚才ValidateArtifacts读到的bytes相等；若hook在validation后替换report，新bytes只受随后strict report decoder与相应semantic/authority gates约束。Rust不得把最后read绑定到旧registration bytes或跳过前述validation；第一次进入该loader后报告还须保留`runtime step report final read is not identity-bound to prior artifact validation` Cannot Claim。

Push command nonzero的ambiguous evidence exact使用`deploy_commit,deploy_content_changed,deploy_delta_path_count,deploy_delta_paths,deploy_delta_paths_withheld,post_push_verification_stage="push-command-outcome",post_push_verification_status="incomplete",push_command_attempted=true,push_command_status="ambiguous",push_command_succeeded=false,push_result,remote_binding_readback_attempted=true,remote_binding_status,remote_sha?`；binding status closed为`deploy_merge_confirmed|deploy_merge_not_confirmed|readback_failed`。Push child success但post-binding失败使用success prefix中已观察字段，并把`post_push_verification_status="failed",post_push_verification_stage="remote-binding"`，不得记录raw error；无论post-ref lookup unavailable还是返回canonical mismatch，structured evidence都不得含`remote_sha`，因为source只把mismatch SHA放入error text而没有写入StepResult。Readback content已passed但final CAS/artifact reachability失败时保留上述readback content fields与passed `Result`：lookup unavailable必须保留present empty `final_remote_sha`/CAS failed，mismatch保留actual canonical SHA/CAS failed，remote match后artifact identity missing保留governed canonical SHA/CAS passed，另加对应failure phase；不得把content事实删掉、omit required empty key或把step误标passed。

Execution step `summary`同样closed：pending/skipped保留Plan canonical summary；passed依次为`Connected deploy branch synchronization completed (<sync_mode>)`、`Deploy artifact governance validated`、`Governed artifact lineage validated`、`Deploy branch push and post-push remote-ref verification passed`、`Shopify theme readback passed and final remote CAS matched`、`Pre-push Theme Check passed`或`Post-readback Theme Check passed`。Failed summary通常使用exact template `step <step-id> failed during <failure_phase>`；after-identity child failure是唯一source exception，summary exact为`Shopify CLI identity changed during Theme Check`且没有structured evidence。Detail只通过冻结的safe category/context/action进入top-level error，不得拼接raw child output。

`SourceCommit` call count是独立可观察合同：Execute入口始终调用一次before。`ValidateExecution` failure、source gate revalidation failure、target revalidation failure、artifact-authority precheck failure、generic `RunStep` error、artifact child success后missing/invalid structured report及normal loop termination各再调用一次after；validator通过后target absent/unresolved、push进入loop但缺deploy commit、或sync child success且M0 nonempty时三SHA gate失败不会调用after。M0 empty不在该early-return分支，继续后由下一step结果决定after count。After lookup error/empty只回退before。Rust不得用RAII finalizer把所有return统一为一次after，也不得因safe projection跳过source call。

Push前 MUST证明：

- source gate与Shopify target fresh；
- governed deploy commit、artifact/lineage parents/trailers/tree与readback paths仍匹配plan；
- remote ref仍等于frozen D0；deploy parent descend D0；
- command exact为non-force `git -C <connected-root> push origin <governed-sha>:refs/heads/<branch>`；`-C`及root的位置不可省略、后移或改成cwd，因为push process cwd另保持project root；
- connected origin identity未漂移。

Pre-push child prefix在上述proof内也属于exact contract：15秒stdout-only remote-ref preflight冻结D0→executor-context `git -C <connected-root> merge-base --is-ancestor <D0> <M0>` CombinedOutput→source-exact frozen binding复核→executor-context `git -C <connected-root> diff --no-renames --name-only -z <D0> <governed-deploy-commit> --` CombinedOutput→executor-context connected origin identity fetch/push两child→push。这里的frozen binding复核在reused happy path exact只有deploy parents与first-parent history两个Git children；merged路径复核对应parent relation。完整trailer/tree/blob/readback-path inspection已经由lineage report consumer完成，push preflight MUST NOT重复它；否则会增加18个可观察Git children并改变失败顺序。Ancestor与delta两child均structured argv、no cwd/env override、null stdin、无inner timeout/WaitDelay/output cap且single wait；不能换Git library/Output、改变from/to、删除`--no-renames`或末尾literal `--`，也不能把origin sample移到delta前。Ancestor success不解析combined bytes但不得持久化；delta success把combined bytes按NUL split、丢empty、对每个raw entry做host ToSlash、随后byte sort，因此success stderr同样可能污染raw delta count/path集合，之后只能经global safe path projection保留subset/withheld。任一precommand failure按closed failure-shape table返回empty domain evidence，不能泄漏已经计算的delta。

`push_result`在command前由fresh pre-push remote SHA分类：它exact等于governed deploy commit时为`up_to_date`，否则为`updated`。这个分类不授权no-op optimization；两支都必须spawn并Wait exact一次上述non-force push child，随后exact一次post-push remote-ref lookup。只有post-ref exact match才通过，因此`up_to_date`不得靠伪造`push_command_attempted=true`跳过child，也不得省略post-ref或改写为`updated`。

Push成功后必须立即read remote ref并exact等于governed commit，才可设置`pushed_ref`与`deployment_status=pushed`。Push error分类由`CombinedOutput`返回error的direct concrete type决定，而不是统一按nonzero/timeout概念判断：只有direct `*exec.ExitError`（普通child nonzero，以及child已成功spawn后被CommandContext kill所产生的ExitError）进入ambiguous path，并在独立15秒`context.WithoutCancel` readback context中查询exact remote SHA；若已等于governed commit，报告remote binding已确认但整体仍返回error/incomplete；若不等或查询失败，明确未确认。Start/missing executable、pre-spawn already-cancelled context与child exit0但descendant继续持有combined pipes超过250ms所产生的`exec.ErrWaitDelay`都不是direct ExitError，返回ordinary empty StepResult failure且remote-ref readback count=0。不得用`errors.As`或“任何push error都ambiguous”扩大readback，也不得把所有timeout/cancel缩成zero readback；post-spawn cancellation仍走ExitError/readback。任何分支都不能简单声称未写入。

Report `cannot_claim`不是open-ended字符串集合，而由下列ordered base vectors和conditional reducer生成：

- `initial/local/pre-theme-check`使用前述Plan initial七项；
- `pushed/readback-incomplete` exact为`Shopify Connector readback has not been completed`、`Shopify theme publish has not been executed`、`all configured store rollouts have not been completed`、`Shopify connected branch is operator-declared and not independently read from Shopify`、`OpenSpec-native evidence finalization has not been completed`、global runtime safety suffix；
- `push-verification-incomplete`在上一vector最前加入`deploy branch push final verification is incomplete`；
- `final-cas-incomplete` exact为`deploy branch final remote CAS is incomplete`、`Shopify theme publish has not been executed`、`all configured store rollouts have not been completed`、`Shopify connected branch is operator-declared and not independently read from Shopify`、`OpenSpec-native evidence finalization has not been completed`、global runtime safety suffix；
- `passed` exact为`Shopify theme publish has not been executed`、`all configured store rollouts have not been completed`、`Shopify connected branch is operator-declared and not independently read from Shopify`、`OpenSpec-native evidence finalization has not been completed`、global runtime safety suffix；
- `post-theme-check-failed` exact为`post-deploy Theme Check did not pass`、`artifact reachability through the deploy merge second parent does not prove Theme Check passed`、`Shopify theme publish has not been executed`、`all configured store rollouts have not been completed`、`Shopify connected branch is operator-declared and not independently read from Shopify`、`OpenSpec-native evidence finalization has not been completed`、global runtime safety suffix。

上面每个`global runtime safety suffix`逐byte等于Plan第七项，不是open placeholder；仅为避免在六个vector中重复长文。Reducer按first occurrence去重且始终把它放在该base末尾，随后才按下一段添加conditional limitations。

Reducer保持first occurrence并按exact顺序应用条件：full passed且mode none时在base前加入`Theme Check was not requested and the deploy merge cannot be claimed as Theme Check passed`；full passed或post Theme Check failure已知no-content时，再把`this deploy changed no theme-tree content and does not prove a Shopify Connector content write`放在base前、但排在前述none限制之后。随后按实际step顺序append limitations：第一次进入post-run runtime Load/ValidateArtifacts时按`runtime manifest and artifact validation symlink preflight does not bind subsequent file reads`→`runtime step report final read is not identity-bound to prior artifact validation`；第一次运行connected network Git child时append `connected origin identity samples do not bind subsequent Git network children`；local commit-availability fetch一旦attempt则append `source object database may retain objects from local commit-availability fetch after failure`；每个实际Theme Check step使用closed projection order：首次attempt local config read时append `Theme Check config filesystem reads are not regular-file, identity-bound, or internally bounded`，identity sampling/child开始后append `Theme Check executable identity samples do not bind intervening child executions`，snapshot parent创建后append `Theme Check temporary snapshot cleanup outcome is not observable`，actual JSON child开始时append `Theme Check JSON child capture has no internal timeout or output bound`；第一次进入no-context governed blob helper时append `governed readback Git blob lookup has no internal timeout or cancellation context`；每个readback attempt append `readback temporary-directory cleanup outcome is not observable`；lineage failure按mutation point append `lineage temporary-index cleanup outcome is not observable`和/或`lineage failure does not prove local Git state was rolled back`。不得加入dynamic path、child error或company/store-count文案。

Status projection使用下列closed matrix，不能由实现用一个泛化success/failure reducer重写：

| stop/outcome | report status | deployment status | Theme Check / readback事实 |
|---|---|---|---|
| `ValidateExecution`、target unresolved或loop内source/target/artifact precheck失败 | `failed` | `not_started` | Theme Check保持initial；对应step failed或全部skipped |
| pre Theme Check child/parser/ratchet失败 | `failed` | `not_started` | Theme Check=`failed`，push及以后skipped |
| sync/artifact/lineage `RunStep`失败 | `failed` | `failed` | 当前step failed，后续skipped |
| sync success result的M0 nonempty且L0/D0/M0任一invalid，或artifact child success但structured result missing/invalid | `failed` | `not_started` | 当前step改为failed；没有远程事实；sync identity failure zero SourceCommit after；artifact high-level failure保留已赋给step的closed 5-key result evidence并调用after |
| sync success result的M0 exact empty（L0/D0任意） | sync step结束时保持`incomplete`，随后由后续step决定 | `not_started`直到后续改变 | sync step passed，plan/flags保持原值；不把empty result本身当failure |
| push direct ExitError后remote exact SHA confirmed | `incomplete` | `pushed` | `pushed_ref`存在，push step failed，后续skipped |
| push direct ExitError后remote mismatch/readback failed，或push child success但post-binding失败 | `incomplete` | `failed` | `pushed_ref` absent，push step failed，远程结果不被假定 |
| push start/pre-spawn-cancel/`exec.ErrWaitDelay`等non-ExitError | `incomplete` | `failed` | empty StepResult、remote-ref readback 0，远程结果仍不得假定 |
| readback polling/content失败 | `incomplete` | `pushed` | readback step failed，passed Result absent |
| content Result passed但final CAS lookup/match失败 | `incomplete` | `readback_verified` | passed Readback保留、readback step failed、CAS evidence failed |
| content与final CAS passed但artifact reachability identity missing | `incomplete` | `readback_verified` | passed Readback与CAS事实保留、readback step failed |
| post Theme Check失败 | `incomplete` | `readback_verified` | Readback passed、Theme Check failed |
| full governed commit+confirmed push+passed readback，且requested Theme Check也passed | `passed` | `readback_verified` | Readback passed；Theme Check=`passed|not_requested` |

`publish_invoked`始终false；Live target也不得声称Live。Final CAS failure不得把passed content Result回滚成failed Result，也不得把readback step误标passed。

#### Scenario: exact-ref non-force push
- **GIVEN** remote D0、M0与governed deploy SHA均冻结且fresh
- **WHEN** push step运行
- **THEN** fake git收到exact argv `git -C <connected-root> push origin <governed-sha>:refs/heads/<branch>`、唯一refspec且无`--force`，process cwd仍为project root，post-push remote SHA match后才记录pushed；omit/reorder `-C <connected-root>`、cwd替代或force mutants失败

#### Scenario: up_to_date仍执行push与post-ref
- **GIVEN** fresh pre-push remote SHA exact等于governed deploy commit，并以不等分支作control
- **WHEN** push step运行并记录result、child与remote-ref lookup
- **THEN** equal分支先分类为`up_to_date`但仍为push child1/post-ref1，不等分支为`updated`且同样push child1/post-ref1；两支都只有post-ref match才passed。Skip-push、skip-post-ref、伪造attempted evidence或把equal分支改为`updated`的mutants失败

#### Scenario: origin sample不绑定actual network child
- **GIVEN** frozen identity sample通过后，injectable fake在push前把literal `origin`换绑到另一remote，并让push与后续ls-remote在新remote自洽
- **WHEN** source-compatible command sequence完成
- **THEN** argv仍使用literal `origin`且不泄漏raw URL，report保留sampling-gap Cannot Claim；不得声称sample证明actual remote或无声改用URL argv

#### Scenario: push delta path是safe evidence projection
- **GIVEN** pre-push diff依次返回canonical-only、unsafe-only及mixed invalid-UTF8/control/foreign-root/synthetic-sentinel paths
- **WHEN** content-changed判定、evidence projection与push继续
- **THEN** bool/count始终按raw nonempty entry成立，JSON只保留canonical sorted subset并准确设置withheld；unsafe evidence-only path不新增flow failure，sentinel及digest count=0，按safe subset误算no-content mutant失败

#### Scenario: pre-push ancestor与delta child exact process contract
- **GIVEN** canonical D0/M0/deploy identities，fake ancestor/delta覆盖success、error及success stderr sentinel，origin logger记录相对顺序
- **WHEN** push preflight运行
- **THEN** exact prefix为remote-ref→`merge-base --is-ancestor D0 M0` CO→governed binding→`diff --no-renames --name-only -z D0 deploy --` CO→origin identity；两child用executor ctx/no cwd-env-timeout/WaitDelay/single wait。Delta stderr按combined raw entries影响count后被safe projection withheld，ancestor/delta raw均不泄漏；Output/Git-library、argv reorder/漏`--`、wrong commits、origin-before-delta或precommand partial evidence mutants失败

#### Scenario: native pull failure仍读取remote与conflicts
- **GIVEN** pull分别success/fail，且随后D0 read或NUL conflict inspection分别success/fail/返回paths
- **WHEN** deploy-branch-sync运行
- **THEN** exact prefix始终为L0→pull→D0；pull fail+D0 fail返回D0 category且不inspect conflicts，pull fail+D0 success再inspect conflicts并按inspect error→conflict→generic pull顺序定首错；任何分支均不自动abort或继续artifact

#### Scenario: source deploy-ref fetch写exact tracking ref后才lookup
- **GIVEN** connected D0与canonical branch，fake source fetch/lookup覆盖success、stderr pollution、error与D0 mismatch
- **WHEN** sync通过connected readiness进入source-root阶段
- **THEN** exact为network `fetch origin refs/heads/<branch>:refs/remotes/origin/<branch>`→caller-context CombinedOutput `rev-parse origin/<branch>`→exact D0 equality→availability；fetch/lookup使用各自timeout/env/WaitDelay family。Omit destination、branch shorthand/FETCH_HEAD-only、wrong root、lookup-before-fetch、lookup Output/timeout/shared remote-ref runner或mismatch继续availability mutants失败

#### Scenario: local commit availability short-circuit与residue
- **GIVEN** first cat-file分别success或任意error，local fetch success/fail，second cat-file success/fail
- **WHEN** sync确保M0在source object database可用
- **THEN** existing path exact1 call；first probe error后local fetch失败为exact2 calls并保留fetch首错，fetch成功后才以相同cat-file复验并成为exact3 calls；各分支flags/context/process policy成立，fetch后failure保留objects/residue Cannot Claim，object-copy/libgit/network-env、initial-error-short-circuit或统一2/3-call mutants失败

#### Scenario: sync final remote CAS固定使用source root
- **GIVEN** source与connected root的fake origin返回不同remote SHA，且availability覆盖success/failure
- **WHEN** source tracking D0已经等于connected D0并继续sync
- **THEN** exact suffix为local availability→15秒stdout-only `git -C <source-root> ls-remote --refs origin refs/heads/<branch>`→canonical SHA逐byte等于frozen D0→return；wrong connected root、CAS-before-availability、skip CAS、CombinedOutput/no-timeout/network-family漂移、lookup error或mismatch后继续success mutants失败

#### Scenario: remote-ref call-site root authority不被统一
- **GIVEN** source、connected与adapter/project roots的fake `ls-remote`各返回不同canonical SHA
- **WHEN** 分别运行push preflight、push-success post-ref、direct ExitError ambiguous readback与content-pass readback final CAS
- **THEN** 四处exact使用`git -C <connected-root> ls-remote --refs origin refs/heads/<branch>`，只有sync final CAS使用source root；wrong adapter/source/project root、以最近child root推导、把五处统一成任一root或ambiguous丢失WithoutCancel outer context mutants失败

#### Scenario: ambiguous push readback
- **GIVEN** fake push direct ExitError分别为ordinary exit23与post-spawn cancellation，remote ref为match/mismatch/unavailable；另覆盖missing/start、already-cancelled pre-spawn，以及child exit0但descendant持有combined pipes超过250ms触发`exec.ErrWaitDelay`
- **WHEN** execute处理结果
- **THEN** 每个direct ExitError都exact一次15秒WithoutCancel remote-ref readback并按三种结果记录confirmed/not-confirmed/readback-failed；start/pre-spawn cancel/ErrWaitDelay为empty StepResult、readback0。所有case保持incomplete且不误报完整交付；uniform-any-error-readback、uniform-no-readback、timeout-as-ambiguous或post-spawn-cancel-zero-readback mutants失败

#### Scenario: ambiguous push被remote ref确认仍不升级完整交付
- **GIVEN** exact non-force push child以positive exit失败，但紧随其后的exact remote-ref readback等于governed deploy merge
- **WHEN** execution生成push failure report与runtime manifest
- **THEN** top-level保留child exit，`pushed_ref`存在且deployment=`pushed`，但push step=`failed`、readback=`skipped`、overall=`incomplete`；Cannot Claim使用push-verification-incomplete ordered base并只追加实际发生的conditional limitations。实现不得删除已确认pushed事实，也不得继续Shopify pull、升级readback_verified/passed或声称Publish/Live

#### Scenario: push child成功但post-ref查询失败不产生pushed事实
- **GIVEN** exact non-force push child exit0，紧随其后的post-push exact remote-ref lookup以positive exit失败
- **WHEN** execution投影step evidence、report与runtime manifest
- **THEN** top-level保留lookup child exit；push evidence保留closed success prefix并标记post-push-remote-binding failure，但不得出现`remote_sha`、raw child output或error text。Push step=`failed`、readback=`skipped`、deployment=`failed`、overall=`incomplete`，使用push-verification-incomplete vector且zero Shopify pull/Publish；实现不得因push child exit0而发明`pushed_ref`或继续交付

#### Scenario: push child成功但post-ref mismatch不写structured SHA
- **GIVEN** exact non-force push child exit0，紧随其后的post-push lookup成功返回另一个canonical SHA
- **WHEN** execution投影step evidence、report与runtime manifest
- **THEN** top-level1；push evidence保留closed success prefix、`post_push_verification_stage="remote-binding"`与validation diagnostic，但`remote_sha` absent，`pushed_ref` absent，readback skipped、deployment failed、overall incomplete且zero Shopify pull/Publish。把observed mismatch SHA从error text回填为typed evidence、继续readback或升级pushed的mutants失败

#### Scenario: local failure remains failed
- **GIVEN** target尚未解析或artifact governance在任何remote command前失败
- **WHEN** execute停止
- **THEN** report status=`failed`、deployment=`not_started|failed`、后续skipped且remote effect count为0

#### Scenario: SourceCommit before/after call matrix
- **GIVEN** Execute的validator、target、loop precheck、RunStep、sync-result、artifact-structured-result与normal-return各分支
- **WHEN** fake adapter记录SourceCommit calls
- **THEN** before始终exact一次，after仅在本requirement列出的分支exact一次；target unresolved、missing push commit与M0 nonempty的invalid sync result没有after，M0 empty继续且由下一step决定；RAII统一finalizer mutant失败

#### Scenario: initial connected HEAD与SourceCommit均为stdout-only Output
- **GIVEN** initial connected五项与executor before/after SourceCommit child都在stdout写canonical SHA、stderr写synthetic sentinel，并分别覆盖start/nonzero/cancel/noncanonical stdout
- **WHEN** Plan与executor运行并记录argv/context/capture/order
- **THEN** initial exact为identity2→readiness2→HEAD1，ValidateExecution仅readiness2→identity2；HEAD与SourceCommit均忽略success stderr、Unicode-trim stdout、single wait且sentinel不泄漏。CombinedOutput/shared source-gate runner、HEAD提前/省略、wrong root/context/timeout及stderr污染 mutants失败

#### Scenario: sync result identity gate只由nonempty M0触发
- **GIVEN** successful sync Result以M0分别为empty、malformed、canonical，并cross-product L0/D0 empty、malformed、canonical；invalid nonempty分支还携带完整safe success Evidence，下一artifact step可观测是否运行
- **WHEN** high-level处理sync result
- **THEN** M0 empty时三项validation与plan update均跳过、sync passed并继续artifact，L0/D0值不改变该分支；M0 nonempty时三项必须全canonical，否则sync failed、artifact0、SourceCommit after0，machine JSON step evidence exact只含`failure_phase="result-identity",process_category="validation"`而不含returned domain keys。Unconditional-three-SHA、empty-M0 rejection、只验证M0或把`result.Evidence`赋给report step的mutants失败

#### Scenario: artifact high-level post-result failure保留closed result evidence
- **GIVEN** fake artifact adapter先返回successful Result与exact 5-key allowlisted Evidence，分别令ArtifactReport为nil，或令第一次adapter governance通过后在high-level第二次validation时漂移/失败
- **WHEN** executor已把successful result summary/evidence赋给report step后进入structured-result与second-governance gates
- **THEN** artifact step改failed、后续child0、SourceCommit after1，machine evidence保留exact `artifact_published,artifact_root_sha256,deliverable,evaluation_ref,evaluation_sha256`再加对应diagnostic keys；清空evidence、延迟赋值、把adapter内部pre-result failure也填满或放行fake arbitrary unknown map key的mutants失败

#### Scenario: final CAS passed content仍可形成failed step
- **GIVEN** readback content Result passed，final remote lookup依次failed/mismatched/matched但artifact identity missing
- **WHEN** high-level处理StepResult+error
- **THEN** 三路都保留passed Readback；前两路CAS failed、第三路CAS passed，readback step均failed、overall incomplete且deployment readback_verified，Cannot Claim按final-CAS或readback-incomplete vector选择

### Requirement: Theme Check frozen ratchet

Theme Check mode default SHALL为`none`。Live target强制`pre`；dev source不得target Live。Pre检查exact governed deploy candidate before push，post检查exact deploy commit而非mutable dist。Plan step中的canonical声明模板必须逐argv等于`shopify theme check --path <dist> --config <effective-config> --fail-level error --no-color --output text`，不得增加、删除、重复或重排flags。

每次检查 MUST：

1. Exact input freeze顺序为candidate theme bytes/modes/root hash→从canonical command解析config path→plain `os.ReadFile(configPath)`冻结local config bytes。Remote execution的authority分支由cleaned resolved config path决定，而非由flag是absolute/relative决定：只要`sameCleanPath(configPath,<project-root>/config/theme-check.deploy.yml)`为true，local read成功后才通过no-context governed Git blob helper读frozen authoritative source commit并逐byte比较，成功后用authoritative bytes并标记`source-commit`；只有clean path不同才标记`explicit-tooling-path`且不运行authority Git。因此显式absolute path若clean后exact等于project default仍走Git authority。不得把Git authority read前移到local file read之前、把所有absolute path当tooling或给different clean path增加Git；
2. 在candidate child前做Shopify executable identity sample：`LookPath("shopify")`→`EvalSymlinks`→读取resolved file bytes/hash→仍以literal argv[0] `shopify version`经当前PATH spawn，并在memory内冻结trim后nonempty raw version。Version child exact使用project-root cwd、target/readback requirement的deploy Shopify env、null/uninherited stdin、caller context、CombinedOutput、无内部timeout/output cap且successful spawn single Wait；不得改成PTY/Output、wrong cwd/env或额外wait。After sample不是defer/finally：candidate run/process/parser失败直接返回且zero after；candidate有errors时baseline archive/freeze/identity/run任一步失败也zero after。只有candidate zero-error successful run，或candidate有errors且baseline run也success后，才exact一次after sample并要求resolved path、binary SHA、version与before相同；after error/mismatch直接返回且zero input-stability recheck，after matched才执行一次input stability verification。Initial identity child error保留wrapped positive exit与safe diagnostics；after identity child error则按source与value mismatch合并成generic `Shopify CLI identity changed during Theme Check`，top-level1、step evidence absent、child raw/cause/exit不进入report。Report只在matched success path保留sampled path、binary SHA与`version_identity=matched`，不得写version raw或digest；
3. 先验证Plan模板，再把`--path`改为只读frozen theme root、`--config`改为同一只读snapshot中的frozen config，并分别构造仅`--output`不同的exact child argv：`shopify theme check --path <frozen-theme-root> --config <frozen-config> --fail-level error --no-color --output text|json`；两次cwd均为project root。Text使用`StartWithSize`分配40x240 PTY并立即绑定deferred PTY close，再以`io.Copy(LimitReader(64 MiB+1))`捕获。Exact 64 MiB可继续；超过时若Process nonnil先attempt Kill，再无条件Wait且忽略两者error，丢弃partial output并返回limit error。PTY read error只有`syscall.EIO`按normal EOF继续；其它read error同样Kill→mandatory Wait、丢弃partial output并返回read error。Normal/EIO path只exact一次Wait并返回captured bytes与wait error。JSON不得复用text runner：它使用caller context、project-root cwd、deploy Shopify env、null/uninherited stdin、`CombinedOutput`、无inner timeout、无output cap、successful spawn single Wait；valid output即使超过64 MiB仍进入snapshot verify/parser，只有caller context可取消。Baseline需要时重复同一双run。每个candidate/baseline run的exact interleaving为build text argv→text child→verify frozen snapshot→parse text→build JSON argv→JSON child→verify frozen snapshot→parse JSON→text/JSON/exit consistency。Text/JSON non-exit1 error各自在其child后立即返回并跳过随后verify；exit1继续。Text verify/parse failure使JSON child count=0；JSON verify failure优先于JSON parse failure。不得先运行双child再统一verify/parse、跳过任一次verify、给JSON复用PTY/64MiB cap/inner timeout或重排error precedence。该PTY lifecycle只承诺tested Unix，且不声称descendant teardown；每次实际进入JSON child的execution MUST保留`Theme Check JSON child capture has no internal timeout or output bound` Cannot Claim；
4. 接受exit 0，或仅在report含errors时接受exit 1；拒绝crash、0-file coverage、ambiguous/missing summary、text/JSON totals/exit不一致、unknown severity、duplicate/outside path或malformed offense。Raw text/JSON与offense `check|message`只在memory解析/比较；report可保留inspected/severity/offense-file counts、changed/removed/mismatch/blocking paths、severity/locations、input/config/root/binary hashes及CLI identity status，但不得保留version/check/message raw或text/JSON output digest；
5. candidate零error时按`absolute-zero-errors`通过；否则对sync完成后冻结的`M0=plan.deploy_ref`执行相同双run，并应用`frozen-deploy-changed-file-ratchet-v1`。Baseline不得使用pre-pull remote `D0`、readback base、artifact parent、default branch或source HEAD；ratchet evidence的`baseline_commit` exact为M0。

Theme Check JSON decoder本身忠实使用Go `encoding/json`的lenient known-field边界，而不是strict Serde DTO。Top-level decode target exact为`[]themeCheckJSONFile`且只允许single JSON document：array正常逐row decode；`null`与`[]`都成为zero rows并不是decode error；`[null]`成为一个zero-value row，随后因empty path normalize为root/dot而在semantic phase失败；object/scalar或trailing second document失败。Source不要求JSON row count等于text inspected count或frozen file count，所以text报告positive inspected且no offenses时，top-level `null|[]`可通过后续zero-count consistency；Rust不得无声增加coverage/nonnull schema gate。

File fields exact tags为`path,offenses,errorCount,warningCount,infoCount`，offense fields exact tags为`check,severity,start_row,start_column,end_row,end_column,message`。Known key先exact、再按frozen Unicode 15.0.0 `bytes.EqualFold`/SimpleFold匹配，所以`offenſes`与`ſeverity`等long-s variants命中；unknown fields忽略。Duplicate known key按payload order依次decode，later successful value通常覆盖earlier；null把`offenses` slice置nil，对string/int nonpointer fields不作改变。但任一known-field wrong non-null JSON type都使整个payload decode最终失败，即使同key前后另有合法duplicate；wrong→valid与valid→wrong都失败。所有count/location number直接decode到Go target `int`：只接受Go `encoding/json`对target int可表示的JSON integer lexeme，`0|-0|positive|negative`在范围内可decode；leading-zero JSON整体invalid，fraction、exponent、string、bool、object、array或超出target IntSize范围都使whole decode error。Negative count/location在decode后由counter或offense semantic gate拒绝；不得先收为arbitrary precision/u64/float再clamp/coerce。Invalid UTF-8与unpaired surrogate替换为U+FFFD。

完成decoder后才按source顺序运行path normalization、frozen-file membership、duplicate-file、offense required/range/severity及per-file counter gates。Path normalization exact为`Abs(root)`；relative raw先`Join(rootAbs,raw)`，absolute raw原样；随后再`Abs(path)`→`Rel(rootAbs,path)`，拒绝relative `.|..|../...`，最后`ToSlash`。因此absolute-inside与含dot/redundant segments的inside path可canonicalize后通过，absolute outside/root自身失败；两条不同raw path canonicalize为同一relative时才触发duplicate。不得改成canonical-relative-only DTO，也不能把任何后置semantic gate前移成parser schema。

Text summary acceptance grammar也逐byte冻结。Raw output转Go-compatible string后先把CRLF换成LF，再把所有剩余CR换成LF，随后删除regexp exact `\x1b\[[0-?]*[ -/]*[@-~]`命中的全部ANSI CSI。整个normalized text中case-sensitive literal `Theme Check Summary.`必须exact出现一次；随后只解析其LastIndex起的suffix。Inspected使用first regexp match `(?m)([0-9]+)\s+files?\s+inspected`，Go regexp `\s`为ASCII whitespace，captured ASCII digits用`strconv.Atoi`按target IntSize解析并要求>0；leading zeros接受，target-int overflow失败。Suffix含literal `with no offenses found.`时，只要求total-offense regexp不存在并立即返回zero counts；否则用first `(?m)([0-9]+)\s+total offenses found across\s+([0-9]+)\s+files?\.` match，total与offense-files使用同一Atoi/overflow边界并要求>0且files<=inspected。Error/warning/info分别用exact regex `(?m)([0-9]+)\s+errors?\.`, `warnings?\.`, `info issues?\.`：zero match=0、exact one match且用同一Atoi、count>0才接受，multiple、explicit zero或overflow失败；三项Go-int和必须等于total。额外preamble只要不增加marker可忽略，duplicate marker即失败；不得用contains-only/custom summary parser、arbitrary precision/u64或错误target width、或把first-match改成unique-total gate。

Candidate与按需创建的baseline snapshot各自位于fresh temporary parent。Parent成功创建后立即绑定best-effort cleanup：先WalkDir，忽略walk/chmod错误并把可访问directory/file分别尝试chmod `0700|0600`，再无条件尝试recursive remove并忽略其错误。Materialization任一步失败会同步attempt cleanup；成功snapshot在Theme Check step返回时按defer的LIFO顺序attempt cleanup，因此baseline先于candidate，candidate-only zero-error/failure路径仍cleanup candidate。Cleanup error不得改变identity/parser/ratchet pass/fail、step status或top-level exit，也不得进入raw diagnostic；它可留下包含完整theme/config snapshot的temp tree，因此每次实际创建snapshot的execution MUST保留`Theme Check temporary snapshot cleanup outcome is not observable` Cannot Claim，且不能声称失败后zero residual。

Snapshot materialization的physical call order与requested modes也冻结：先验证label exact `candidate|baseline`，再以byte length拒绝empty config；这两类failure都发生在expected theme hash、`MkdirTemp`、cleanup binding或任何identity child之前。Nonempty config才hash input files得expected root→`MkdirTemp`并绑定上述cleanup→创建theme root及每个parent directory requested `0700`；每个Git regular/executable file按input order先`WriteFile` requested `0644|0755`再`Chmod` exact同值；config以`WriteFile` requested `0400`写入。随后Inspect theme并要求root SHA exact，才把inspected normal/executable files分别Chmod `0444|0555`；WalkDir收集全部theme directories，按path string length deepest-first排序并逐个Chmod `0555`，最后把snapshot parent Chmod `0500`。Final verification重新Inspect/比root SHA、读config/比hash，并要求每个theme file与config为regular且无write bits、parent及全部theme directories为directory且无write bits。任一mkdir/write/chmod/inspect/walk/verify failure都同步attempt cleanup；不得把empty-config rejection移晚、把readonly chmod移到initial hash/inspection之前或统一normal/executable/config/dir/parent mode。

Source对操作者config path的两次filesystem读取故意保留plain `os.ReadFile`边界。Initial freeze exact为candidate freeze成功→解析canonical command中的config path→plain read local bytes→仅remote且clean path等于project default时执行authoritative Git blob read/compare；different clean tooling path没有Git child，absolute same-default仍有。Identity after matched后才进入final stability verification，且始终先重验candidate：local artifact candidate只运行`ThemeTreeSHA256(dist)`并比较root；governed candidate先`validateFrozenDeployBinding`，成功后才`readDeployBaseline(candidate.Commit)`并比较root。Candidate read/error/drift任一失败都发生在config re-read之前；只有candidate稳定才plain re-read同一config path并比较SHA，且不重复authoritative Git blob read。Initial/final `os.ReadFile`都跟随symlink，没有regular-file/Lstat/opened identity/size cap或internal context/cancellation gate，special file因此可能阻塞。第一次attempt实际local config read后，execution MUST保留`Theme Check config filesystem reads are not regular-file, identity-bound, or internally bounded` Cannot Claim；Rust不得偷换成runtime strong reader或把config failure优先于candidate stability failure。

Identity sampling不绑定intervening actual child executable：version、candidate text/json与baseline text/json都继续用literal `shopify`经PATH重新解析，没有fd/inode/CAS或absolute resolved argv。PATH entry/file可在before sample后swap、运行children、再在after sample前恢复，此时`version_identity=matched`仍成立。每次实际运行Theme Check必须额外保留`Theme Check executable identity samples do not bind intervening child executions` Cannot Claim；Rust不得无声改成resolved absolute argv或把matched解释为actual-child proof。

JSON process boundary也不能由text的安全上限推断：只有actual JSON child start时才追加`Theme Check JSON child capture has no internal timeout or output bound`；text failure、snapshot verify failure或text parse failure导致JSON child count=0时不得提前添加。该限制只描述child capture/liveness，不授权把raw JSON、offense文本或digest写入report。

Candidate有errors而需要baseline时，baseline freezer使用exact M0 Git archive boundary，不得替换为worktree、ls-tree+cat-file或Git library。先运行`git -C <connected-root> ls-tree -z --name-only <M0>`；Output按NUL拆top-level names、empty跳过，每个nonempty name必须逐byte属于allowed theme roots，至少一个，再byte-sort（不额外dedupe）。随后运行`git -C <connected-root> archive --format=tar <M0> -- <sorted-root>...`。两child均caller context、structured argv、no cwd/env override、null stdin、`Cmd.Output()`、无inner timeout/WaitDelay、single wait，前一failure阻止后一child。Tar reader只忽略Dir/PAX local/PAX global headers，只接受Reg/RegA；每个regular entry按archive order ReadAll，path host separator转slash，mode经现有Git-file-mode conversion，至少一个file，之后才hash。Unsupported top-level、tar special entry、empty archive、read/mode/hash error按观察顺序停止。Default authoritative Theme Check config使用target/readback requirement冻结的no-context `ls-tree`/`cat-file` helper，而不是baseline archive helper。

Ratchet MUST要求每个changed/new file零candidate error；unchanged file的error offense **encoded-key** multiset必须与baseline相同；removed files允许。这里changed/new分类只比较同path frozen file **bytes**的SHA-256：mode不进入per-path hash，故mode-only drift按source视为unchanged，即使整体theme root hash包含mode而改变。Offense multiset/equality与`blocking_errors` ordering也不得改成typed tuple comparator；source key exact为`path\x00check\x00severity\x00<start-row-decimal>\x00<start-column-decimal>\x00<end-row-decimal>\x00<end-column-decimal>\x00message`，counts按该raw NUL-joined string，blocking list用Go string byte order `sort.Slice`升序。Embedded NUL不清洗，decimal coordinates不作numeric tuple sort，因此该encoding不是collision-free：两个validator-accepted、字段不同的offenses只要构造出相同key，就按source视为同一inherited offense并可pass。Rust必须逐byte复现该key construction/collision/equality/order；不能继续把“exact multiset”解释为typed-field exact。Warnings/infos及其delta作为evidence但不阻断。任何bytes-changed-file error、unchanged encoded-key multiset mismatch、CLI/config/candidate drift均失败。

Theme Check persisted safe projection MUST使用下列closed schema，不能由实现临时选择删减或回填raw fields：

- `shopify_cli_identity` exact fields为`executable_path,executable_sha256,version_identity="matched"`；version bytes与digest不存在。
- 每个`blocking_errors` item exact fields为`path,severity,start_row,start_column,end_row,end_column`；path已规范为frozen theme relative path，severity只为`error`，check/message不存在。List仍按memory内full offense key stable排序，以保持ratchet决定顺序。
- Absolute-zero evidence exact keys为`policy,candidate_inspected_files,candidate_root_sha256,candidate_source,candidate_commit,config_sha256,config_source,config_source_commit,shopify_cli_identity,candidate_text_status="parsed",candidate_json_status="parsed"`。
- Ratchet evidence在上述common identity/input keys之外 exact加入`baseline_commit,baseline_inspected_files,baseline_root_sha256,candidate_errors,baseline_errors,candidate_warnings,baseline_warnings,candidate_infos,baseline_infos,warning_delta,changed_files,removed_files,unchanged_mismatch_files,blocking_errors,baseline_text_status="parsed",baseline_json_status="parsed"`。四个slice字段始终present：source未append任何element时exact为JSON `null`，至少一个element时才为array；不得把empty统一编码成`[]`。Map编码仍按byte-lexicographic key排序。
- Identity/parser/ratchet error只含fixed category、safe counts/paths与运行本地Theme Check查看detail的action，不得调用会拼接check/message/version/raw output的source summary helper。

#### Scenario: inherited unchanged errors allowed
- **GIVEN** candidate仅在未改文件保留exact baseline error multiset，changed files零error
- **WHEN** ratchet比较
- **THEN** passed并记录candidate/baseline counts、CLI executable/config/input hashes与safe identity/parse facts；当changed/removed/mismatch/blocking四项都empty时四个key exact present且为JSON null，不记录version/check/message raw或text/JSON output digest。Empty-array或omit-key mutants失败

#### Scenario: Theme Check credential sentinel不持久化
- **GIVEN** fake CLI把synthetic credential sentinel分别放入version、text preamble、JSON offense check/message
- **WHEN** identity、parser、ratchet、failure report与runtime finalize运行
- **THEN** memory内仍执行nonempty identity与exact offense comparison，但sentinel及其raw digest在report/error/runtime/stdout/stderr中count=0，只保留safe projection

#### Scenario: identity sample不绑定intervening child
- **GIVEN** deterministic runner在before identity后替换PATH entry/executable，运行version/text/json child，再在after identity前恢复原path/bytes/version
- **WHEN** source-compatible sampling与ratchet完成
- **THEN** 两次sample仍报告`version_identity=matched`且exact child argv[0]保持literal `shopify`，Cannot Claim明确不证明intervening executable；absolute-resolved-argv或inode-binding mutant失败

#### Scenario: Theme Check after identity不是finally
- **GIVEN** before sample成功，并依次覆盖candidate child/process/parser failure、candidate zero-error success、candidate有errors后baseline archive/freeze/identity/run failure、baseline run success、after error/mismatch与input drift
- **WHEN** fake runner记录identity、candidate、baseline、stability与ratchet calls
- **THEN** before始终exact1；所有candidate failure及baseline success前failure均after0，只有candidate zero-error run success或baseline run success才after1；after error/mismatch时stability0，after matched才stability1，stability通过后才ratchet；unconditional/deferred after、after-before-baseline-success或failure-finally mutants失败

#### Scenario: Theme Check after identity child error丢弃child cause
- **GIVEN** candidate zero-error successful run或baseline successful run后，第二次`shopify version` child以positive 23退出；initial identity positive-exit作control
- **WHEN** pre或post Theme Check处理identity result
- **THEN** after分支top-level exact1、step summary/error exact为`Shopify CLI identity changed during Theme Check`、step `evidence` key absent且stability0；post仍保留passed Readback与`readback_verified`。Initial control继续保留top-level23及`cli-identity/nonzero/23` evidence。After分支透传23、添加safe evidence、回写readback或继续stability的mutants失败

#### Scenario: Theme Check config与candidate stability exact order
- **GIVEN** relative default、absolute same-clean-path default、absolute different tooling config、local与governed candidate，并在initial candidate/config/Git authority、after candidate binding/archive与final config read/hash各点注入failure或drift
- **WHEN** input freeze及matched-after stability verification运行
- **THEN** exact顺序为candidate→plain config→same-clean-path conditional Git authority，absolute same default仍为source-commit而different path才tooling；final为candidate revalidation→plain config SHA且不重复authority Git，candidate failure优先于config failure。Symlink/special-file/replace hooks证明plain reads没有regular/identity/size/context gate并保留exact config-filesystem Cannot Claim；strong runtime reader、config-first、absolute-means-tooling或uniform authority mutants失败

#### Scenario: Theme Check baseline exact Git archive
- **GIVEN** candidate需baseline，fake ls-tree返回allowed/unsupported/empty/duplicate roots，tar含regular/dir/PAX/special/empty entries及mode variants
- **WHEN** baseline freezer运行
- **THEN** exact roots query→sort→archive argv/process/error order、tar acceptance/path/mode/file order与hash成立；worktree、cat-file-per-path、Git-library、root dedupe或special-entry-accepting mutants失败

#### Scenario: Theme Check baseline绑定M0而非D0
- **GIVEN** native pull后的M0与pre-pull D0/default branch在theme bytes与offenses上不同，candidate含errors而触发ratchet
- **WHEN** baseline freeze与evidence生成
- **THEN** 两个archive children与`baseline_commit`都exact使用M0；D0、readback-base、artifact parent、default branch或source HEAD baseline mutant失败

#### Scenario: Theme Check snapshot exact modes与order
- **GIVEN** input同时含Git 100644/100755文件、nested directories与nonempty config，并在每个filesystem phase注入failure
- **WHEN** candidate/baseline snapshot物化和final verify运行
- **THEN** expected hash→0700 build→0644/0755 file write+chmod→0400 config→Inspect/hash→0444/0555 files→deepest-first 0555 dirs→0500 parent→read-only verify顺序成立；normal-file0555、config0444、parent0555或readonly-before-hash mutant失败，所有failure均attempt cleanup

#### Scenario: Theme Check empty config在temp前失败
- **GIVEN** candidate或baseline snapshot的config bytes empty，并给theme hash、MkdirTemp与identity runner设置call counters
- **WHEN** snapshot freeze被调用
- **THEN** label check后立即返回empty-config error，theme hash、temp parent、cleanup与identity child count均为0；write-empty-then-reject或hash/temp-first mutants失败

#### Scenario: Theme Check text PTY bounded lifecycle
- **GIVEN** injectable PTY/start/read/process seam覆盖start failure、exact 64 MiB、64 MiB+1、`EIO`、其它read error及exit 0/1/other
- **WHEN** text child运行
- **THEN** exact-size与EIO走single Wait并返回bytes/waitErr；overflow/其它read error attempt Kill、mandatory Wait、返回nil output与fixed error，start failure不Wait；缺Kill/Wait、double-wait、EIO failure、无+1 sentinel或partial-output mutant失败

#### Scenario: Theme Check JSON capture不继承text上限
- **GIVEN** JSON child输出valid >64 MiB payload或等价deterministic no-cap seam，并覆盖caller cancellation、start/nonzero/success、stdin/cwd/env与Wait counters；另让text/verify/parse在JSON build前逐点失败
- **WHEN** candidate或baseline进入JSON command
- **THEN** JSON使用caller-context-only/null-stdin/project-cwd/deploy-env `CombinedOutput`、zero inner timer/cap、successful spawn single Wait，large valid payload仍进入snapshot verify/parser；仅actual JSON start时追加`Theme Check JSON child capture has no internal timeout or output bound`，JSON count0的early paths不追加。Shared-cap、inner-timeout、PTY/Output、inherited-stdin、extra-Wait或eager-limitation mutants失败

#### Scenario: Theme Check text与JSON exact interleaving
- **GIVEN** text/json command builders、children、snapshot verifier、parsers与consistency checker可逐点失败，child exit覆盖0、1及other
- **WHEN** candidate或baseline frozen run执行
- **THEN** call prefix exact为build-text→text-child→verify→parse-text→build-json→json-child→verify→parse-json→consistency；non-1 crash立即停止，exit1继续，text verify/parse failure使JSON child0，JSON verify failure先于JSON parse。Run-both-first、single-final-verify、skip-second-verify或parser reorder mutants失败

#### Scenario: Theme Check JSON known-key兼容矩阵
- **GIVEN** file/offense objects含exact/case/long-s known keys、payload-order valid及wrong→valid/valid→wrong duplicates、null、unknown fields、invalid UTF-8/unpaired surrogate、逐字段wrong type，以及target-int边界内/外、negative、fraction、exponent count/location numbers
- **WHEN** JSON decoder及后置path/counter/offense gates运行
- **THEN** exact→Unicode15 SimpleFold、valid later overwrite/null/replacement与unknown-ignore逐项符合本requirement；任一known wrong type无论另一个duplicate是否合法、fraction、exponent或target-int overflow都使whole decode失败，negative在后置semantic gate失败，duplicate-file/counters仍在decode后判定，ignore-bad-duplicate、strict/case-sensitive/duplicate-rejecting、float-coercing、arbitrary-precision/u64或host-width DTO mutants失败

#### Scenario: Theme Check JSON top-level zero rows与path normalization
- **GIVEN** top-level分别为`null|[]|[null]|object|trailing second document`，array rows使用relative、absolute-inside、absolute-outside、root、dot/redundant及normalize后duplicate paths；text summary报告positive inspected/no offenses
- **WHEN** JSON decode、path semantics与text/JSON consistency运行
- **THEN** `null|[]`产生zero rows并可与zero-offense text通过，`[null]`在empty path/root semantic gate失败，object/trailing document decode失败；inside/dot paths canonicalize，outside/root拒绝，duplicate在normalize后拒绝。Nonnull/row-coverage、canonical-relative-only或pre-normalization duplicate mutants失败

#### Scenario: Theme Check text exact acceptance grammar
- **GIVEN** PTY bytes覆盖CRLF/lone-CR、ANSI CSI、extra preamble、missing/duplicate marker、first/duplicate totals、plural variants、leading-zero numbers、target-int边界内/外numbers、zero/omitted/multiple severities及no-offenses与total冲突
- **WHEN** normalize与summary parse运行
- **THEN** marker/suffix/first-match/Atoi/count rules逐项符合本requirement，`00`按数值0受对应positive gate拒绝而`0001`按1接受，target-int overflow在parse阶段失败，JSON一致性在其后运行；contains-only、Unicode-`\s`、unique-total、arbitrary-precision/u64/host-width或宽松zero-severity mutants失败

#### Scenario: same count different error rejected
- **GIVEN** unchanged file candidate与baseline error数量相同但check/location/message变化后产生不同NUL-joined key
- **WHEN** ratchet比较
- **THEN** unchanged mismatch阻断，不以总数相同通过；只有下述source key collision例外

#### Scenario: Theme Check changed classification与offense key忠实source
- **GIVEN** same path bytes相同但Git mode不同；另在同一path构造baseline A=`check:a,severity:error,coords:1/2/3/4,message:X\u0000error\u00005\u00006\u00007\u00008\u0000Y`与candidate B=`check:a\u0000error\u00001\u00002\u00003\u00004\u0000X,severity:error,coords:5/6/7/8,message:Y`，两者均通过validator且编码key逐byte相同
- **WHEN** candidate/baseline ratchet分类、multiset equality与blocking sort运行
- **THEN** mode-only drift按unchanged处理，bytes drift才changed；offense key逐byte使用NUL separators与decimal coordinates并按Go string byte order排序，A→B按source视为exact inherited并pass。Mode-aware changed、collision-free typed tuple/numeric coordinate sort或NUL sanitization mutants失败

#### Scenario: post uses immutable deploy commit
- **GIVEN** readback后dist发生变化但governed deploy commit未变
- **WHEN** post Theme Check运行
- **THEN** candidate来自exact deploy commit，dist mutation不能改变结果

#### Scenario: Theme Check snapshot cleanup不改写判定
- **GIVEN** candidate或baseline snapshot分别在materialization、identity、parser、ratchet success/failure退出，且WalkDir/chmod/remove被逐点注入错误
- **WHEN** Theme Check step unwind
- **THEN** 每个已创建parent均按source顺序attempt cleanup，baseline defer先于candidate；cleanup error不改写原判定且允许残留full snapshot，physical parent removal注入失败时必须在测试recovery前观察到parent仍存在，report保留中性Cannot Claim而不泄漏temp bytes。把ignored remove error建模为zero residual或覆盖原ratchet result的mutant失败

#### Scenario: full fake delivery成功路径完成两类temp cleanup
- **GIVEN** Live-pre fake delivery执行candidate Theme Check text/JSON与一次scoped Shopify pull，且cleanup不注入错误
- **WHEN** top-level process返回passed report
- **THEN** 两个Theme Check child exact复用同一readonly theme root/config parent，pull使用独立fresh root；测试从actual structured argv取得这些路径并证明snapshot parent、theme/config及pull root均已不存在。Report仍保留两项cleanup outcome Cannot Claim，且zero真实Shopify/auth/network/Git remote/Publish调用；仅检查固定前缀、跳过filesystem absence或因本次成功而删除通用限制的mutants失败

#### Scenario: full fake delivery逐child barrier证明direct-child回收
- **GIVEN** 完整Live-pre fake delivery的fake Git/Shopify executable启用test-only barrier，每个child在记录sequence与PID后等待自己的release marker；logger仍只读取既定allowlisted env keys
- **WHEN** monitor按sequence逐个release，并在event n+1出现前检查event n的PID，在top-level return后检查最后一个PID
- **THEN** exact 140个child串行完成，每个当前PID在自己的release前仍存在，前一PID在后一child出现时已不存在，最后PID在top-level return后不存在；report仍为`passed/readback_verified`且Theme Check passed，argv中zero Publish。Skip PID observation、忽略barrier、提前release-all、只检查最终child、允许相邻child重叠或把test barrier键写入product evidence/logger的mutant失败；该合同不声称descendant cleanup或host-crash durability

### Requirement: structured deploy report、evidence layers 与Cannot Claim

同一个exact `.runtime/deploy/<store>/<run-id>/reports/deploy.json` MUST按执行边界写入下列三态union，不得为了Rust类型统一而改写source-observable shape：

1. runtime创建后、Plan构造前的early failure尝试写sorted map，known fields为`status="failed",phase,store,source_class,deploy_branch,error,cannot_claim`及该phase的optional frozen evidence；不含schema/stage/Plan。`phase`是closed enum exact `source-branch-gate|target-request-validation|target-identity-validation|target-connected-branch-validation|target-resolution|live-source-gate|live-target-identity-gate|live-confirmation-gate|live-theme-check-gate|connected-repository-identity|deploy-lineage-parent-resolution|plan-validation`；同一个`live-confirmation-gate`覆盖Live confirmation mismatch与nonLive却提供confirm两类context。Raw `error`不要求逐字复制可能含tainted child output的source text，但必须保留对应phase、safe category/context与actionable guidance。只有下述finalizer pre/write/post gates全部通过时manifest才terminal `failed`；early failure即使请求`--json`也不写stdout，top-level exit按下述error-tree contract决定：保留positive child/code时可透传，否则fallback 1；
2. successful dry-run尝试写Plan struct body；只有finalizer gates与Finish通过时manifest terminal status=`succeeded`。`--json`即使finalizer失败仍attempt下述merged CLI object，最终exit由joined error决定；
3. 进入executor后尝试写workflow Report struct；只有finalizer gates允许Finish时，operation成功对应manifest succeeded，operation error对应manifest failed。只要in-memory report和runtime trace可编码，`--json`即使finalization失败仍attempt merged CLI object并保留失败事实。

Workflow execution Report field order MUST exact为`schema_version,stage,status,deployment_status,theme_check_status,plan,source_commit_before,source_commit_after,deploy_commit?,pushed_ref?,steps,readback?,stop_reason?,cannot_claim`，schema 1，stage exact为`Shopify Theme Composer deploy execution`。Artifact JSON使用Go-compatible encoding：struct field order，map keys byte-lexicographic，two spaces，one final LF，并转义HTML-sensitive `&<>`、U+2028/U+2029及JSON control characters。Report只能由runtime same-directory temp/rename writer写入并注册；不得提供mutable latest alias。

High-level `finishRuntime` exact order不可被RAII/`?`改写：先构造runtime trace；按序运行pre-write `ValidateManifestParity`与`ValidateArtifacts`并join，两者任一失败立即返回，zero report marshal/write、zero Finish。Pre checks都pass后marshal report；marshal success才`WriteArtifact`。无论marshal/write success或failure，随后仍按序运行post-write manifest parity与artifact validation；marshal/write/post任一error立即返回且zero Finish。只有这些都pass时，才按`operationErr`选择`succeeded|failed`并调用Finish；Finish返回后无论其success/failure，再按序运行final manifest parity与artifact validation并join。`operationErr`本身从不提前跳过report write或Finish。Report atomic/manifest/Finish failure residue继承runtime substrate，故finalizer error可能留下missing report、registered report+nonterminal disk manifest或in-memory terminal+old disk，不能承诺每个early/dry/executor failure都有terminal artifact。

Deploy runtime manifest与body中的Cannot Claim也不是自动union。Prelude provenance vector的第一项始终exact为`Shopify remote state was not read back by this local run`；随后才按观察顺序conditional append `source commit unavailable because the project root is not a Git worktree`、`source worktree was dirty when the runtime run began`、`source HEAD was detached when the runtime run began`。Source inspection error先投影为40个zero commit、dirty=true、detached=true，因此exact追加全部三项；clean/attached/commit-available的provenance vector也不为empty，而exact只含第一项。Early-failure body与Finish使用该provenance vector；dry Plan body使用Plan initial vector，但Finish仍只接收provenance vector。Executor finalization在report vector nonempty时exact使用report vector，否则才fallback provenance，不合并两者。作为本change明确的安全-evidence divergence，每个成功创建runtime的body/Finish selected vector最后独立append exact `runtime path preflight does not bind subsequent directory creation or mutation to the validated root`并first-occurrence dedupe；这不授权把其它body/manifest数组union。Rust不得因“信息更完整”自动合并其它限制。

Deploy、deploy-plan与deploy-lineage-merge的machine stdout不是artifact bytes直出：先把in-memory body解成generic JSON values（所有number经binary64），再把runtime trace last-wins合并，最后对所有generic object keys做byte-lexicographic排序并以同一escaping/two-space/LF编码。Runtime trace只含`capability,store,run_id,run_root,manifest_path,report_path`；路径分别指向intended exact run、manifest与report，即使finalizer在真正写report前失败也仍可组成trace。Dry、executor及两个low-level `--json`路径以non-short-circuit join语义在finalizer error后仍attempt merged encoding；只有Plan前early `finishFailure`路径不输出JSON。Source trace中的`evidence_finalize` action依赖本项目明确禁止的non-OpenSpec active-feature authority，因此本change作安全/治理divergence：不得输出不可执行command或创建第二套spec root，并在Cannot Claim保留`OpenSpec-native evidence finalization has not been completed`。该独立能力留给后续evidence slice审计，不得由fixture暗中决定。

Deploy family（含两个low-level subcommands）top-level success exit exact 0；failure按source `exitCodeForError` error-tree contract决定，不能统一写死1。它对完整wrapped/joined tree做Go `errors.As(interface{ ExitCode() int })`的preorder depth-first、join-child-order traversal：找到第一个实现者后，若其`ExitCode()>0`即返回该值，否则直接fallback 1而不继续找更晚实现者；整棵树没有实现者也返回1。显式coded failure因此可返回2；保留在`%w`/`errors.Join`链中的positive `*exec.ExitError`通过embedded ProcessState实现该接口，可把source gate、lineage或Theme Check child code（例如23/128）传到top-level。Start error、未保留`%w`或被target resolution等typed boundary转换掉的child error返回1。`finishRuntime`以operation error在前的join保留这一first-match order；finalizer的后续error不得抢占更早child code。任何partial/ambiguous outcome仍不得返回0。Pre-runtime failure不创建report；low-level `--json`在runtime已建立且report可编码时即使operation失败也输出merged object并使用同一error-tree exit contract。

Wrapped-child preservation不是只覆盖source gate/lineage/Theme Check的示例，而是下列closed boundary matrix；credential-safe category/error文案可以中性化，但不得因此丢掉内部error source的ExitCode，且raw child output仍不得跨memory boundary：

| boundary | required child/error prefix | top-level result for fake exit 23 |
|---|---|---|
| source gate、lineage、Theme Check | 各自已冻结的direct child/wrapper | 23 |
| generic artifact self-child | child nonzero先保留原error source，再读取runtime report仅限child success | 23，runtime report load 0 |
| connected sync pull | exact `L0→pull23→D0`；D0成功后仍运行conflict inspection，再由no-conflict/conflict/inspection-error source-compatible wrapper保留pull error | 23；D0 error仍按既有precedence优先 |
| direct ExitError ambiguous push | push23后独立15秒exact remote-ref readback；confirmed、mismatch或readback unavailable三种return都保留push error；non-ExitError start/pre-spawn cancel/ErrWaitDelay不进入本行 | 23 |
| Shopify readback polling | 每次pull23由readback helper包装，timeout或caller cancellation再包装last error；already-cancelled context在首attempt后prompt退出，不等待interval | 23 |
| target list resolution control | child failure转换为不保留child source的typed target-resolution boundary | 1 |

任何把上述preserved path改成仅含safe category的无source error、只在某些ambiguous push/readback分支保留、或把target typed control也透传23的实现均违反machine contract。若更早的既有precedence error占先，则仍由完整error tree的first discoverable实现者决定，不能用该矩阵覆盖其它requirement已冻结的错误顺序。

#### Scenario: top-level error-tree exit code
- **GIVEN** fake Git/Shopify或PTY child positive exit分别被source gate、lineage、Theme Check、generic artifact self-child保留；sync记录L0→pull23→D0→conflict inspection，push23后的exact remote readback分别confirmed/mismatch/unavailable，already-cancelled readback polling首attempt返回pull23；target list把同一child failure转换为typed resolution，另构造joined 23→17与non-ExitCode errors
- **WHEN** runtime finalizer与top-level exit mapping运行
- **THEN** 所有preserved child paths均prompt返回23，artifact report load count0，sync前缀/ambiguous push readback call counts保持各自合同，typed target/noncoded返回1、join返回first discoverable 23，success仍0；safe-category-drops-source、push仅部分分支保留、polling cancellation丢last error、all-failure-1、last-code-wins或finalizer-error-preempts-operation mutants失败

Evidence语义 MUST保持下列层级独立：

1. composition/artifact bytes与root hash；
2. local artifact/lineage/deploy commit；
3. remote Git branch exact SHA；
4. declared Connector binding；
5. Shopify target resolution；
6. Shopify file readback；
7. Preview/Editor URLs；
8. Theme Check；
9. Publish；
10. Live。

`readback_verified`只能证明已pull的scoped paths通过逐byte验证；final remote CAS由readback step evidence另行表达，CAS failure仍可保留该deployment status但阻断overall passed。它不证明Publish或Live。No-content deploy在passed与post-Theme-Check-failed reducer中声明本轮theme tree无内容变化、不能声称Connector发生内容写入；source final-CAS failure reducer改选final-CAS base并丢弃该专项限制，这一疑似缺陷按原行为冻结而不是静默修复。Theme Check mode none必须声明未请求；post Theme Check失败即使readback通过也保持incomplete并保留已发生的push/readback事实。Operator-declared connected branch始终保留限制，直到存在独立canonical Connector binding readback；本change不得伪造该能力。

#### Scenario: full non-Live delivery evidence
- **GIVEN** artifact、lineage、push CAS、target、readback全部passed
- **WHEN** finalize report
- **THEN** status=`passed`、deployment=`readback_verified`，但cannot-claim仍含未Publish、未完成全部store rollout与operator-declared binding限制

#### Scenario: fixed-count rollout claim differential只做单claim中性化
- **GIVEN** caller-provided audited oracle在memory提供source fixed-count rollout claim，tracked expected vector在同一slot只含exact `all configured store rollouts have not been completed`
- **WHEN** Go/Rust differential比较Cannot Claim vector
- **THEN** 唯一允许的映射是该opaque source claim slot→上述neutral claim；slot位置、其它claims与vector长度仍逐byte比较。Skip mapping、normalize任意数字/rollout claim、重排/删增其它claim mutants失败，source raw phrase/number不进入tracked fixture、stdout/stderr、report、diagnostic或digest

#### Scenario: early、dry与execution三态report
- **GIVEN** runtime后Plan前失败、dry success、executor success/failure四个case
- **WHEN** 检查report bytes、manifest、stdout/stderr与exit
- **THEN** 同一路径分别使用early map、Plan、execution Report shape；artifact保持struct/map canonical order，merged stdout保持generic-map order；early failure JSON stdout empty，其余按本requirement输出，success exact 0，failure按error-tree first discoverable `ExitCode`决定，例如source-gate child 23保留为23而typed target-list failure为1

#### Scenario: finalizer integrity与residue order
- **GIVEN** injectable errors逐点覆盖pre manifest/artifacts、marshal、report atomic write/registration、post manifest/artifacts、Finish及final manifest/artifacts，并让operationErr分别nil/non-nil
- **WHEN** high-level finalizer与JSON caller运行
- **THEN** exact pre→marshal/write→post→Finish→final call/short-circuit矩阵成立；operationErr不短路，pre/write/post failure zero Finish，finalizer failure可留下对应nonterminal/residual disk state；dry/executor/low-level JSON仍attempt merged stdout而early failure不输出

#### Scenario: runtime provenance、body与Finish vector不自动union
- **GIVEN** clean attached commit-available、commit-unavailable、dirty、detached及其组合的prelude，并分别进入early failure、dry Plan、executor nonempty report vector与executor empty-report fallback
- **WHEN** 比较body与manifest Finish的`cannot_claim`
- **THEN** provenance始终先含`Shopify remote state was not read back by this local run`，再按commit unavailable→dirty→detached追加条件项；source inspection error exact映射40-zero/dirty/detached并追加全部三项，clean case仅有该remote-state项作为base。Early body/Finish都选provenance，dry body选Plan initial而Finish选provenance，executor nonempty选report而empty才fallback provenance；每个selected vector末尾再独立追加exact global runtime safety suffix并first-occurrence dedupe，任何遗漏remote-state首项、source-error少项、交叉union或suffix非末尾 mutant失败

#### Scenario: post Theme Check failure after readback
- **GIVEN** push/readback已passed而post ratchet失败
- **WHEN** finalize
- **THEN** deployment事实仍为readback_verified，overall status=`incomplete`，明确不能声称Theme Check pass/Publish/Live

#### Scenario: pre Theme Check JSON child失败保持remote write未开始
- **GIVEN** deploy artifact与lineage已passed，pre Theme Check before-version与text child成功，JSON child以positive exit失败
- **WHEN** Go oracle与Rust CLI完成failure projection、report与runtime finalization
- **THEN** exact 113 children（Git109/Shopify4）、top-level保留child exit，Theme Check evidence为`failure_phase="json-process",process_category="nonzero",exit_status=23`；overall=`failed`、deployment=`not_started`、Theme Check=`failed`，push与readback均skipped且child count0。Text与JSON各attempt一次，after-version count0；initial execution vector在config→executable→snapshot之后仅追加`Theme Check JSON child capture has no internal timeout or output bound`，raw child bytes、Publish与Live claim均为0。沿用text phase、遗漏/eager JSON限制、运行after sample、执行remote write或改成incomplete的mutants失败

#### Scenario: pre Theme Check text parse失败不泄漏raw output
- **GIVEN** deploy artifact与lineage已passed，pre Theme Check before-version成功，text child以exit0返回缺少唯一summary marker的synthetic bytes
- **WHEN** Go oracle与Rust CLI完成parser failure projection、report与runtime finalization
- **THEN** exact 112 children（Git109/Shopify3）、top-level exit1，Theme Check evidence为exact `failure_phase="text-parse",process_category="validation"`；overall=`failed`、deployment=`not_started`、Theme Check=`failed`，JSON child、after-version、push与readback child count均为0。Initial vector只追加config→executable→snapshot actual-attempt限制，不含JSON capture限制；raw text在Rust stdout/report/manifest中count0。把parse failure投影成child nonzero、保留raw output、启动JSON/after sample、执行remote write或追加eager JSON限制的mutants失败

#### Scenario: pre Theme Check JSON parse失败只保留safe validation evidence
- **GIVEN** deploy artifact与lineage已passed，pre Theme Check before-version与text child成功，JSON child以exit0返回无法decode为single file-result array的synthetic bytes
- **WHEN** Go oracle与Rust CLI完成parser failure projection、report与runtime finalization
- **THEN** exact 113 children（Git109/Shopify4）、top-level exit1，Theme Check evidence为exact `failure_phase="json-parse",process_category="validation"`；overall=`failed`、deployment=`not_started`、Theme Check=`failed`，after-version、push与readback child count均为0。Initial vector按actual JSON attempt在config→executable→snapshot之后追加JSON capture限制；raw JSON在Rust stdout/report/manifest中count0。把validation投影成child nonzero、遗漏/提前JSON限制、保留raw payload、运行after sample或执行remote write的mutants失败

#### Scenario: pre Theme Check text/JSON consistency failure阻断remote write
- **GIVEN** deploy artifact与lineage已passed，pre text child以exit1返回可解析的一项error统计，JSON child以exit0返回可解析的zero-offense array，且两者severity totals不一致
- **WHEN** Go oracle与Rust CLI在两次snapshot verify及parser成功后执行consistency gate、report projection与runtime finalization
- **THEN** exact 113 children（Git109/Shopify4）、top-level1、overall=`failed`、deployment=`not_started`、Theme Check=`failed`，step为passed×3→failed→skipped×2；text/JSON各attempt一次、before-version1，after-version、push、pull均0。Rust evidence为`consistency/validation`且不把text child exit1投影为step exit status；initial vector按actual JSON attempt追加capture限制，raw preamble在stdout/stderr/report/manifest count0，Publish/Live claim均为0。先做exit consistency而改变error、运行after identity、执行任何remote write、遗漏JSON限制或泄漏raw output的mutants失败

#### Scenario: pre Theme Check CLI identity drift在remote write前失败
- **GIVEN** deploy artifact与lineage已passed，candidate text/JSON均成功且zero-error，但第二次Shopify CLI executable/version identity sample与before sample不一致
- **WHEN** Go oracle与Rust CLI完成after sample、failure projection与runtime finalization
- **THEN** exact 114 children（Git109/Shopify5）、top-level1、overall=`failed`、deployment=`not_started`、Theme Check=`failed`且passed×3→failed→skipped×2；Theme Check text/JSON各一次、version exact2，push/pull/Publish均0。Rust evidence exact只有`failure_phase="cli-identity"`，不得添加`process_category`或raw/digest/version；initial vector按actual JSON attempt追加capture限制，两个synthetic version在stdout/stderr/report/manifest count0。只采样before、把identity drift降为validation/process error、继续input-stability或remote write、泄漏identity bytes的mutants失败

#### Scenario: pre Theme Check initial CLI identity child failure保留positive exit
- **GIVEN** deploy artifact与lineage已passed，第一次`shopify version` child输出synthetic raw bytes并以23退出
- **WHEN** Go oracle与Rust CLI完成initial identity failure projection与runtime finalization
- **THEN** exact 111 children（Git109/Shopify2）、top-level23、overall=`failed`、deployment=`not_started`、Theme Check=`failed`且passed×3→failed→skipped×2；version exact1，Theme Check text/JSON、push、pull、Publish均0。Rust evidence exact为`cli-identity/nonzero/23`，initial vector只含已attempt的config/executable/snapshot限制且不含JSON capture；raw child bytes在stdout/stderr/report/manifest count0。吞掉positive exit、启动checks/after sample、执行remote write、eager追加JSON限制或泄漏raw bytes的mutants失败

#### Scenario: pre Theme Check config drift在final stability gate阻断remote write
- **GIVEN** deploy artifact与lineage已passed，frozen candidate text/JSON与两次CLI identity sample均成功，但JSON child在不改变frozen snapshot的前提下修改authoritative local config bytes
- **WHEN** final input-stability先复验governed candidate再plain reread config、failure projection并finalize runtime
- **THEN** exact 118 children（Git113/Shopify5）、top-level1、overall=`failed`、deployment=`not_started`、Theme Check=`failed`且passed×3→failed→skipped×2；text/JSON各一次、version exact2，push/pull/Publish均0。Rust evidence exact为`input-freeze/validation`，initial vector按actual JSON attempt追加capture限制；synthetic changed config bytes在stdout/stderr/report/manifest count0，但sandbox原config确已变化。跳过candidate复验的4个Git child、把snapshot success当最终stability、继续remote write或泄漏config bytes的mutants失败

#### Scenario: pre Theme Check final config reread failure在candidate复验后阻断remote write
- **GIVEN** deploy artifact与lineage已passed，frozen candidate text/JSON与两次CLI identity sample均成功，但JSON child移除authoritative local config
- **WHEN** final input-stability完成governed candidate复验后plain reread config失败、failure projection并finalize runtime
- **THEN** exact 118 children（Git113/Shopify5）、top-level1、overall=`failed`、deployment=`not_started`、Theme Check=`failed`且passed×3→failed→skipped×2；text/JSON各一次、version exact2，push/pull/Publish均0。Rust evidence exact为`input-freeze/validation`，safe diagnostic为`read Theme Check config`，initial vector按actual JSON attempt追加capture限制；Go可保留OS/path上下文但不得泄漏config bytes，synthetic config sentinel在Rust stdout/stderr/report/manifest count0。跳过candidate复验、把missing config当作drift/passed、继续remote write或泄漏config bytes的mutants失败

#### Scenario: post Theme Check JSON child失败只追加已attempt的capture限制
- **GIVEN** push与scoped readback已passed，post Theme Check before-version与text child成功，JSON child以positive exit失败
- **WHEN** Go oracle与Rust CLI完成failure projection、report与runtime finalization
- **THEN** exact 135 children（Git129/Shopify6）、top-level保留child exit，Theme Check evidence为`failure_phase="json-process",process_category="nonzero",exit_status=23`；overall=`incomplete`、deployment=`readback_verified`、Theme Check=`failed`且readback passed不回写。Text与JSON各attempt一次，after-version count0；closed post-failure vector在config→executable→snapshot之后仅追加`Theme Check JSON child capture has no internal timeout or output bound`，raw child bytes、Publish与Live claim均为0。沿用text phase、遗漏/eager JSON限制、运行after sample、回写readback或继续passed的mutants失败

#### Scenario: post Theme Check parse failures保留verified readback并按actual JSON attempt分层
- **GIVEN** push与scoped readback已passed；case A让post text child exit0但缺少唯一summary marker，case B让text成功后JSON child exit0但无法decode为single file-result array
- **WHEN** Go oracle与Rust CLI分别完成parser failure projection、report与runtime finalization
- **THEN** 两案都保持overall=`incomplete`、deployment=`readback_verified`、Readback=`passed`、Theme Check=`failed`，push/pull各一次且after-version0。Case A exact 134 children（Git129/Shopify5）、Theme Check child1、evidence=`text-parse/validation`且post-failure vector不含JSON capture；case B exact 135 children（Git129/Shopify6）、Theme Check child2、evidence=`json-parse/validation`且vector末尾追加actual JSON capture限制。两案raw payload在Rust stdout/report/manifest count0、Publish/Live claim均为0。回写readback、改成failed/not_started或passed、泄漏raw payload、case A eager追加/case B遗漏JSON限制的mutants失败

#### Scenario: post Theme Check text/JSON consistency failure保留verified readback
- **GIVEN** push与scoped readback已passed，post text child以exit1返回可解析的一项error统计，JSON child以exit0返回可解析的zero-offense array，且两者severity totals不一致
- **WHEN** Go oracle与Rust CLI在两次snapshot verify及parser成功后执行consistency gate、report projection与runtime finalization
- **THEN** exact 135 children（Git129/Shopify6）、top-level1、overall=`incomplete`、deployment=`readback_verified`、Readback=`passed`且Theme Check=`failed`；text/JSON各attempt一次、before-version1、after-version0、push/pull各一次。Rust evidence为`consistency/validation`且不把child exit1误投影为step exit status，post-failure vector按actual JSON attempt追加JSON capture限制；synthetic raw preamble在stdout/report/manifest count0，Publish/Live claim均为0。提前在parser前判断、继续after identity、回写readback、投影child exit1、遗漏JSON限制或泄漏raw output的mutants失败

#### Scenario: post Theme Check CLI identity drift保留verified readback
- **GIVEN** push与scoped readback已passed，post candidate text/JSON均成功且zero-error，但第二次Shopify CLI identity sample与before sample不一致
- **WHEN** Go oracle与Rust CLI完成after sample、failure projection与runtime finalization
- **THEN** exact 136 children（Git129/Shopify7）、top-level1、overall=`incomplete`、deployment=`readback_verified`、Readback=`passed`且Theme Check=`failed`；Theme Check text/JSON各一次、version exact2，push/pull各一次、Publish0。Rust evidence exact只有`failure_phase="cli-identity"`，post-failure vector按actual JSON attempt追加capture限制，raw/digest/version bytes在stdout/stderr/report/manifest count0。回写readback、把identity drift伪装成validation/process error、继续input-stability或passed、泄漏identity bytes的mutants失败

#### Scenario: post Theme Check initial CLI identity child failure保留verified readback与positive exit
- **GIVEN** push与scoped readback已passed，post第一次`shopify version` child以23退出并产生synthetic raw bytes
- **WHEN** Go oracle与Rust CLI完成failure projection与runtime finalization
- **THEN** exact 133 children（Git129/Shopify4）、top-level23、overall=`incomplete`、deployment=`readback_verified`、Readback=`passed`且Theme Check=`failed`；version exact1，Theme Check text/JSON count0，push/pull各一次、Publish0。Rust evidence exact为`cli-identity/nonzero/23`，post vector不追加未attempt的JSON capture限制；raw child bytes在stdout/stderr/report/manifest count0。回写readback、吞掉positive exit、启动checks/after sample、eager追加JSON限制或泄漏raw bytes的mutants失败

#### Scenario: post Theme Check config drift不回写verified readback
- **GIVEN** push与scoped readback已passed，post frozen candidate checks与两次CLI identity sample均成功，但原始config在JSON child期间发生bytes drift
- **WHEN** final input-stability完成governed candidate复验后发现config hash变化并finalize failure
- **THEN** exact 140 children（Git133/Shopify7）、top-level1、overall=`incomplete`、deployment=`readback_verified`、Readback=`passed`且Theme Check=`failed`；text/JSON各一次、version exact2，push/pull各一次、Publish0。Rust evidence为`input-freeze/validation`，post-failure vector按actual JSON attempt追加capture限制，changed config raw bytes在stdout/stderr/report/manifest count0。跳过4个candidate-stability Git child、回写readback、继续passed或泄漏config bytes的mutants失败

#### Scenario: post Theme Check final config reread failure保留verified readback
- **GIVEN** push与scoped readback已passed，post frozen candidate checks与两次CLI identity sample均成功，但JSON child移除authoritative local config
- **WHEN** final input-stability完成governed candidate复验后plain reread config失败并finalize failure
- **THEN** exact 140 children（Git133/Shopify7）、top-level1、overall=`incomplete`、deployment=`readback_verified`、Readback=`passed`且Theme Check=`failed`；text/JSON各一次、version exact2，push/pull各一次、Publish0。Rust evidence exact为`input-freeze/validation`，safe diagnostic为`read Theme Check config`，post-failure vector按actual JSON attempt追加capture限制；Go可保留OS/path上下文但不得泄漏config bytes，synthetic config sentinel在Rust stdout/stderr/report/manifest count0。回写readback、把missing config当作drift/passed、重跑remote write或泄漏config bytes的mutants失败

#### Scenario: no-content与post Theme Check failure限制同时保留
- **GIVEN** governed push/readback已passed且push evidence证明theme tree无内容变化，随后post Theme Check text child以positive exit失败
- **WHEN** final report与runtime manifest应用closed reducer
- **THEN** no-content limitation exact位于post-theme-check-failed base之前，两项事实都保留；push delta为changed=false/count0/empty paths，overall=`incomplete`、deployment=`readback_verified`、Theme Check=`failed`且top-level保留child exit。任一限制覆盖另一项、把no-content误当skip push/readback、改回passed或重排conditional limitations的mutants失败

#### Scenario: no-content与final-CAS failure使用source替换式reducer
- **GIVEN** push evidence证明theme tree无内容变化，Shopify scoped readback已逐bytepassed，但最终remote CAS mismatch
- **WHEN** failed-readback reducer生成report与runtime manifest
- **THEN** push evidence仍为changed=false/count0/empty paths，overall=`incomplete`且deployment=`readback_verified`；Cannot Claim exact使用final-CAS base与实际conditional limitations，不保留no-content limitation。实现不得据此改写push事实、跳过readback或升级成功，也不得在忠实重写中自行把no-content重新插入该source vector；该事实丢失只可由独立hardening change改变

#### Scenario: no readback no remote success claim
- **GIVEN** dry-run、push-only、push ambiguity或readback failure
- **WHEN** report输出
- **THEN** corresponding lower evidence保留，但Connector delivery/readback/Preview/Editor/Publish/Live不得升级为success claim
