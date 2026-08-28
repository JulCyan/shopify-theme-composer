# deploy-target-readback Specification

## Purpose
定义 Shopify Theme Composer 如何请求并解析Shopify theme target、复验role与declared Connector branch，以及如何用最小`theme pull` readback证明exact deploy bytes而不误报Publish或Live。

## Requirements

### Requirement: requested target、neutral expected name 与selector precedence

`RequestedTarget` MUST包含`store,store_label,shopify_store,source_class,expected_name?,target_theme_id?,target_theme_name?,expected_role?,expected_connected_branch?`。Store ID、label与Shopify store保留registry raw decoded value且constructor只在exact empty时拒绝；source class使用Go 1.26.4所带Unicode 15.0.0 tables的`TrimSpace`后验证。Constructor对target ID/name做同一trim，expected role原样保留；expected connected branch复制typed input，只在exact empty时默认deploy branch。高层CLI在调用constructor前已单独trim target branch，并仍必须证明操作者显式提供`--target-connected-branch`，不得用constructor default冒充explicit presence。Direct low-level resolver在任何child前另以TrimSpace拒绝blank Shopify store；selected theme通过processing/dev-Live gate后，也以TrimSpace把blank expected connected branch判为`connector-missing`，因此whitespace-only direct request可达该状态。高层execute因explicit branch gate不可达。本文其余`TrimSpace`、`unicode.IsSpace`、`strings.ToLower`与`unicode.ToUpper`也固定为Unicode 15.0.0 simple one-rune tables；不得直接使用可能处于其它Unicode版本或会做multi-rune case expansion的Rust std行为。

Expected name仅用于没有explicit ID/name的request planning与low-level target resolution；高层dry-run不执行Shopify list，高层execute又要求raw explicit ID或name，因此该fallback不构成另一条隐式execute入口：

- `dev`：`Shopify Theme Composer Development - <store-label>`
- `main`：empty
- `config`：purpose为空时`Shopify Theme Composer Operations - <store-label>`；否则`Shopify Theme Composer Operations - <Title Purpose> - <store-label>`
- `release`：purpose为空时`Shopify Theme Composer Release - <store-label>`；否则`Shopify Theme Composer Release - <Title Purpose> - <store-label>`

`Title Purpose`先按上述TrimSpace，再按hyphen、underscore或Unicode 15.0.0 `IsSpace`拆词；每个rune先做Unicode 15.0.0 simple lowercase，再把首rune做simple uppercase，最后单空格连接。以上字符串是对来源中company-branded display names的必要脱敏替换；不得实现旧名称fallback、dual matcher或migration。

Shopify list path的selector precedence MUST exact为explicit target ID→explicit target name→neutral expected name。比较均为exact string；0 match=`target-missing`，多于1 match=`ambiguous`。`expected_role`不参与list选行，只在唯一theme选中后作为exact role gate；内部branch-bearing pure resolver保留role-only helper seam，但不得把它接成高层execute fallback。

#### Scenario: selector precedence
- **GIVEN** theme列表同时含ID、explicit name、expected name与仅role候选
- **WHEN** requested target含ID
- **THEN** 只按ID匹配；移除ID后依次按explicit name、expected name，不混合低优先级，且仅role候选不能被list path选中

#### Scenario: neutral naming
- **GIVEN** synthetic label与empty/hyphen/underscore purpose
- **WHEN** 构造dev/main/config/release request
- **THEN** expected names逐byte符合本requirement且新project扫描不到source company/brand token

#### Scenario: Unicode 15 normalization boundary
- **GIVEN** Unicode 15.0.0 whitespace与simple-case边界runes及一个与host Rust table可能不同的synthetic matrix
- **WHEN** trim selector、split/title purpose与判断Live role
- **THEN** bytes只由冻结tables决定；直接委托Rust std trim/case或multi-rune case expansion的mutant失败

### Requirement: Shopify theme list process、parser 与resolution statuses

Remote target resolution SHALL使用structured argv exact `shopify theme list --store <shopify-store> --json`。该short-command adapter不覆盖cwd；stdin保持null/unconfigured而不继承caller stdin；stdout/stderr以一次combined capture读取；继承parent environment并last-wins设置`SHOPIFY_CLI_AGENT_INFO=n:shopify-theme-composer|v:<CARGO_PKG_VERSION>|p:none|m:none`与`SHOPIFY_CLI_AGENT_IDS=s:shopify-theme-composer|r:deploy-execution`。它只受caller context约束，不增加内部timeout、output cap或第二次wait。Missing executable、permission或context-before-spawn等start failure产生zero child且zero Wait；任何成功spawn的success/nonzero/cancel path由CombinedOutput exact single Wait/reap direct child。Target list与pull复用同一deploy metadata及process policy；Theme Check也使用该metadata，但cwd、stdin/output、PTY与limit由Theme Check contract单独设置。不得读取认证文件、shell拼接或自动安装CLI。

