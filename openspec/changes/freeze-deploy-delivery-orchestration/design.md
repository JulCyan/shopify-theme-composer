## Context

本change以唯一只读来源baseline `6fae358a6dcecb51dbc77ae775e2bf3fa665b850`为provenance。审计只使用隔离副本；未读取凭据、真实theme content或被排除项目，也未向来源项目写入任何文件。下表逐requirement记录实际人工核对过的relative source/test locators，不以整文件或“对应tests”代替traceability。

| Delivery requirement | Confirmed source locators | Confirmed test locators | Evidence type | Intentional neutral divergence |
|---|---|---|---|---|
| deploy CLI/source class/dry-run | `cmd/shopify-theme/main.go:53-61,121-129,1160-1393,1419-1468`; `internal/deployworkflow/workflow.go:234-384,2342-2356`; `internal/deploytarget/target.go:78-119,159-187`; `internal/safepath/safepath.go:10-33` | `cmd/shopify-theme/main_test.go:1456-1518`; `internal/deploytarget/deploytarget_test.go:35-91`; `internal/safepath/safepath_test.go:10-21` | static source + CLI/unit tests；parser、late-validation、Unicode 15与custom-dist authority matrix由本change RED补齐 | executable/product name only；retired aliases与registered evidence-out shim不迁移 |
| source branch gate/revalidation | `internal/deployworkflow/workflow.go:395-558,1188-1234`; `cmd/shopify-theme/main.go:1419-1434` | `internal/deployworkflow/workflow_test.go:108-157,426-463`; `cmd/shopify-theme/main_test.go:1482-1500` | static source + unit/CLI tests；ordinary equal non-SHA dynamic gate由本change RED补齐 | raw Git output不进入persisted/user-visible errors，是credential security divergence；普通HEAD/origin不新增regex |
| Plan JSON/ordered steps | `cmd/shopify-theme/main.go:165-281,527-580`; `internal/deployworkflow/workflow.go:91-384,1756-1835` | `cmd/shopify-theme/main_test.go:57-109,899-1044,1456-1481,1597-1611`; `internal/deployworkflow/workflow_test.go:21-107` | static source + unit/CLI tests | self-executable与Cannot Claim文案改为唯一产品/中性范围；source evidence-finalize trace因非OpenSpec authority明确defer且不输出假command |
| artifact materialization/governance | `cmd/shopify-theme/main.go:527-599`; `internal/deployplan/deployplan.go:19-387`; `internal/deployplan/governance.go:1-824`; `internal/runartifact/runartifact.go:15-611` | `cmd/shopify-theme/main_test.go:57-108`; `internal/deployplan/deployplan_test.go:21-204,213-264,266-580,582-647`; `internal/runartifact/runartifact_test.go:14-216` | static source + CLI/integration/filesystem tests | fixture/store/report文本中性化；post-build source stability、schema/hash、fresh registry reload、umask与atomic order不变；runtime capabilities只按本change启用；runtime path-binding limitation增加neutral Cannot Claim suffix但不改变source mutation |
| governed artifact lineage/native merge | `cmd/shopify-theme/main.go:1555-1621`; `internal/artifactlineage/lineage.go:23-843`; `internal/runartifact/runartifact.go:130-611` | `cmd/shopify-theme/main_test.go:1511-1518`; `internal/artifactlineage/lineage_test.go:19-398,427-616`; `internal/runartifact/runartifact_test.go:14-216` | static source + local-Git/filesystem integration tests | exact trailer namespace、artifact bot identity、message与stage使用Shopify Theme Composer；不读foreign history |
| serial execution/CAS/failure truth | `cmd/shopify-theme/main.go:1321-1352`; `internal/deployworkflow/workflow.go:571-1131,1133-2319,2334-2341` | `internal/deployworkflow/workflow_test.go:158-463` | static source + local-Git integration tests；Plan后signal注册时点、pre-Plan/dry zero-registration与executor context分层由本change RED补齐 | Shopify CLI metadata与claim文案中性化；固定store数量不复制；credential-bearing remote URL及all raw Git/Shopify output不序列化/回显；source允许project/connected同repo |
| Theme Check frozen ratchet | `internal/deployworkflow/themecheck.go:29-1178` | `internal/deployworkflow/themecheck_test.go:19-639` | static source + PTY/parser/integration tests | Shopify CLI metadata仅改产品identity；source `summarizeThemeCheckBlockers`的raw check/message summary由安全closed projection取代，raw version/check/message/text/JSON及output digest不持久化，只在memory用于identity/ratchet |
| structured report/evidence layers | `cmd/shopify-theme/main.go:165-281,337-363,1239-1352`; `internal/deployworkflow/workflow.go:217-233,561-1131,2334-2341`; `internal/runartifact/runartifact.go:15-611`; `internal/featureevidence/featureevidence.go:18-286` | `cmd/shopify-theme/main_test.go:29-112,1040-1125,1519-1595`; `internal/deployworkflow/workflow_test.go:262-317`; `internal/runartifact/runartifact_test.go:14-216`; `internal/featureevidence/featureevidence_test.go:14-127` | static source + unit/CLI/filesystem tests | stage与claim文案改为唯一产品/通用多站点表述；non-OpenSpec evidence finalizer不迁移且另开后续slice |

| Target/readback requirement | Confirmed source locators | Confirmed test locators | Evidence type | Intentional neutral divergence |
|---|---|---|---|---|
| requested target/neutralized naming rule/selector | `internal/deploytarget/target.go:25-109,122-182,184-260` | `internal/deploytarget/deploytarget_test.go:9-41,43-91` | static source + unit tests | expected display name prefix/text exact改为Shopify Theme Composer且无fallback |
| theme list process/parser/resolution | `internal/deployreadback/readback.go:57-145,282-320,364-369` | `internal/deployreadback/readback_test.go:14-117` | static source + fake-process/unit tests；fd/cancel、missing/null/composite矩阵由本change RED补齐 | Shopify CLI metadata仅改产品identity；URL适配full-domain registry；raw CLI output不进入persisted/user-visible errors |
| execute target/Live/revalidation | `cmd/shopify-theme/main.go:1263-1322`; `internal/deployworkflow/workflow.go:1149-1234` | `cmd/shopify-theme/main_test.go:1519-1595`; `internal/deployworkflow/workflow_test.go:343-362,435-463` | static source + CLI/unit tests | none |
| minimal pull/path/byte comparison | `internal/deployreadback/readback.go:148-239,322-363`; `internal/deployworkflow/workflow.go:669-688,898-1077,1287-1335`; `internal/shopifyjson/json.go:47-56,81-103` | `internal/deployreadback/readback_test.go:118-311`; `internal/deployworkflow/workflow_test.go:262-317`; `internal/shopifyjson/json_test.go:37-74` | static source + fake-process/filesystem tests；duplicate/NUL/symlink/special-file/cleanup-error与three-scan windows由本change RED补齐 | store authority适配current full-domain registry；temp/fixture names中性化；pull raw output不进入error/runtime；cleanup error仍按source忽略 |
| polling/final CAS/Result | `internal/deployreadback/readback.go:18-35,260-279`; `internal/deployworkflow/workflow.go:1243-1356,1940-1974` | `internal/deployreadback/readback_test.go:312-354` | static source + readback Result unit tests；polling normalization/timer/cancel与final-CAS workflow缺口由本change Task 6.5 RED补齐 | none |
| readback claim isolation | `internal/deployworkflow/workflow.go:561-898,1079-1084`; `internal/deployreadback/readback.go:260-279` | `internal/deployworkflow/workflow_test.go:262-317`; `internal/deployreadback/readback_test.go:312-354` | static source + report/result tests | claim文案中性化；证据层级不变 |

进入spec的要求均由source与tests中的可观察contract交叉确认。Source中的company-branded display names、module paths、bot identity、trailer namespace、固定store数量与fixture值没有复制；对应行为只保留通用规则并改为唯一产品名称Shopify Theme Composer。Raw audit输出不提交。

Exit code另完成隔离executable observation以补现有tests缺口：冻结binary以offline module mode构建，neutral fake Git exit 23在source gate与lineage保留到top-level并实际exit 23；neutral fake Shopify list同样exit 23但经typed target resolution后top-level exit 1；隔离overlay test证明Theme Check PTY wait error仍可由`ExitCode` interface发现23，另证明joined 23→17采用first match。Source locators为`cmd/shopify-theme/main.go:46-50,206-235,366-395`；现有`cmd/shopify-theme/main_test.go:1384-1432`只确认显式coded report exit 2，未覆盖generic child，故Task 9.1承接完整RED矩阵。Observation只记录exit/call category，不提交raw child output或临时产物。

当前Rust项目已有single Cargo package、composition/materialization、dev orchestration、external Git/Shopify process boundaries与neutral store registry。Composition已经预留`CompositionPurpose::Deploy`，但正式CLI尚未暴露deploy，也没有artifact lineage、target/readback、Theme Check或deploy report实现。

## Goals / Non-Goals

**Goals:**

- 忠实重现source class、source branch gate、dry-run Plan、ordered steps、target/Live gates、artifact lineage、exact-ref push、readback、Theme Check与evidence truthfulness。
- 保持单package模块化单体和一个正式binary；内部模块按完整deploy能力组织，不按Go package机械映射。
- 复用current composition transaction/hash/evaluation authority；下游不得只相信序列化声明。
- 让所有Git/Shopify调用使用structured argv，并用fake executables/local bare repositories验证；实现不触发真实remote。
- 将local artifact、Git commit/ref、declared Connector、Shopify target、readback、Preview/Editor、Theme Check、Publish与Live分层报告。

**Non-Goals:**

- 不提供旧binary/command alias、retired flags、bootstrap lineage、旧trailer reader、migration或dual-mode compatibility。
- 不替换Shopify CLI为Admin API/SDK，不替换Git CLI为libgit2/gix。
- 不自动安装Git、Shopify CLI、Node或认证；不读取认证文件。
- 不执行真实fetch/pull/push、Shopify list/pull/check/publish或GitHub Connector写入。
- 不在本change实现backfill/反向同步、browser Preview验收或Publish。
- 不因可疑source behavior“顺手修复”流程；发现source/tests/executable冲突时暂停对应subslice并保留其它开发。

## Decisions

### 1. 一个高层`deploy`入口，内部按能力分层

面向操作者的完整交付流程只有`deploy`。Plan还会通过当前`shopify-theme-composer` binary自调用`deploy-plan`与`deploy-lineage-merge`两个内部步骤；它们是plan中可观察、可单独合同测试的subcommand，不是第二条高层deploy workflow，也不构成旧binary alias。两者的flags、runtime evidence与错误边界分别在artifact/lineage requirement冻结，并不得接受退休的compatibility/bootstrap flags。Rust结构预期为一个`deploy`模块，内部包含typed plan/source gate、artifact/lineage、workflow、target/readback与Theme Check；process execution继续放在`external`边界。模块共享typed values但不建立通用状态机或多个crates。

两个low-level subcommand各自保留Go FlagSet stop/value/bool语义与raw exact-empty required gates；不能直接复用高层deploy已经normalized的typed parser。尤其whitespace run ID会触发runtime auto generation，而whitespace branch/readback base会在runtime/evidence后late失败，这些side effects属于正式surface。

Deploy family的public parser保留source的两层行为：dispatch先删除全部exact `--` token，然后使用Go `flag.FlagSet`的first-positional stop、option-looking scalar value、repeated last-wins与bool grammar。`theme-check-mode`的重复检查在删除后、FlagSet前扫描完整normalized argument vector（包括positional之后），不能被普通last-wins吞掉。Rust实现复用已经为dev验证过的Go-compatible primitive parser，但deploy必须有自己的RED/black-box matrix，不能假定Clap默认等价。

Validation也保持source顺序。Config/release omitted slug先额外运行一次无context `git branch --show-current`，显式slug没有该child；derived slug grammar比deploy branch segment更宽，显式deploy branch末段也不要求等于feature slug。Parse/store/source-class/branch与explicit-empty mode错误发生在runtime前；unsafe/colliding run ID则先运行三项provenance Git child，再由fresh registry/path runtime creation拒绝。其后建立deploy runtime，再运行完整source gate。Nonempty invalid Theme Check mode与relative explicit config属于late Plan validation：dry在source gate后，nonLive execute甚至在theme list与五项connected Git inspection后才失败；Live invalid mode在list后的Live gate先失败。Initial connected五项不是同一runner：remote identity两项和readiness branch/status用CombinedOutput，最后HEAD用stdout-only Output；exact order是identity→readiness→HEAD。Execute缺selector或explicit declared branch在Shopify list前以terminal failure artifact停止；缺connected root则只有在list resolution与Live gates通过后才停止。这个顺序是可观察的call count、filesystem、phase enum与evidence contract，重写不得前移或复用preliminary/gate结果。

实现顺序为：CLI+source gate+dry plan→artifact evidence→lineage→target/readback→execution/CAS→Theme Check→full report。每一slice先RED contract/mutation，再production，再fresh gates和独立review。

### 2. Dry-run保留fetch-first语义但不触碰Shopify

Source behavior把`git fetch origin`视为authoritative source gate的一部分，即使effective dry-run也运行。该行为不是filesystem-pure，也可能访问network；source gate的Git children只继承调用者context/environment，source CLI传入的background context没有额外deadline、non-interactive override或output cap。这里忠实保留已观察行为并记录限制，不把connected workflow的2分钟timeout误套到source gate。普通dev/main gate的HEAD/origin只trim并比较，不新增full-SHA gate；只有runtime prelude source commit与scoped main_head在各自后续authority中要求full lowercase SHA。为同时保留source equality/revalidation与credential硬边界，完整raw/trimmed gate identity只驻留memory；persisted Gate使用closed safe projection：matched branch复用validated expected value，full SHA可写，noncanonical pair只写kind/match，wrong/error不写untrusted raw。本项目只以fake Git和local bare origin验证，真实运行需操作者主动调用CLI。Dry-run不解析target、不检查connected root、不调用Shopify，也不写remote；raw whitespace connected root在dry还会作为literal relative path保留，只有execute inspector以TrimSpace判missing。Empty dist忠实使用literal `dist/<store>`，不把已加载registry `defaults.distPath`提升为source没有使用的authority。