Blank Shopify store在spawn前返回`error/shopify store is required`。CLI nonzero/start failure返回resolution status=`cli-unavailable`、summary=`shopify theme list failed`并保留safe process category/exit context，不得继续target/push。Combined output只在当前process内用于成功parser；不得把可能含credential的raw output复制到resolution、runtime、stdout/stderr或persisted error。Parser从combined output的first `[`到last `]`提取一个array slice，起点为first `[`、终点为last `]`，支持两侧preamble/epilogue；缺array或该slice JSON invalid返回`error`且不回显payload。Decode必须模拟frozen Go 1.26.4 `encoding/json`对UTF-8/UTF-16 string的replacement语义：raw invalid UTF-8 bytes与unpaired UTF-16 surrogate不报错，逐位置产生U+FFFD。Array element必须object或null；unknown object fields忽略。Known object key先按exact tag `id|name|role|processing`匹配，否则使用frozen Go 1.26.4 Unicode 15.0.0 `bytes.EqualFold`/SimpleFold语义匹配；它不只是ASCII lower，例如`proceſſing`可匹配`processing`。同一known field重复出现时按payload order依次decode，later successfully decoded value通常覆盖earlier value，唯独JSON null对non-pointer string/bool保持Go no-op，而`id:any`被置为null；但name/role/processing任一non-null wrong type都会使whole slice最终decode error，即使同key earlier/later另有合法值，wrong→valid与valid→wrong都失败。不得用case-sensitive、ASCII-only、duplicate-rejecting、ignore-bad-duplicate或strict Serde DTO收窄。Known fields按下列source-faithful宽松矩阵解析：

- `id`接收任意JSON value。String时按Unicode 15.0.0 trim两侧；direct number先按binary64解析，再以Go-compatible `fmt.Sprintf("%.0f", value)`输出（含其rounding/exponent/sign规则）；missing/null exact规范为`<nil>`；bool规范为`true|false`；array规范为`[`+single-space joined Go-default elements+`]`；object规范为`map[`+按string key升序、single-space joined `key:value`+`]`。Composite内部string不加quote、不trim，number使用Go default binary64 formatting，null为`<nil>`并递归同一格式。最终generic form只按Unicode 15.0.0 trim整体两侧；out-of-range number仍是JSON decode error。
- `name`与`role`在missing/null时为empty，string保留decoded value且不trim、不改case；其它JSON type使整个array parse失败。
- `processing`在missing/null时为false，bool原样；其它JSON type使整个array parse失败。Null array element等价于四个field均zero/missing。

Resolution machine object是closed struct，JSON field order exact为`status,binding_matched,summary,error?`。前三项always present；`binding_matched`不得因false被omit，所有unresolved/error branches exact为false，Shopify list resolved也因branch仅由request声明而为false，只有branch-bearing pure resolver成功为true。`error`只允许nonempty JSON string且empty时absent，不能是null、object或额外typed process fields。它只在实际CLI start/nonzero/cancel等process failure（status `cli-unavailable`, summary `shopify theme list failed`）与list envelope/JSON decode failure（status `error`, summary `parse shopify theme list failed`）出现；blank store、target missing、ambiguous、processing、connector/role/binding gate均不调用error constructor，所以即使status为`error`也保持`error` absent。Safe credential divergence只替换这两个error-bearing分支的字符串内容：process error保留closed category、可用positive exit context与修复/重试Shopify CLI的action，decode error保留decode/validation category与修复CLI JSON的action；两者不得含raw/trimmed output或digest。按总提示的人类error-text规则，其逐字文案不要求与source相同，但字段presence/type/order、category/context/action属于合同，不得改成structured object或给其它status补error。

Resolution status enum exact为`resolved|target-missing|connector-missing|role-mismatch|binding-mismatch|cli-unavailable|ambiguous|error`。选中theme仍processing时`error`。Live helper对role做trimmed lowercase并仅把`main|live`视为Live，因此`dev` source遇这两类role为role mismatch；resolved target仍保留原始role bytes。Explicit expected role必须与原始role逐byte相等。

List wrapper与内部branch-bearing pure resolver MUST保留两套不同gate order，不能为了共享Rust helper而统一：

1. Shopify list wrapper：selector match count 0/multiple→selected `processing`→`dev`+Live role→requested expected branch经TrimSpace为blank→调用pure resolver，因而explicit expected-role mismatch在branch blank之后；list的role-only候选不可用于selection；
2. Branch-bearing pure resolver：selector match count 0/multiple（含仅在该seam允许的role-only fallback）→selected theme connected branch经TrimSpace为blank→`dev`+Live role→explicit expected-role mismatch→expected-branch mismatch→resolved。

因此list `dev`+Live+blank branch exact为`role-mismatch`；list nonLive+expected-role-mismatch+blank exact为`connector-missing`；pure `dev`+Live+blank connected branch exact为`connector-missing`。Processing只属于list wrapper。Pure seam用于冻结内部resolver contract，不得接成高层execute的另一入口；Rust可复用数据类型，但不得用一种统一gate序列改写这三组observable results。

Shopify theme list schema只有`id,name,role,processing`，不提供canonical connected branch。因此list resolution只能把requested expected branch写入target并将target/resolution的`binding_matched=false`，summary exact为`target resolved from Shopify theme list; connected branch declared from request`；若low-level request branch为空则`connector-missing`。`binding-mismatch`只属于接受独立branch-bearing theme input的pure resolver enum，在本change的Shopify list path不可达。只有未来独立binding authority才能将true；本change不得把operator declaration改写成true。

Resolved target MUST包含`store,store_label,shopify_store,theme_id,theme_name,expected_name?,role,connected_branch,binding_matched,preview_url?,editor_url?`。Registry的Shopify store authority是完整`*.myshopify.com`domain，URL bytes exact为`https://<shopify-store>?preview_theme_id=<theme-id>`与`https://<shopify-store>/admin/themes/<theme-id>/editor`；不得重复追加domain suffix、插入slash到preview query前或percent-encode ID。