这与AGENTS的fetch-first一致，但开发/测试阶段不会用真实origin。测试必须通过temporary `PATH` fake记录exact argv和call order，确保`fetch`之外没有隐藏external effect。

### 3. Plan是声明，Report是执行事实

Plan冻结requested target、source gate、paths、ordered commands与Cannot Claim；它不证明child实际执行。Execution report另行记录step status/evidence、exact commits/ref、readback和failure truthfulness。

Plan中的`binding_matched`只有canonical binding authority才能为true；Shopify theme list本身不返回branch，故由operator声明的branch始终false并带Cannot Claim。Dry-run target resolution明确`not executed`，不得生成synthetic resolved target。

Initial Plan的push/readback command都必须保持声明态。Push只有executor实际进入其iteration时才把top-level `report.steps` refspec替换为governed full SHA；lineage成功不得提前改写未来step，因此pre Theme Check失败时push仍保留literal `<deploy-merge-sha>`。Readback paths为空时exact保留literal `--only <deploy-merge-readback-paths>`，theme selector按resolved target ID→requested ID→requested name→literal unresolved placeholder取值。Lineage report只把nonempty payload-order paths写入execution working Plan与嵌套Plan的`readback_paths`字段；直到executor实际进入readback iteration，才为该iteration和top-level execution `report.steps`重建repeated actual `--only`。因此push或pre-readback gate先失败时，top-level readback command也必须仍是placeholder。Plan不能预先发明路径，consumer也不能借writer invariant排序/去重。Actual push/readback argv不反写嵌套`report.plan.steps`，其仍保留initial声明式占位符。Sync成功带回lineage identities时会按source更新嵌套Plan的对应flags/fields，但这不授权把后续actual child argv反写成Plan事实。该边界由`internal/deployworkflow/workflow.go:616-637,759-823`及高层Go/Rust differential确认。

### 4. Artifact复用composition authority而非第二套builder

Artifact step调用`CompositionPurpose::Deploy`并复用current immutable plan与replacement materializer。Deploy report将composition evidence投影到source-compatible snake_case schema，同时注册evaluation/report与artifact root identity。Artifact child exit 0后，下游才在lineage、Theme Check、readback前重新扫描/验证，防止report、manifest或dist形成漂移的第二权威；child nonzero不会因为stdout里出现committed report而绕过process boundary。

Producer不是validate-all-then-persist transaction：partial report与按raw name byte排序、non-following `DirEntry.IsDir`筛选的top-level theme roots先形成，evaluation canonical artifact随后先写入runtime并注册，才做evaluation readback、theme-tree inspection与完整governance validation。因此后置失败可留下evaluation artifact/manifest entry；这一residue与generic runtime writer失败矩阵一起保留，不能为Rust实现整洁性而重排或回滚。Non-UTF8 directory name直到machine JSON边界才按Go replacement编码。

Runtime writer只canonical serialize当前in-memory manifest；它不会在后续write/Finish时读取disk manifest或重算早先artifact。Post-run `Load`也只在manifest read前重跑root/capability/store/run、fresh registry registered/enabled与output validation，再做lenient decode/identity；artifact rehash是consumer随后显式调用的独立gate。Deploy report reader甚至先于`Load`完成canonical evidence path、final symlink、exact六段与ancestor checks，Load后再比较canonical actual run root与manifest run root，然后才status→`ValidateArtifacts`→metadata→strong file read。这个顺序决定alias、registry drift与artifact drift各自的first error/call count，不能统一成Load-first generic reader。

这里的“验证”不是把所有source evidence都升格为第二authority。Report+manifest registration一起共变时，consumer只对store/output/safety/governance/artifact identity做重新绑定；source/store roots、registry/theme-root列表、cleanup/runtime/report path等仍是evidence-only。Loaded manifest也保留source reader的order/duplicate/enum leniency，specific artifact只取payload-order第一个exact path entry验证required metadata。Report file reader用pre/open/post `SameFile+mode+size+mtime`与16 MiB/hash/size gate；evaluation reader则只有pre-Lstat regular/symlink gate和8 MiB/SHA/canonical/semantic gate，没有opened/post identity check。实现必须分别建模，不能用一个uniform `fs::read` helper悄悄增强或削弱。

Deploy-plan creator返回后不论success/error都join post-build source stability。Initial clean+attached时以同一三子命令InspectSource重读，commit/dirty/detached漂移会让runtime/report terminal failed，即使artifact transaction可能已经committed；initial dirty/detached则按source跳过该复验，不反向声称stable。

Committed cleanup warning保持“artifact已发布”事实，但`PublishedCleanupError`仍让low-level runtime failed/top-level nonzero；同一次high-level artifact child因此停止且不load report、不继续lineage。Precommit/rollback-uncertain保持current transaction semantics。Review-only artifact明确不能用于deploy，且deploy不接受review intent。

### 5. Lineage只使用Git CLI与新产品neutral namespace

Artifact lineage保留source已经验证的核心方法：完整artifact tree形成deterministic commit chain，再以standard two-parent native merge并入Connector branch；readback paths来自跨三条boundary的完整sorted union。只有三边union为空才读deploy tree作single fallback：layout存在优先layout，否则raw-byte lexical first，empty tree失败。Git命令通过structured args执行，不用shell或Git library。

Git commit theme-tree inspector的path domain是non-NUL raw bytes，不是Rust UTF-8 `String`。Source以Go byte-preserving string完成POSIX clean、allowed-root、record-order blob读取、raw-byte sort与root hash；例如`assets/\xff.bin`会继续。Rust内部必须使用能保留该domain的表示，不能在DTO边界提前拒绝或lossy替换；面向JSON/report的readback path安全投影仍是后续独立gate。

为了脱敏且不引入legacy兼容，新commit只写`Shopify-Theme-Composer-Artifact-*`与`Shopify-Theme-Composer-Deploy-Lineage-*`trailers；任何其它namespace都不被识别。Artifact commit使用spec冻结的neutral product bot author/committer，并把author/committer date都固定为authoritative source commit epoch。Native deploy merge不覆盖Git identity/date，沿用connected repository的正常Git配置与执行时间，因此它的SHA只在创建后冻结，不承诺跨执行deterministic。这会使commit SHA不同于Go source，是明确、必要且可审计的product-identity divergence，不改变parent/tree/safety流程；公开前不提供migration器。

Lineage missing仍fail closed并给出manual recovery；本change不发明bootstrap流程。Native conflict保留index及continue/abort guidance，停止当前deploy但不终止整个产品开发流程。

Low-level Run还保留validation-before-history-before-mutation的exact顺序；invalid config/artifact在zero Git时失败，readiness/ancestry失败分别发生在history discovery之前。Object construction使用temporary index及Git object database，native merge使用正常index/branch；任何后续验证失败都不回收objects、不自动abort/reset/prune。High-level artifact-source equality只在lineage child返回后检查，因此另一个已成功且clean/attached的artifact run可能先写objects或移动branch再因Plan source mismatch被拒绝。这个late gate与residue必须如实报告，不能为追求“失败无副作用”而前移或加隐式transaction。Direct low-level CLI还保留ReadEvidence→conditional ValidateReport→unconditional deploy-plan Run Load的filesystem observation与first-error precedence。