#### Scenario: list envelope与numeric ID
- **GIVEN** fake Shopify combined output含非JSONpreamble、theme array及epilogue，ID分别为string/number
- **WHEN** parse并resolve
- **THEN** 获取canonical decimal ID及exact fields；command argv/cwd/env被fake记录且无shell

#### Scenario: target child fd、cancel与tainted output
- **GIVEN** fake Shopify要求stdin EOF、分别向stdout/stderr写入payload与synthetic credential sentinel，并覆盖success、nonzero与caller cancel
- **WHEN** list adapter运行
- **THEN** stdin不继承、combined parser只消费success payload、每个direct child只wait/reap一次；sentinel在resolution、error、stdout/stderr与runtime tree中count=0

#### Scenario: list field宽松矩阵
- **GIVEN** rows依次含missing/null/string/number/bool/array/object ID、missing/null/raw name/role/processing、unknown fields、exact/case-variant/`proceſſing` duplicate known keys、raw invalid UTF-8/unpaired surrogate，并让name/role/processing分别覆盖wrong→valid与valid→wrong duplicate
- **WHEN** parse
- **THEN** ID、zero/replacement values与duplicate order逐byte符合本requirement、unknown fields不影响；name/role/processing任一wrong type无论另一个duplicate合法与否都使整个slice error，out-of-range number也失败；不能由Rust DTO忽略bad duplicate或自行选择更strict/宽松行为

#### Scenario: processing/ambiguous/missing
- **GIVEN** selected theme processing、多个selector match或零match
- **WHEN** resolve
- **THEN** 分别返回`error|ambiguous|target-missing`、target absent且零connected/push/readback

#### Scenario: Resolution closed JSON shape与error出现条件
- **GIVEN** blank store、CLI start/nonzero/cancel、invalid list payload、missing、ambiguous、processing、connector/role/binding failure、list resolved与pure resolved branches
- **WHEN** Resolution嵌入two-space Plan/report JSON
- **THEN** field order always从`status,binding_matched,summary`开始且false也present；只有CLI/process与parser两类再追加string `error`，其中只含safe category/exit context/action，list resolved仍false、pure resolved true。Omit-false、给processing/gate补error、process/parser漏error、null/object error、extra typed process fields或raw/digest persistence mutants失败

#### Scenario: list wrapper与pure resolver gate order不同
- **GIVEN** list与branch-bearing pure seam分别构造`dev`+Live+blank branch、nonLive+expected-role-mismatch+blank branch，并给每个later gate设置counter；pure seam另覆盖role-only selector
- **WHEN** 两条resolution path运行
- **THEN** list dev+Live+blank=`role-mismatch`、list nonLive role-mismatch+blank=`connector-missing`、pure dev+Live+blank=`connector-missing`；later counters按两条closed sequence为0，role-only只在pure seam可选。Uniform branch-first、uniform role-first、expected-role-before-list-branch或role-only-list mutants失败

#### Scenario: declaration不是binding proof
- **GIVEN** list中theme存在且request声明deploy branch
- **WHEN** resolution成功
- **THEN** target与resolution的`binding_matched=false`，plan/report保留operator-declared Cannot Claim

### Requirement: execute target、Live safety gate 与push前重验证

Execute MUST要求resolution status=`resolved`且target存在；requested branch与target中回填的declared branch均exact等于deploy branch。Target ID/name、原始role与declared branch在plan中冻结。Push紧前再次执行同一theme list resolution并按source exact比较ID、原始role与回填branch；由于list没有branch，第三项只重验request/plan local declaration一致性，不能观察remote Connector branch drift。Theme name虽然保留为evidence，但source revalidation不比较name，因此rename本身不阻断push；不得在重写中悄悄增加该gate。

Role按trimmed lowercase `main|live`视为Live。`dev` source不得target Live。Live execute必须同时满足：explicit `--target-theme-id` exact等于resolved ID、`--confirm-live` exact等于同一ID、Theme Check mode exact `pre`；mode未显式提供时自动设pre，显式none/post拒绝。非Live出现`--confirm-live`拒绝。

即使Live target通过readback，本产品也不调用`shopify theme publish`；`publish_invoked=false`且Live仍为Cannot Claim。Preview/Editor URL是验收入口信息，不构成页面正确性或Publish证据。

#### Scenario: Live exact confirmation
- **GIVEN** resolved role main/live
- **WHEN** 缺explicit ID、confirm值不等或mode为none/post
- **THEN** 在push前按顺序拒绝；fake记录零Git push/Shopify pull/publish

#### Scenario: target drift before push
- **GIVEN** plan冻结target，但fake list在push前返回不同ID或raw role，或local requested/target declared branch不再等于plan deploy branch
- **WHEN** revalidation运行
- **THEN** push step failed、后续skipped、remote write count为0

#### Scenario: no Publish path
- **GIVEN** 任意source class与target role
- **WHEN** plan或execute完成
- **THEN** process log中不存在`theme publish`，machine report始终`publish_invoked=false`

### Requirement: minimal Shopify pull readback 与path safety