这里的unconditional deploy-plan Run Load是ReadEvidence内部first Load之后的**second fresh Load**。First ReadEvidence只检查status succeeded；dirty/detached可在两次Load之间被修复或反向漂移，只有second manifest在first error仍nil时检查succeeded/clean/attached。40个zero source commit仍是full lowercase SHA并不会在这里被新增nonzero gate拒绝；其后现有lineage Git/source行为决定结果。

### 6. Connected sync与push使用多次CAS

Connected root计划时先按source exact顺序规范化identity：fetch whole-output Unicode 15 TrimSpace；push whole-output TrimSpace、LF split、per-line TrimSpace；随后要求唯一push URL逐byte等于fetch URL并冻结normalized identity。`ValidateExecution`先做target/binding、plain Stat-follow-symlink/IsDir、branch gates，再以Background串行跑readiness branch/status，最后才重读origin identity。Readiness与identity都是no-timeout CombinedOutput family，success stderr会污染whole trimmed value；readiness只放行exact branch与empty/`.shopify/` ignored status rows。Source没有project/connected distinct-repository gate，且tests覆盖二者相同，因此Rust不得新增拒绝。Remote raw/normalized URL及external Git/Shopify unclassified diagnostic stdout/stderr可能含credential，只在当前process内以secret-bearing/tainted bytes比较或解析，绝不序列化、hash、格式化到error或复制到step Summary/Evidence；明确受artifact/object contract治理的Git archive/theme payload仍可产生内容/root hash。这是用户credential硬边界优先于source原样Plan/error/output的必要security divergence。Closed projection不做credential heuristic：matched branch从validated expected重建；commit/hash仅放行40/64位lowercase hex；branch ref从validated deploy branch重建；required unknown/noncanonical identity使用固定sentinel，optional omit；conflict/diff path只有canonical allowed-theme path可写，其余只记withheld状态。Source gate memory仍保留raw值完成equal non-SHA与fresh/frozen comparison，不新增regex gate；其它child identity/path只有在即将跨report、self/Git/Shopify argv boundary时才按固定grammar fail closed，不能把tainted value跨process，也不能在原child observation前改变call/error prefix。Theme Check raw version/check/message/text/JSON及其digest也不持久化；memory仍做exact CLI identity与offense multiset比较，report只投影counters/paths/severity/locations和非raw input/binary hashes。

Execution先以source-compatible non-interactive askpass/SSH/editor env和bounded timeout执行native pull得到L0/D0/M0，再把M0和D0传入lineage。Pull error不立即返回：无论pull结果都读取D0，D0 error优先；只有D0可用且pull failed才用NUL conflict diff检查，inspection error再优先于conflict/generic pull error。High-level只在returned M0 nonempty时验证三SHA并更新plan；M0 empty时按source跳过identity gate/update、把sync标passed并继续，不能在Rust中顺手拒绝。Sync source stage先以exact heads-to-remotes destination refspec把connected deploy branch fetch到source root，随后用不同的caller-context/no-timeout CombinedOutput lookup读取source tracking D0；只有trim后的lookup bytes与connected D0逐byte相等才进入local object availability，不能用FETCH_HEAD、stdout-only remote-ref runner或省略destination来替代。Availability之后还必须在source root使用独立15秒stdout-only remote-ref runner完成final D0 CAS；connected root即使有不同origin也不是这个CAS的authority。完整artifact/lineage trailer、tree、blob与readback-path验证发生在线age report consumer；push preflight中的source `validateFrozenDeployBinding`（`internal/deployworkflow/workflow.go:1484-1520,1900-1926`）只复核exact deploy parents及reused路径的first-parent history（merged路径复核parent relation），不能重复整套artifact inspection。Push前另重验source gate、target、origin与remote D0；push只允许governed full SHA到exact branch且不force。Child nonzero视为ambiguous，必须独立`ls-remote --refs`读取exact remote ref，而不是假定“没有写入”；该remote-ref runner是15秒/250ms、noninteractive、stdout-only Output，成功stderr不参与parser，不能与readiness/identity CombinedOutput统一。Readback后再做final remote CAS，把Shopify bytes窗口绑定到同一deploy commit。

RunStep已返回success但high-level发现nonempty M0对应三SHA不完整时，source直接失败且不把returned success evidence写入report step；本项目只添加closed failure diagnostics，不能把memory中已有的full sync evidence误当作已批准证据。该分支仍保持SourceCommit after=0。

Push argv始终含`git -C <connected-root> push origin <sha>:refs/heads/<branch>`，即使process cwd是project root也不能省略`-C`。Ambiguous分类忠实使用direct `*exec.ExitError` type assertion：ordinary nonzero与post-spawn CommandContext kill会做15秒WithoutCancel readback；start/pre-spawn cancel/`exec.ErrWaitDelay`返回empty StepResult且readback0。这里不能用`errors.As`或统一timeout概念扩大/缩小远程观察。若ambiguous readback确认exact deploy merge，report保留`pushed_ref`与`deployment_status=pushed`事实，但push step仍failed、整体仍incomplete并停止进入Shopify readback；“远端出现SHA”不能替代完整readback。反过来，push child exit0也不单独产生pushed事实：紧随其后的post-ref lookup unavailable时保留child exit与success prefix，但不生成`remote_sha`/`pushed_ref`、不进入Shopify readback。

Push前ancestor与delta也不是generic Git abstraction：两者使用executor-context CombinedOutput、exact merge-base/diff argv且位于remote preflight→binding→delta→origin sample的固定序列；delta success stderr会进入raw NUL parser，再由safe projection隔离。不能用Git library或Output改变该observable boundary。

Pre-push remote SHA与deploy commit相等只把result分类为`up_to_date`，不跳过副作用；`up_to_date`与`updated`都执行exact一次push和一次post-push ref readback。实现不能把前者当成本地no-op optimization。

Origin equality仍只是离散sample；pull/fetch/push/ls-remote都继续使用literal `origin`，sample之后的config swap可能绑定另一remote，因此报告保留actual network child未绑定Cannot Claim。Sync把M0带到source root时先probe `cat-file`，任一probe error都执行local `fetch --no-tags --no-write-fetch-head <connected-root> <M0>`并复验；该fetch不使用network env/timeout，可能在随后失败时留下objects。Lineage consumer对merged/reused结果也用不同binding：merged要求deploy=lineage且first parent=M0；reused要求deploy=M0并额外跑first-parent rev-list包含lineage，不能用merge-base或缓存近似。

这套顺序是同步straight-line workflow，不新增长期状态机。Report状态只投影已经发生的steps：local failure=`failed`，可能已远程生效但证据不完整=`incomplete`，full commit/push/readback=`passed`。