Readback MUST 至少有store、theme ID与一个lineage-frozen path。Low-level store与theme ID gate只用frozen Go 1.26.4 Unicode 15.0.0 `strings.TrimSpace`判断是否blank：empty或whitespace-only在zero temp/child时失败；一旦trim result nonempty，原始scalar不被规范化，含前后Unicode whitespace的raw store/theme ID必须原样进入child argv。Low-level call的其余exact validation/副作用顺序是：按store→theme ID→paths nonempty→dist/frozen authority互斥检查；clone raw `expected_files`；再按payload order对`expected_missing_paths`执行冻结Unicode 15.0.0 TrimSpace、host `filepath.Clean`/slash normalization、duplicate与present-conflict gate；完成这些pre-temp gates后才`MkdirTemp`并注册deferred cleanup；最后才按payload order清理requested paths并构造child。Frozen authority按option presence而不是map是否为空判断：`expected_files=None`与`Some(empty map)`不同；后者与dist同传仍在pre-temp authority互斥处失败，单独传入则会启动pull，并在requested present path查不到expected bytes时post-child失败。因此invalid expected-missing在zero temp root时失败，而valid expected authority搭配invalid requested path则必须先创建一个temp root、在requested clean处失败并attempt cleanup，两者均zero Shopify child。

每个requested path清理后只拒绝empty、dot、absolute与parent traversal。来源低层seam不预先拒绝NUL，也不在clean后去重：NUL会在temp root已创建后到达process start并以safe start category失败；重复path按输入顺序产生重复`--only`。Present path会重复比较并重复加入`verified_paths`；expected-missing path第一次验证后从pending map删除，后续同path occurrence按present path处理并因此对仍missing的文件失败。Lineage writer正常输出是canonical sorted unique set，但post-run consumer不重算union并会信任report+manifest registration共变后的nonempty payload-order paths，故duplicate不只是direct low-level seam，也是co-mutated lineage consumer的可观察surface。`expected_missing_paths`在clean后拒绝重复，并拒绝cleaned key与raw `expected_files` map key exact相同；`expected_files`自身只clone raw keys而不clean/validate，present lookup使用canonical requested path exact取值，找不到时在pull后返回frozen content missing。一次attempt必须把全部requested paths放入同一个structured command：

`shopify theme pull --store <shopify-store> --theme <theme-id> --only <path-1> ... --only <path-n> --path <fresh-temp-root> --force`

Successful child返回后，verifier按requested payload order完成逐项filesystem/content/deletion检查；全部requested traversal结束后才检查仍pending的`expected_missing_paths`。Pending nonempty时必须把此前已经通过安全gate的canonical keys按byte-lexicographic排序，返回post-child validation failure且不产生verified `Result`；不得在child前预拒绝，也不得把raw未验证key写入error/evidence。这个completeness gate只适用于expected-missing：raw `expected_files`中额外、未被requested paths引用的key没有leftover gate并被忽略。Exact requested set是通过control，不能把两类authority统一为都检查或都忽略。

每attempt使用fresh isolated temp root；root创建后立即注册deferred best-effort recursive cleanup，然后才清理requested paths并可能启动child。Requested validation failure、success、process start/nonzero/cancel均会attempt cleanup，但cleanup error被source忽略，不能改变operation pass/fail，也不能声称失败时一定无残留。只要temp root已创建，execution Cannot Claim MUST保留`readback temporary-directory cleanup outcome is not observable`这一中性限制。CLI start/nonzero/cancel failure只返回safe process category、可用的exit context与requested path列表；captured output只在当前process内视为tainted bytes，不得进入error、Result、runtime、stdout或stderr。不得pull未在lineage readback set内的整套theme。

Remote expected authority在execute时 MUST来自governed deploy commit，而非mutable dist：每个present path读取exact regular Git blob bytes与mode；missing path必须在frozen remote/deploy/lineage/artifact boundary任一ref曾存在，才能作为governed deletion验证。Dry/local unit seam可以显式使用frozen artifact bytes，但不得同时传dist root与frozen map。

“Expected bytes不来自dist”不等于可以删除source的dist stability observations。High-level readback exact prefix为：进入step前的artifact consumer `ValidateReport`，其内部fresh完整inspect dist（scan 1）→`RunStep`中的`freezeReadbackExpectedFiles`再次`ValidateReport`并fresh完整inspect dist（scan 2）→随后直接再做一次fresh `InspectThemeTreeContained`并与artifact root hash比较（scan 3）→remote binding validation→按governed commit冻结present/deletion authority→batched pull。三次scan不能缓存、合并、去重或重排。Dist在scan 1后漂移必须由scan 2以empty readback domain evidence/Shopify pull0失败；scan 2后漂移必须由scan 3同样失败；scan 3完成后、Git authority freeze前再漂移不影响本次expected bytes或call flow，control继续使用commit bytes。这个late window是source事实，不得“加固”为第四次scan，也不得把scan 3的dist bytes误作remote comparator authority。

Governed blob读取的Git child/order属于合同。每个canonical present path按Plan order运行`git -C <connected-root> ls-tree -z <deploy-commit> -- <path>`；它使用无context `Cmd.Output()`、structured argv、no cwd/env override、null stdin、无timeout/WaitDelay、single wait。Empty stdout表示missing；nonempty只TrimSuffix一个NUL，再Cut首个TAB；metadata按frozen Unicode 15 Fields必须exact三项，returned path逐byte等于requested path、type exact`blob`、mode exact`100644|100755`。随后运行同policy的`git -C <connected-root> cat-file blob <oid>`并把stdout exact bytes作为authority。Multiple records、extra NUL、wrong path/type/mode或任一earlier child error立即失败；不得改用Git library、context helper或只看final filesystem。