Step evidence不是runner内部observation log。Source在readback早期、artifact ShellAdapter构造result前的command/load/decode/first-governance、lineage report消费、push precommand与Theme Check pre-ratchet failure返回empty domain evidence；sync则随source返回点保留增长prefix。Artifact successful RunStep evidence却会在high-level检查structured report前先写入report step，所以missing report或second governance failure保留closed 5-key artifact result；push ambiguous/post-binding、readback final-CAS、Theme Check actual ratchet failure也保留各自完整late evidence。No-content与post Theme Check failure是可叠加事实：reducer先放no-content limitation再放post-failure base，不能用单一“最终失败原因”覆盖。Final-CAS failure却按source直接选择failed-readback base，仅把closed conditional limitations带回，因此会丢掉此前的no-content limitation；本change忠实冻结这一疑似缺陷并列入独立hardening review，不在Rust中静默统一两种reducer。Credential清理只删除或固定投影source已有字段，不授权把attempts、delta、arbitrary result map或已加载report内容补进原本empty的failure shape。

Executor SourceCommit又是独立stdout-only Output family：使用executor context和adapter root-or-dot，before/after按source分支调用，success stderr丢弃。它不能借用runtime provenance、source gate或connected HEAD结果，也不能统一成CombinedOutput。

### 7. Target naming仅保留规则，不复制来源品牌

Selector precedence、role/binding gates与purpose title conversion保持source behavior。所有TrimSpace、IsSpace、simple lower/upper都固定为frozen Go 1.26.4的Unicode 15.0.0 tables，避免Rust host table漂移或multi-rune expansion。Expected display names使用唯一Shopify Theme Composer title；不保留旧name fallback。List payload的role按原始JSON string保留；只有Live判断会trim并做simple lowercase后匹配`main|live`，explicit expected role仍逐byte比较。List wrapper按match→processing→dev/Live→blank requested branch→pure expected-role gate；branch-bearing pure resolver则按match→blank theme branch→dev/Live→expected role→expected branch，两者不能抽成统一gate order。Pure role-only selector不接高层list/execute。List不包含Connector branch，重验证只能观察ID与role漂移；declared branch在request/plan/target之间做local equality gate。Registry的`shopifyStore`当前contract使用完整domain，因此URL builder以full domain为authority，逐byte生成`https://<domain>?preview_theme_id=<id>`与`https://<domain>/admin/themes/<id>/editor`，不再次append suffix或percent-encode。这是对当前Rust config contract的必要adapter差异，测试使用`example.myshopify.com`。

Theme list parser本身不增加Rust式strict DTO gate。Source的Go JSON decoder对known tags先exact、再按frozen Unicode 15 `bytes.EqualFold`/SimpleFold匹配（含`proceſſing`边界），payload-order duplicate sequential decode且later successful value通常覆盖（null对string/bool no-op），并把invalid UTF-8/unpaired surrogate替换为U+FFFD；但任一known-field wrong type会使whole decode最终失败，不能因同key另一个duplicate合法而忽略。ID解到generic JSON value，string与direct number各自规范化，其余JSON类型沿用Go-compatible generic formatting；missing/null name、role、processing保留zero value，unknown fields忽略。这个宽松边界只影响payload解析，后续selector/role/processing safety gate仍按冻结顺序执行；tests必须覆盖Unicode fold/case/duplicate/replacement/missing/null/wrong-type/composite矩阵，不能由Serde派生默认行为。

Resolution仍是source四字段closed struct：status、always-present binding bool、summary、optional string error。安全投影只能改写CLI/parser error字符串，不能omit false、增加typed process对象，或让普通resolution gate也出现error key；这样Plan exact JSON shape与credential边界同时稳定。

所有deploy Shopify process复用current Rust product metadata：INFO exact `n:shopify-theme-composer|v:<compiled-version>|p:none|m:none`，IDS exact `s:shopify-theme-composer|r:deploy-execution`；parent env继承且last-wins覆盖这两项。

Live role仅触发更严格ID/confirmation/pre-Theme-Check gate。产品不调用Publish，因此即使role为main/readback通过也不能声称Live。

### 8. Readback比较exact source bytes

Readback expected bytes在push前从governed deploy commit冻结；dist只用于local unit seam。每个attempt batched pull所有lineage paths到fresh temp，present files按Git blob bytes比较，missing files要求boundary deletion evidence。单次mismatch只成为polling的last error，不能提前终止；high-level Go/Rust differential以第一次mismatch、第二次exact冻结两个独立temp root、两次pull与最终`passed/readback_verified`。Bytes通过后的final remote CAS mismatch或child failure则是必要停止点：high-level differential证明passed Readback必须保留，但step/overall转为failed/incomplete且不得升级full success；positive child exit继续穿过safe error projection，raw child bytes不进入Rust machine evidence。Low-level requested duplicates保序并重复形成`--only`/verified项，只有expected-missing map拒绝duplicate；NUL不做更早validator hardening而在process start失败。Pulled filesystem忠实使用follow-symlink `stat`并只拒绝directory，随后由普通read API处理non-directory target；Stat与ReadFile不做inode binding。Frozen-map comparator先读pulled再parse expected/pulled，dist comparator则先读dist、再pulled、再parse两者，first error与call count不可被uniform helper重排。Fresh temp cleanup通过defer best-effort attempt但忽略cleanup error，因此既不等于regular-file/anti-blocking guarantee，也不保证failure后zero residual。

Local/non-remote Step evidence仍把`final_remote_sha`作为present empty string key并标`final_remote_cas_status=not_applicable`，只omit `artifact_commit`；不得因Rust Option建模改变machine JSON shape。Expected-missing slice也保留Go nil/non-nil差异：remote empty是`[]`、remote nonempty按payload order、local是required present `null`。

Readback authority保留两个容易被Rust集合/Option建模抹平的source差异：`expected_files=None`与`Some(empty)`不是同一状态；只有pending expected-missing在requested traversal和batched child之后做sorted completeness gate，未请求的extra expected-files key则被忽略。Final remote evidence同样总有`final_remote_sha` key：lookup unavailable为空值/CAS failed，mismatch为actual SHA/CAS failed，remote match后的artifact identity failure仍为governed SHA/CAS passed。

Readback scalar也不能用一个Rust normalized-string type统一：pull store/theme ID用TrimSpace只判blank但保留raw argv，Result target ID/name/URLs则只拒绝exact empty，direct seam的whitespace-only值仍通过。高层target通常已更严格，但low-level合同和call counts必须忠实。

Governed present/deletion bytes使用source的no-context Git blob helper：`ls-tree -z`后按mode/path/blob grammar取OID，再`cat-file blob`，没有内部timeout/cancellation/output cap。Deletion refs按readback base、lineage first parent、lineage、optional artifact parent、artifact的first-occurrence顺序短路。为防tainted child identity跨argv，本项目在OID首次进入下一child argv前增加full-40 hard gate；canonical路径调用/bytes不变，malformed raw只安全失败，这是approved credential-boundary divergence。

Remote readback前仍保留source的mutable-dist三次stability observation：high-level artifact governance inspect、RunStep freeze内部governance inspect、随后explicit root inspect，之后才转入governed commit authority。前两scan之间的漂移会失败，第三scan后的漂移不改变本轮commit bytes；“commit是authority”不能被实现成删掉或合并这些前置scan。

JSON只允许移除最前方已验证的Shopify generated transport header：忽略header前的space/tab/CR/LF，首个`/*...*/`内必须同时包含60个hyphen marker与exact `IMPORTANT: The contents of this file are auto-generated.` marker；移除comment后再移除紧随的space/tab/CR/LF。无header且本身为Go `json.Valid` bytes时原bytes完整保留；header case的剩余body也只做同一byte validator。它会接受duplicate object keys、JSON string中的raw invalid UTF-8与unpaired surrogate并保持原bytes；不得用Serde Value parse/re-encode收窄。随后逐byte比较，不做semantic equality或reformat。这样key order、whitespace、number lexeme和已接受的weird bytes仍属于交付contract。Polling只解决Connector延迟，不吞掉最终错误；final remote CAS失败使整体incomplete。Readback evidence的interval/timeout不是numeric milliseconds，而是effective values经frozen Go `time.Duration.String()`得到的JSON strings；默认exact `5s|2m0s`，subsecond使用`ns|µs|ms`与trimmed fraction，minute/hour保留compound zero-second lexeme。

### 9. Theme Check使用frozen双输出ratchet

Theme Check保持`none|pre|post`三模式与source的absolute-zero/changed-file ratchet。Candidate先冻结，随后plain读取config；remote config authority按clean path是否等于project default决定，故absolute same-default仍读Git blob，different path才是tooling。Final stability也先重验candidate再plain rereadconfig；这两次ReadFile都没有regular/identity/size/context binding并形成closed Cannot Claim。Candidate有errors时baseline exact取sync后的M0而不是D0/default branch/artifact parent。每个candidate/baseline run按text child→snapshot verify→text parse→JSON child→snapshot verify→JSON parse→consistency串行，不能先跑双child；after identity只在candidate zero-error run success或baseline run success后调用，不是finally。Version与JSON child均使用project cwd、deploy Shopify env、caller context、null stdin、CombinedOutput、无inner timeout/output cap且single Wait；raw version/JSON/offense fields仅在memory比较。每个snapshot先拒绝empty config，再使用fresh temp parent，并按0700 build、0644/0755 files、0400 config、root inspection、0444/0555 files、deepest-first 0555 dirs、0500 parent、final read-only verification的顺序物化；materialization error同步cleanup，成功后defer以baseline→candidate的LIFO顺序best-effort chmod/remove，所有cleanup error忽略且可残留full theme/config snapshot，不能改写ratchet结果或移除Cannot Claim。Text输出需要PTY，因为source测试证明CLI文本形态依赖TTY；实现时优先复用已有exact-pinned低层依赖能力或选择一个最小成熟PTY crate，并在引入前核对官方项目/docs与license metadata，不引入async runtime。

PTY只服务短命令captured output，不扩展dev child为PTY/process group，也不改变direct-child supervisor合同。Text path使用40x240、64 MiB+1 reader；overflow或non-EIO read error会attempt Kill并mandatory Wait且丢弃partial bytes，EIO按normal EOF，normal/EIO只Wait一次。JSON path不得共享该cap/PTY runner：valid >64 MiB combined output仍交给verify/parser，actual JSON child才追加其no-inner-timeout/output-bound Cannot Claim。Executable identity的before/after sample并不绑定中间literal `shopify` children；PATH可swap后恢复而仍matched，报告必须保留这一限制。JSON top-level `null|[]`按source可形成zero rows，且没有row-count-to-text/frozen-files coverage gate；path在decode后通过Abs/Rel canonicalize。Ratchet的changed只看per-path bytes SHA、不看mode；offense equality/sort使用raw NUL-delimited string key，因此存在validator-accepted不同tuple key collision并按source视为inherited pass。这些疑似source缺陷在本slice只通过RED忠实冻结并列入公开前独立hardening审查，不能在Rust rewrite中静默修复。无法在target platform提供PTY时Theme Check capability fail closed，deploy的其它local/dry plan能力仍可运行。

#### Rust PTY dependency decision（Task 8.1）