Deletion evidence refs按exact顺序构造：`readback_base`（empty才fallback deploy ref）→lineage first parent→lineage commit→optional artifact parent→artifact commit。先以caller-context parent query要求lineage exact two parents、artifact最多一parent；随后按first occurrence dedupe refs，并逐ref运行上述无context blob query，first exists立即short-circuit true，earlier query error优先，全部missing才false。不得改查最终commit/diff或重排并行查询。由于blob query无executor context/timeout，它可能不响应deploy cancellation或永久挂起；每次进入该boundary必须保留`governed readback Git blob lookup has no internal timeout or cancellation context` Cannot Claim，不得无声加timeout。Default Theme Check config读取复用同一no-context blob helper时也继承该限制。

Pulled filesystem检查忠实保留source的host semantics：present/missing都使用会follow symlink的`stat`；present只拒绝directory，有expected/dist authority时再以普通file read API读取，因此指向non-directory target的symlink以及可读的non-directory special file可进入byte comparator；没有content authority的direct seam只证明non-directory existence。Expected missing遇dangling symlink时按missing处理。这里不新增Rust式`lstat`/regular-file gate，也不声称防止受信Shopify child在fresh temp root中制造special file导致的filesystem阻塞；`stat`与后续plain `ReadFile`之间也没有inode/metadata binding，target在窗口中替换时由实际read结果决定。该限制必须进入Cannot Claim与platform tests。

Present comparator的exact first-error/read order不能被uniform helper重排：每项先`stat(pulled)`并做directory-only gate；frozen-map authority随后先要求canonical key存在，再plain `ReadFile(pulled)`，JSON才按expected source parse→pulled source parse→byte compare；因此pulled missing/unreadable优先于invalid expected JSON。Dist seam在同一pulled `stat`后先plain `ReadFile(dist)`→plain `ReadFile(pulled)`→dist/expected source parse→pulled source parse→byte compare；因此unreadable dist使pulled read count=0，而dist readable但pulled unreadable又优先于invalid dist JSON。Direct no-content-authority seam在successful `stat`后不读file。Non-JSON逐byte比较。是否属于JSON先用host `filepath.Ext`取extension，再按frozen Go 1.26.4 Unicode 15.0.0 `strings.EqualFold`与`.json`比较；`.json|.JSON|.Json|.jſon`均进入下列exact grammar，不能用ASCII-only lowercase代替：

- 输入本身按frozen Go 1.26.4 `encoding/json.Valid` byte scanner为valid时原bytes完整保留，包括前后whitespace；这里不decode成value，故duplicate object keys、JSON string中的raw invalid UTF-8 bytes及unpaired UTF-16 surrogate escape按该scanner的lenient语义可被接受并继续保留原bytes，不能用`serde_json::Value`默认收窄；
- 否则先忽略开头的space/tab/CR/LF，要求首个block comment从`/*`开始并在首个`*/`前同时包含exact `------------------------------------------------------------`与`IMPORTANT: The contents of this file are auto-generated.` byte markers；
- 移除该comment后再移除紧随的space/tab/CR/LF，剩余body必须通过同一Go `json.Valid` byte scanner，并原样保留；
- 任一marker缺失、comment未闭合、body invalid或arbitrary leading comment均失败。

取得的expected与pulled source bytes必须逐byte相等；不得semantic normalize、重排key、改变whitespace或number lexeme。Expected missing path必须确实不存在。

#### Scenario: one batched pull
- **GIVEN** 多个sorted readback paths
- **WHEN** 一个attempt运行
- **THEN** fake Shopify只收到一次pull及对应顺序的repeated `--only`，没有full theme pull

#### Scenario: readback三次dist stability scan与late window
- **GIVEN** injectable filesystem seam分别在scan1→2、scan2→3、scan3→governed Git freeze之间改变dist，并有全程stable control
- **WHEN** high-level readback step运行并记录scan、Git authority与Shopify calls
- **THEN** 前两种漂移分别在scan2/scan3失败，readback domain evidence empty且Git authority/pull0；第三种与stable control按exact prefix继续，expected present bytes仍来自deploy commit。Omit/dedupe/cache/reorder scan、scan3后新增scan或改用dist bytes的mutants失败

#### Scenario: expected authority presence与post-child completeness非对称
- **GIVEN** canonical `paths=[b]`与valid pulled `b`，分别搭配`expected_missing=[a]`、含valid `b`及extra raw key `c`的`expected_files`、`expected_files=None`、`Some(empty map)`，并以requested/expected exact set作control
- **WHEN** low-level attempt运行并记录temp、child、per-path验证、cleanup与Result
- **THEN** extra missing分支exact为temp1/pull1、先验证`b`、再以sorted safe pending `[a]`失败、cleanup1且verified Result absent；extra present-map key `c`被忽略并按requested `b`通过；`None`的no-content-authority seam按存在性通过，而`Some(empty map)`无dist时pull后因`b` authority missing失败、与dist同传时pre-temp失败。Skip-leftover、pre-child reject、unsorted/raw pending、uniform completeness、uniform ignore及用`is_empty`合并None/Some mutants均失败

#### Scenario: expected/requested validation跨temp-root的exact顺序
- **GIVEN** 分别构造invalid expected-missing、valid expected+invalid requested traversal、valid expected+requested NUL
- **WHEN** low-level readback call运行
- **THEN** invalid expected-missing为temp-create 0/Shopify 0；invalid requested为temp-create 1、cleanup attempt 1/Shopify 0；NUL为temp-create 1后进入exact一次process-start attempt并安全失败，随后cleanup attempt 1。把requested gate前移到`MkdirTemp`之前或把expected-missing gate延后的mutant失败

#### Scenario: pull scalar只判blank且raw argv保留
- **GIVEN** store/theme ID分别为empty、Unicode whitespace-only，以及含前后Unicode whitespace但中间nonblank的raw scalar
- **WHEN** direct low-level pull运行
- **THEN** 前两类均temp0/child0；nonblank类通过gate且fake child在`--store|--theme`后逐byte收到原始scalar。Exact-empty-only pull gate、ASCII-only trim或trim-before-argv mutants失败

#### Scenario: low-level duplicate、NUL与host filesystem semantics
- **GIVEN** direct readback seam含clean后重复path、NUL path、symlink、dangling symlink及可读non-directory special file
- **WHEN** 分别构造pull与验证结果
- **THEN** 重复项保留原顺序；present重复验证并重复输出，missing重复在第二项失败；NUL不在path validator前移拒绝而在process start安全失败；`stat` follow、directory-only rejection、dangling missing与conditional read API行为符合本requirement

#### Scenario: co-mutated lineage present/missing duplicate失败点
- **GIVEN** writer canonical sorted-unique control，以及report+manifest registration共变后的payload-order duplicate present path与duplicate governed-missing path
- **WHEN** high-level freeze将trusted `readback_paths`传入low-level verifier
- **THEN** present duplicate在共同prefix后只对第一项执行exact一组`ls-tree`+`cat-file`，第二项在其Git query前因`expected_files` duplicate失败，temp/Shopify均0；missing duplicate对两个occurrence各执行一次deploy-missing `ls-tree`与完整deletion-evidence sequence，然后由low-level expected-missing duplicate pre-temp gate失败，temp/Shopify均0。Consumer dedupe、writer-invariant强制或第二missing occurrence短路mutant失败

#### Scenario: pull output credential sentinel不泄漏
- **GIVEN** fake pull在stdout/stderr写入synthetic credential sentinel后nonzero或被cancel
- **WHEN** readback attempt失败并进入polling/report
- **THEN** error仅保留safe category/exit/path/attempt事实，sentinel在Result、last error、runtime、stdout与stderr中count=0

#### Scenario: cleanup是best-effort且错误被忽略
- **GIVEN** fresh temp root并分别注入successful removal与cleanup error
- **WHEN** readback success、nonzero或cancel返回
- **THEN** 每路都attempt cleanup；正常remove后fake root状态为absent，injected cleanup error后fake root仍为present且不改变原success/nonzero/cancel result，report保留cleanup outcome Cannot Claim而不声称guaranteed。把ignored error建模为zero residual或让cleanup error覆盖原operation result的mutant失败

#### Scenario: Shopify JSON header only
- **GIVEN** expected Shopify JSON与pulled bytes分别为exact body、verified Shopify generated header+exact body、reordered body、arbitrary comment或invalid body
- **WHEN** compare
- **THEN** 前两者pass，后三者fail；non-JSON始终byte exact

#### Scenario: comparator authority read/parse precedence与Stat→ReadFile窗口
- **GIVEN** frozen-map组合invalid expected JSON+missing/unreadable pulled；dist组合unreadable dist+unreadable pulled、readable invalid dist+unreadable pulled；另在successful pulled Stat后替换inode/ancestor/target
- **WHEN** comparator运行并记录每个Stat/ReadFile/SourceBytes call
- **THEN** frozen-map exact为pulled Stat→pulled read→expected parse→pulled parse；第一组合返回pulled read error且parse均0。Dist exact为pulled Stat→dist read→pulled read→dist parse→pulled parse；unreadable dist时pulled read/parse均0，readable invalid dist+unreadable pulled时pulled read error先于dist parse。Stat后matching replacement按最终read bytes继续，unreadable replacement按read error失败；parse-expected-first、dist中pulled-first、Stat/read identity binding或uniform helper mutant失败

#### Scenario: Go json.Valid byte compatibility
- **GIVEN** strict/header body分别含duplicate keys、JSON string raw invalid UTF-8、unpaired surrogate、multiple documents、trailing garbage，并让expected/pulled weird bytes相同或只差一个byte
- **WHEN** SourceBytes-compatible validator与byte comparator运行
- **THEN** 前三类按Go 1.26.4 `json.Valid`接受并原样保留，multiple/trailing拒绝；相同weird bytes pass而任一byte drift fail，Serde value parser mutant失败

#### Scenario: Unicode EqualFold readback extension
- **GIVEN** expected/pulled paths依次使用`.json|.JSON|.Json|.jſon`与nonfold-equivalent extension，并让body只在JSON grammar下产生差异
- **WHEN** comparator分类
- **THEN** 四个EqualFold variants走Shopify JSON source-byte规则，control逐byte比较；ASCII-only/lowercase-only classifier mutant失败

#### Scenario: governed deletion
- **GIVEN** deploy commit缺path
- **WHEN** path在任一frozen boundary曾存在或从未存在
- **THEN** 前者允许声明expected missing并验证absence；后者在pull前拒绝缺少deletion evidence

#### Scenario: governed blob exact Git boundary与short-circuit
- **GIVEN** present/deleted paths的ls-tree output覆盖empty、one-NUL regular blob、multiple/wrong path/type/mode，且deletion refs分别在first/middle/never存在或earlier query error
- **WHEN** fake Git记录parent、ls-tree与cat-file calls
- **THEN** exact no-context argv/parser/order成立，first exists停止后续refs、earlier error优先；Git-library/context-bound/reordered/parallel mutants失败，report保留unbounded lookup Cannot Claim