JIT audit在基线`6fae358a6dcecb51dbc77ae775e2bf3fa665b850`的`internal/deployworkflow/themecheck.go:50-103`确认：source使用`creack/pty.StartWithSize`，而该上游的[官方实现](https://github.com/creack/pty/blob/master/start.go)明确创建新session并设置controlling terminal；runner本身只保留direct child、master reader与显式Kill/Wait。Rust标准库只提供`Command`与受严格async-signal-safety约束的Unix [`pre_exec`](https://doc.rust-lang.org/std/os/unix/process/trait.CommandExt.html)，没有跨Unix的safe `openpty`构造器。现有exact-pinned [`rustix 1.1.4`](https://docs.rs/rustix/1.1.4/rustix/)已提供`setsid`、safe `ioctl_tiocsctty`与`Winsize`，但其低层PTY API不能单独覆盖Apple与Linux的同一`openpty`入口。

选择在`cfg(unix)`下exact pin [`rustix-openpty 0.2.0`](https://docs.rs/rustix-openpty/0.2.0/rustix_openpty/fn.openpty.html)，并给现有`rustix 1.1.4`显式增加`termios` feature。该crate只返回CLOEXEC master/slave `OwnedFd`并接受`Winsize`，不接管command、reader、context、Kill或Wait；其[发布清单](https://github.com/sunfishcode/rustix-openpty/blob/main/Cargo.toml)显示Rust依赖仍为`rustix ^1.0.0`，因此会与本项目的exact `1.1.4`统一，现有lock中也已经包含它所需的`errno`与`libc`版本。实现固定为`openpty(None, 40x240 Winsize)`→slave克隆绑定stdin/stdout/stderr→最小`pre_exec`内仅执行async-signal-safe的`setsid+TIOCSCTTY`→spawn后关闭parent slave→master同步读取→`std::process::Child` direct Kill/Wait。`pre_exec`禁止分配、读取环境、加锁或格式化错误。当前项目只注册SIGINT/SIGTERM而不注册SIGCHLD；必须维持这一点，因为`openpty`上游记录了部分平台在已安装SIGCHLD handler时调用`grantpt`的限制。非Unix只编译fail-closed adapter，不把Theme Check PTY扩展为Windows ConPTY，也不影响其它deploy/local plan能力。

没有选择[`portable-pty 0.9.0`](https://docs.rs/portable-pty/0.9.0/portable_pty/)：其[Unix spawn实现](https://docs.rs/portable-pty/0.9.0/src/portable_pty/unix.rs.html)除PTY/session/ctty外还重置多个signal、清空signal mask并关闭所有大于2的fd，而且[清单](https://github.com/wezterm/wezterm/blob/main/pty/Cargo.toml)引入`anyhow`、`nix`、`serial2`、`shell-words`等与本slice无关的策略和依赖，不能作为source-equivalent的透明封装。没有直接选择`nix::pty::openpty/forkpty`：项目已有rustix OS facade，新增第二套facade不能减少spawn glue，而[`forkpty`](https://docs.rs/nix/latest/nix/pty/fn.forkpty.html)还把多线程fork后的安全责任扩大到本项目。也不直接手写`libc::openpty`，避免复制`rustix-openpty`已经封装的Apple/Linux差异与CLOEXEC处理。

`rustix-openpty 0.2.0`的发布license expression为`Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT`，与`rustix 1.1.4`一致；`portable-pty`为MIT。这里仅记录依赖许可证元数据，不替项目选择LICENSE，也不代表第三方notice/版权审查已经完成；这些仍是public release前的独立门禁。

#### Rust tar dependency decision（Task 8.2）

Theme Check baseline只在memory中逐entry读取`git archive --format=tar`，不把archive解包到filesystem。采用primary crate repository/docs当前`tar 0.4.46`的streaming `Archive::entries`，exact pin并关闭只与unpack xattr相关的default feature；不引入async runtime。该版本高于修复PAX size视图差异的`0.4.45`，避免使用受影响的`<=0.4.44`。Crate metadata license为`MIT OR Apache-2.0`；这里只记录第三方依赖元数据，不代表项目LICENSE选择或public release clearance。

### 10. Runtime evidence没有mutable latest

Artifact、lineage与deploy execution各使用`.runtime/<capability>/<store>/<run-id>/...`exact run path，report/evaluation必须在manifest中注册并由hash/size/role/content-type验证。Run ID是唯一定位；不读取latest alias或任意外部report path。Generated ID先产生固定regex base，collision suffix在Mkdir loop内按`-1,-2,...`选择且不重走base validator；final path/manifest使用selected suffixed ID。Runtime identity在mkdir前fresh reload registry，requested 0755受umask且不chmod existing parent；atomic write固定`CreateTemp→unconditional deferred remove→chmod0644→write→close→rename`且zero fsync，remove在success/failure均attempt且error ignored。Failure residue也按source冻结：initial manifest失败best-effort删run dir，artifact/register后manifest失败不rollback file/in-memory state，Finish write失败留下in-memory terminal与old disk且同Run不能retry。Writer只serialize in-memory manifest；disk parity/artifact rehash仅在显式validator调用点发生。`WriteArtifact`要求target absent并写新bytes，`RegisterArtifact`要求target existing/readable并登记其bytes，不能统一成existing-target rejection。Manifest Load与strict step/report readers还保留Go Unicode SimpleFold、duplicate、type-specific null与replacement semantics，区别只在unknown field是否拒绝；任一known-field type mismatch均使whole decode失败，即使另一duplicate合法。Collision、manifest field order/status transition、artifact path/enum与显式parity readback都按shared source substrate冻结；不以一句“safe runtime ID”留给实现自行解释，也不复制本change未使用的legacy capability allowlist。

Runtime `InspectSource`也不能复用source-gate parser：rev whole output才Unicode Trim，status按raw byte length判dirty，branch任意error只置detached；rev/status error才由caller投影40-zero+dirty+detached。Noncanonical rev仍完成status/branch，并在`New.resolveIdentity`完成fresh registry/ValidateOutput之后、mkdir之前才失败SHA gate。Deploy-plan clean/attached post-build reinspection复用完全相同parser与child counts。

Runtime path safety选择明确偏向本slice的source fidelity而非无声修复：New/WriteArtifact/writeManifest/cleanup只在若干时点对path string做symlink preflight，没有dirfd/openat或run-directory handle identity binding；并发换绑可让创建、rename或cleanup解析到validated root外。实现与hooks忠实冻结这些mutation windows，同时给每个runtime selected Cannot Claim vector追加global safety suffix；这只改变证据文案，不改变source-observed filesystem效果。是否在公开版加固必须另开security review/change并显式批准behavior divergence。

Runtime provenance prelude不会在clean worktree中变成empty：它始终以`Shopify remote state was not read back by this local run`开头，再按commit unavailable、dirty、detached的source观察顺序追加条件项；source inspection error先投影40-zero/dirty/detached，因此三项全加。Early body/Finish选该provenance；dry body选Plan initial而Finish仍选provenance；executor只在report vector为empty时fallback provenance。这些vector不自动union，global runtime safety suffix则在每个已选body/Finish vector末尾独立追加并first-occurrence dedupe。

Atomic writer在target absence-Lstat后不做NOREPLACE；tested Unix的rename会覆盖随后出现的regular-file occupant，manifest rename也覆盖旧manifest。Finalizer则按pre manifest/artifact integrity→marshal/write report→post integrity→Finish→final integrity运行，operation error不会短路这些attempt；在某些finalizer failures中report可能不存在或disk manifest仍非terminal，所以machine stdout的trace/intended path不能被表述成已持久化terminal evidence。

同一个`.runtime/deploy/<store>/<run-id>/reports/deploy.json`有三种source-observable body：Plan前early-failure map、dry-run Plan、Plan后workflow execution Report。CLI JSON不是artifact bytes的直接回显，而是把body与runtime trace解到generic maps、trace last-wins覆盖同名key、再按map顺序编码；因此key order与generic number/string escaping都要单独测试。Early failure在runtime中留terminal report但没有JSON stdout；dry success和进入executor后的JSON path输出merged object。所有deploy-family成功exit 0；failure按wrapped/joined error tree中preorder depth-first第一个`ExitCode`实现者决定，positive coded或保留的`*exec.ExitError`可透传，未保留child或typed boundary则1。该process exit合同与report内safe-projected child status分开测试。

ExitCode preservation按具体wrapper冻结而不靠Rust error库默认行为：除source gate/lineage/Theme Check外，generic artifact self-child、D0/conflict前缀之后的sync pull、ambiguous push的confirmed/mismatch/readback-failed三支，以及readback polling timeout/cancel保留的last pull error都必须让fake exit23在top-level仍为23；target-list typed conversion是返回1的control。Safe error projection不得格式化raw child output，但内部source chain仍须保留code；测试必须杀死“为脱敏改成无source category”这种可编译变异。

Source runtime trace还宣告一个把证据复制到另一套active-feature authority的finalizer。该目标系统被本项目的OpenSpec-only基线明确禁止，且当前Rust没有可执行的等价命令；因此本change不输出假`evidence_finalize` action，也不创建第二个spec root。Runtime manifest/report仍是本slice authority，并保留OpenSpec-native evidence finalization Cannot Claim；后续evidence change需单独审计OpenSpec native lifecycle后再实现。这是治理冲突的显式defer，不是假装完整产品。

Cannot Claim由执行阶段收窄而不是清空：push后仍无readback，readback后仍无Publish/rollout/canonical Connector binding；no-content和Theme Check none/post failure增加专项限制。Preview/Editor URL只作为入口字段，不代表浏览器验收。

### 11. External process与teardown

短Git/Shopify命令按family选择CombinedOutput或Output，不能泛化为统一capture：target list/pull用combined，connected readiness/identity用combined，exact remote-ref只解析stdout-only Output且success stderr discarded。Target list/pull明确stdin null、cwd不覆盖、caller-context-only且无内部output cap/timeout；Theme Check text用bounded PTY，而Theme Check JSON用project cwd/null stdin/deploy env/caller-context-only CombinedOutput且无inner timeout/output cap；connected pull/source-ref fetch/push使用2分钟timeout，exact remote-ref reads使用15秒timeout，readback polling使用2分钟默认窗口。Source branch gate fetch、local commit-availability fetch、lineage object/merge与governed blob helpers分别保留各自不同的context/capture/env policy，不能用一个generic runner统一。Source branch gate只受caller context约束且CLI未添加deadline；governed blob甚至使用no-context child。High-level Interrupt/SIGTERM context仅在non-dry Plan成功后注册；pre-Plan target/connected calls与executor ValidateExecution readiness/identity的Background例外不被统一，push前target/identity及step children才使用executor context。所有spawned child必须单一wait/reap。Command builders接收typed args，不接受shell string。跨child argv的rev-list/ls-tree/hash-object/write-tree/native merge/readback OID先应用full-40 hard gate；这是credential边界，canonical identities的调用顺序与结果仍与source一致。Fake executables通过temporary PATH记录argv/cwd/fd与side effects；环境logger严格allowlist为Shopify INFO/IDS、本测试显式synthetic askpass/editor keys及一个自造inheritance sentinel，禁止枚举、dump或落盘其它parent environment。Tests teardown检查direct children和unexpected remote families为0。

本change不会把dev的direct-child descendants/PTY `Cannot Claim`转移为deploy success；各process family独立声明实际证明范围。

## Risks / Trade-offs

- Dry-run source gate包含fetch，故不是offline/filesystem-pure；它没有内部deadline/non-interactive env/output cap，fake/local bare tests只能证明argv/order，不能证明真实network/auth或永久不挂起。
- 新neutral trailer/name/artifact-bot identity会改变artifact commit SHA及与既有foreign history的互认；native merge SHA还依赖正常Git identity/time。这是privacy与no-legacy要求的明确选择，公开前仍需provenance/license review。
- Source Gate JSON/Plan/error及多类Git/Shopify step evidence（含Theme Check version/message/output hashes）会原样或以digest暴露untrusted branch/noncanonical identity、remote URL或unclassified diagnostic child output；本项目为credential硬边界移除这些字段、raw error context及其digest，只保留in-memory exact comparison/parse与closed safe projection，故这些字段不做Go/Rust byte differential。Governed Git object/theme payload hash仍按artifact requirement比较。
- Source的rollout limitation含固定store count；differential只允许把oracle memory中的该单一claim slot替换为exact neutral `all configured store rollouts have not been completed`，不扩大成数字/rollout通配 normalization，也不改变vector order/其它claims。Source phrase与数字不进入tracked fixture或输出。
- Source evidence finalizer绑定非OpenSpec active-feature authority；本change不迁移也不输出不可执行action，OpenSpec-native finalization仍是后续product slice与Cannot Claim。
- Operator-declared Connector branch无法由`shopify theme list`证明；即使readback通过也保留该限制，直到未来有独立authority contract。
- Native pull/merge可能留下conflict index，需要human处理；自动abort会改变source workflow，因此不做。
- Artifact object/local commit-availability fetch及native merge的后置失败可能分别留下unreferenced objects、source object database residue、merge/index state或已移动branch；本change只提供本地检查/恢复建议，不承诺rollback。
- Connected origin与Theme Check executable identity都是离散sample，不绑定后续literal `origin`/`shopify` child；即使sample matched也不能声称actual remote/executable已被CAS绑定。
- JSON byte-exact readback会拒绝Shopify对body的合法reformat；这是冻结contract，不能改成semantic compare来提高通过率。
- Readback source使用follow-symlink `stat`、directory-only rejection、普通read API及忽略deferred cleanup error；special file可能阻塞、dangling symlink按missing且cleanup failure可残留temp tree。本change忠实保留而明确Cannot Claim regular-file/anti-blocking/cleanup guarantee，不以Rust习惯静默改变。
- Theme Check操作者config也用plain follow-symlink ReadFile且无size/context/identity gate，special file可能阻塞；closed Cannot Claim只描述实际证明范围，不把它伪装成regular bounded input。
- Theme Check JSON `null|[]`不要求row coverage、changed classifier忽略mode-only drift、NUL-joined offense key存在validated collision。三项均按source冻结；公开前必须用独立hardening change评估，当前Rust rewrite不得静默“修好”。
- Theme Check snapshot cleanup同样忽略WalkDir/chmod/remove error，candidate/baseline temp tree可残留完整theme/config bytes；本change只声称正常及注入路径确实attempt，不声称cleanup error后的zero residual或secret-erasure durability。
- Runtime writer只canonical serialize当前in-memory manifest，不读取disk manifest或重算先前artifact；后续write/direct Finish可在旧artifact drift后继续，只有显式parity/artifact validators在各自调用点失败。Post-run source consumer只lenient decode known fields，且artifact rehash仍是独立显式步骤，不复验formatting/unknown fields；本重写保留该边界并明确不能声称implicit writer parity或post-run manifest byte parity。
- Shared runtime Load/parity/artifact readers只在plain ReadFile前做symlink/path preflight，没有open/post identity binding；high-level step loader又在ValidateArtifacts后plain reread report而不重验hash。Matching替换可被接受，新report bytes只受后续decoder/semantic gates约束；本change忠实保留并显式Cannot Claim，而不是无声修复。
- Runtime writer/create同样没有directory handle binding；并发ancestor/parent换绑可能把Mkdir/CreateTemp/rename或failure cleanup作用到validated root外。Private implementation只能声明source-faithful tested behavior；public release前必须单独决定是否批准安全加固差异。
- Deploy report reader有pre/open/post inode+metadata gate，而evaluation reader只有pre-Lstat与content hash/canonical gate；后者保留Lstat→Open replacement acceptance window，公开声明不能把它误写成uniform race-free reader。
- PTY、network timeout与remote-ref readback有platform差异；实现只声称tested Unix/direct-child行为，不声称descendant cleanup或host-crash durability。
- Signal context只覆盖Plan后executor的ctx-aware call sites；pre-Plan与明确Background例外不保证graceful cancellation。本change通过injectable context seam验证分层，不执行真实OS signal注入，故actual signal timing仍为Cannot Claim。
- No-content deploy可能产生passed readback但没有本轮内容delta；passed与post-Theme-Check-failed reducer保留no-content Cannot Claim，但source final-CAS failure reducer会丢弃它。是否让所有failure vector统一保留该事实属于独立hardening change，不能在忠实重写中静默修复。

## Migration Plan

无legacy migration。先提交并独立review本change artifacts；随后按tasks逐slice TDD实现。测试只使用neutral fixtures、fake executables与local bare Git repositories。每个remote-capable adapter默认由fake覆盖，开发过程不运行真实Shopify、auth、Git remote或Publish。

全部requirements、fresh gates、source leak count-only scan与reviewer approval完成后才可native sync/archive。Dev change仍因独立ownerless matcher authority gap保持未archive；该缺口不阻止deploy implementation，但两者不能被合并伪装为完整产品。Archive、local commit均不授权push、merge、public repository、LICENSE选择、Package/Release、Shopify Publish或Live。