### Requirement: polling、final remote CAS 与readback Result

Connector同步具有延迟。Shell adapter getter只在injected interval/timeout各自`>0`时采用该值；0或negative都分别回退default 5秒/2分钟。Direct polling helper seam另有不同normalization：negative interval变0，zero保持0；timeout `<=0`回退2分钟。Helper用该timeout派生context后不做preflight cancellation check，也不在首轮前sleep：立即递增attempt并调用一次pull，即使parent context进入helper前已经cancelled。First success直接返回且不创建timer；每次failure保存last error，随后才创建当前interval timer并在timer/context之间select。Context timeout/cancel只有在一次attempt失败后被观察，返回当前attempt count并wrap该last error；timer fire才进入下一attempt。不得把一次pull mismatch立即视为最终远程失败、sleep-before-first、让cancel产生zero attempt、丢弃last error、把helper interval zero改回default或无限重试。

Readback content通过后，remote-write deploy MUST再次查询exact remote deploy branch SHA。该call exact使用executor context进入15秒stdout-only remote-ref helper，并运行`git -C <connected-root> ls-remote --refs origin refs/heads/<deploy-branch>`；它不得使用source root、adapter/project root或最近一次Git child的root。Evidence builder在查询前已创建required present `final_remote_sha=""`与pending CAS：查询unavailable时保留empty SHA key并改为`final_remote_cas_status="failed"`；查询成功但mismatch时保留observed canonical SHA并标failed；exact match时保留governed canonical SHA并标passed。后续artifact identity/reachability gate失败不得回删或降级这些已观察字段，因此artifact identity missing分支仍为present governed SHA与CAS passed、但readback step/overall仍失败或incomplete。只有exact match且后续gates全部通过才把step标passed。该CAS确保bytes readback窗口与当前remote ref绑定，但不证明Connector branch authority来自Shopify。

Passed `Result` MUST包含`status=passed,theme_id,theme_name,role,connected_branch,preview_url,editor_url,verified_paths`，且verified paths非empty、target ID/name及URLs按exact empty string判断为nonempty。这里不调用TrimSpace：direct `ResultFromTarget` seam中的whitespace-only theme ID、theme name、Preview URL或Editor URL会通过并原样进入Result；这与low-level pull的TrimSpace-only blank gate不同，不能共享uniform scalar validator。Step evidence还包含artifact root hash、expected source (`governed_deploy_commit`)、expected deploy commit、expected missing paths、attempts、poll interval/timeout、final remote SHA/CAS status及artifact commit reachability。`expected_missing_paths`是required present key但有source三态：remote-write freeze先构造non-nil empty list，无deletion时JSON exact为`[]`，有deletion时按lineage payload order为array；local/non-remote freeze返回nil slice，machine JSON exact为`null`而不是omit或`[]`。Remote-write success的`final_remote_cas_status="passed"`、`final_remote_sha=<governed-sha>`与`artifact_commit`都present；local/non-remote seam则`final_remote_cas_status="not_applicable"`、`final_remote_sha=""`仍为required present key，只omit `artifact_commit`。`readback_poll_interval`与`readback_poll_timeout`必须是adapter effective positive/default values经frozen Go 1.26.4 `time.Duration.String()`得到的JSON strings，不是integer milliseconds或Rust debug/display。Default lexemes exact为`"5s"`与`"2m0s"`；positive duration格式矩阵至少冻结`1ns→"1ns"`、`1µs→"1µs"`、`1500ns→"1.5µs"`、`1ms→"1ms"`、`1500µs→"1.5ms"`、`1s→"1s"`、`1500ms→"1.5s"`、`1m→"1m0s"`、`90s→"1m30s"`、`1h→"1h0m0s"`。Leading zero units省略、fraction trailing zeros省略，microsecond使用U+00B5 micro sign；evidence不写direct-helper negative/zero pre-normalized inputs。

#### Scenario: eventual Connector convergence
- **GIVEN** fake pull前两次bytes mismatch、第三次exact且remote SHA稳定
- **WHEN** polling执行
- **THEN** attempts=3、result passed、verified paths与final CAS evidence完整

#### Scenario: high-level暂态mismatch不提前停止交付
- **GIVEN** 完整non-Live deploy的第一次scoped pull返回mismatch bytes，第二次在另一个fresh temp root返回exact bytes，remote SHA始终等于governed deploy commit
- **WHEN** 通过Go oracle与Rust CLI执行同一fake workflow
- **THEN** 两边都执行exact两次pull且清理两个不同temp root，最终report/manifest为`passed/readback_verified`，readback evidence exact记录`attempts=2,poll_interval="5s",poll_timeout="2m0s",final_remote_cas_status="passed"`；第一次mismatch不得把step标failed、不得停止第二次attempt或降级最终evidence

#### Scenario: polling normalization与cancel timing
- **GIVEN** adapter injected interval/timeout分别为negative、zero、positive，并直接调用helper覆盖negative/zero interval、nonpositive timeout、already-cancelled context、first success与post-failure cancel
- **WHEN** fake clock/timer与runner记录attempt/timer顺序
- **THEN** adapter仅positive生效，helper negative interval归零而zero不变、nonpositive timeout归2分钟；首轮不sleep且cancelled也attempt1，first success无timer，failure后的cancel返回当前count并wrap last error

#### Scenario: readback duration evidence lexeme
- **GIVEN** adapter effective interval/timeout分别为defaults及nanosecond、microsecond、millisecond、fractional-second、minute与hour positive durations
- **WHEN** readback step构造machine evidence并编码JSON
- **THEN** 两字段为本requirement exact Go duration strings，包含default `"5s"|"2m0s"`与U+00B5/fraction/compound unit矩阵；integer-ms、Rust `Debug`/Display、`us`替代`µs`或把`1m0s`缩成`1m`的mutants失败

#### Scenario: content pass但remote moved
- **GIVEN** pull bytes exact，source/connected roots返回不同SHA，且connected-root final remote SHA分别不同或lookup失败
- **WHEN** finalize readback
- **THEN** exact查询connected root并保留content readback事实但overall incomplete，不能声称Connector delivery fully verified；source/adapter/project root替代或按最近child推导root的mutants失败

#### Scenario: high-level final CAS mismatch或child failure保留readback事实
- **GIVEN** 完整non-Live deploy已完成governed push与一次exact scoped pull，fake connected remote只在readback后的最后一次exact-ref查询分别返回另一个canonical SHA或以positive exit 29失败并输出synthetic credential sentinel
- **WHEN** 通过Go oracle与Rust CLI执行同一workflow并finalize report/manifest
- **THEN** 两边都保留passed top-level Readback与full safe readback evidence；mismatch时`final_remote_sha`为observed SHA且top-level 1，child failure时SHA为空、Rust只投影`exit_status=29/process_category=nonzero`并top-level 29；两支CAS=`failed`、`artifact_commit` absent、readback step=`failed`、overall=`incomplete`、deployment=`readback_verified`且manifest failed。Closed Cannot Claim从final-CAS-incomplete base开始并只追加已实际发生的runtime/origin/readback limitations；synthetic child output在Rust report/runtime/stdout/stderr中count0。不得降级成`pushed`、抹掉passed readback、丢失positive exit、伪造artifact reachability或把overall标为passed

#### Scenario: final remote SHA三支保留required key
- **GIVEN** content passed后分别发生remote lookup unavailable、observed canonical SHA mismatch，以及remote exact match后artifact identity missing
- **WHEN** 构造failed readback Step evidence并编码JSON
- **THEN** lookup unavailable exact保留present `final_remote_sha=""`与CAS failed；mismatch保留actual canonical SHA与CAS failed；artifact-missing保留governed canonical SHA与CAS passed。三支均不得误标step passed，omit-empty/Option、用expected SHA填充unavailable、mismatch丢observed值或late failure回滚CAS的mutants失败

#### Scenario: local readback evidence保留empty final SHA key
- **GIVEN** `remote_write=false`且content comparison与Result construction通过
- **WHEN** 构造readback Step evidence并编码JSON
- **THEN** exact含`final_remote_cas_status="not_applicable"`、present `final_remote_sha=""`、present `expected_missing_paths=null`，`artifact_commit` absent；Option/omitempty/drop-empty final SHA、把nil统一成empty array或伪造artifact identity mutants失败

#### Scenario: remote expected-missing empty与nonempty JSON shape
- **GIVEN** remote-write governed paths分别全部present与含按payload order出现的deletions，并以local seam作control
- **WHEN** freeze并编码readback Step evidence byte fixture
- **THEN** remote无deletion exact为present `expected_missing_paths=[]`，有deletion为payload-order JSON array，local exact为present null。Omit-key、uniform empty-array、uniform null、Option自动省略或排序deletion list mutants失败

#### Scenario: verified paths required
- **GIVEN** target resolved但readback paths empty或全部未被验证
- **WHEN** 构造Result
- **THEN** 返回error，不生成passed Result、Preview/Editor验收claim或full deploy success

#### Scenario: Result scalar使用exact-empty gate
- **GIVEN** verified paths nonempty，target ID/name/Preview/Editor各自覆盖exact empty与whitespace-only scalar
- **WHEN** direct `ResultFromTarget` seam运行
- **THEN** 任一exact empty失败；whitespace-only control通过并原样投影。Uniform TrimSpace validator、pull-style blank gate或静默normalize Result scalar的mutants失败

### Requirement: readback evidence与claim隔离

Target resolution、declared binding、Git push、file readback、Preview/Editor、Theme Check、Publish、Live SHALL是独立machine evidence。Resolution成功只证明theme identity；binding false只证明operator declaration；push CAS只证明Git ref；file readback只证明列出的paths；URL生成只提供入口。

任何target/list/pull/CAS failure MUST保留已冻结的lower-layer evidence并相应设置`Cannot Claim`，不得删除已经发生的push事实，也不得把partial readback升级为passed。没有Publish invocation永远不能声称Live；本change不执行browser Preview/Editor内容验证。

#### Scenario: target-only evidence
- **GIVEN** target resolved但尚未push/readback
- **WHEN** report输出
- **THEN** 可记录theme identity/role/URLs，但Connector/readback/Preview correctness/Publish/Live均为Cannot Claim

#### Scenario: push then readback failure
- **GIVEN** exact Git push已确认但pull持续失败
- **WHEN** timeout
- **THEN** deployment status保留pushed、overall incomplete，cannot-claim明确readback未完成而非误报push未发生

#### Scenario: readback is not Live
- **GIVEN** role main且file readback/CAS passed
- **WHEN** report finalized
- **THEN** `readback_verified`成立，`publish_invoked=false`，Live仍为Cannot Claim
