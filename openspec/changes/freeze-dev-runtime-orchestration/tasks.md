## 0. OpenSpec 与 composition prerequisite gate

- [x] 0.1 保持proposal同时列出new `dev-runtime-orchestration`与modified `theme-composition`，strict验证native MODIFIED delta完整替换Audit C指定的八个current requirements；current spec在archive前不改。
- [x] 0.2 逐byte加载六个`tests/fixtures/dev_contract` neutral fixtures，确认Plan无`theme_name|slot|lease_path|legacy_slot`，TOML唯一token为`shopify-theme-composer`。
- [x] 0.3 完成11个dev requirements、fatality、two-Prepare与MODIFIED completeness review；本Task不得写production Rust/Python。

## 1. Composition v2 patch、intent 与 immutable plan prerequisite

- [x] 1.1 先写RED Rust tests冻结JSON-only registry/evidence exact fields、`patches` array、nonempty `changes|validationEvidence`、top-level evidence canonical `ops/...|specs/...` path与same-array no-duplicate path/ref、patch scope subset manifest scope、duplicate/unknown/null/trailing rejection、placement/selection/applicability、state precedence与marker规则。
- [x] 1.2 先写RED fake-Git tests冻结4 startup + 3 vendor + 2 payload argv/env/order、SHA-1/256、repo identity与whole-run cancellation；vendor `ls-tree`必须exact requested path、blob、mode `100644|100755`，payload object必须direct blob；实现local read-only resolver/evaluator，不shell、不remote。
- [x] 1.3 先写RED current→replacement regression与two-view/intent tests：保留check JSON stdout-only/status0/common registry/theme/allowed-roots/selection/findings/hash fields与`repository_hygiene` exclusion、three early/control error envelopes、first-build stdout/status0、precommit failure status1/stage/recovery guidance；新增no-intent blocked、selected/unselected applicable review-only、nonapplicable no-target、invalid dominates、current frozen payload、review owner nonwritable、store precedence。
- [x] 1.4 实现MODIFIED composition最小功能：build optional intent、review-only仅store-scoped `.runtime`且non-deliverable；check无flag，normal build replacement不变。
- [x] 1.5 Mutation必须杀死zero-change patch、non-array patches、patch scope越过manifest、top-level evidence arbitrary/duplicate ref、vendor ls-tree wrong path/type/mode、check success缺少current common/output field或新增`repository_hygiene`、build success/failure丢失status/stage/guidance、intent-as-no-op/always-error、intent requires selected、intent bypass invalid、input reread、Git reviewed bytes替代current bytes、review write dist/remote；全部composition gates GREEN后才能进入Task 2的dev consumer。

## 2. CLI、platform 与 exact Plan serialization

- [x] 2.1 先写RED exact flags/default/precedence/repeated-scalar/positional/worktree-conflict tests，包含non-Unix public post-parse、pre-registry/Git/files gate和零副作用。
- [x] 2.2 先对三个Plan JSON及human text fixtures写byte-exact RED：field order/null/omit/map/array/two-space/final-LF/no-partial；禁止四个legacy fields，watch/timing不进Plan。
- [x] 2.3 最小实现typed dev options、platform gate、Plan/hydration schemas及composition report映射；review intent只调用Task 1 API。
- [x] 2.4 Mutants覆盖positional rejection、legacy field reintroduction、field reorder、late platform gate、intent局部伪造；focused/full gates后提交一个独立slice。

## 3. Preserving runtime 与 recovery floor

- [x] 3.1 先写RED managed/equal/different/unmanaged/former-managed/unsafe table、sorted owners、full merged hash、residual dirs与unchanged special bits。
- [x] 3.2 先写RED capability/identity/NOREPLACE/recovery tests：ancestor swap、new occupant、actual moved identity、proof-only inventory、pre-identity lock replacement、rollback-lock retention与committed cleanup warning。
- [x] 3.3 在dev adapter中复用current Rust transaction primitives；不得实现第二个transaction engine或stale deletion。
- [x] 3.4 Mutants必须证明external/replacement overwrite/delete为RED，rollback uncertainty不会cleanup/retry，cleanup warning仍安装success。

## 4. TOML、hydration 与两个独立 Prepare

- [x] 4.1 先用`shopify_theme_new.toml`写RED exact header/key/order/final-LF/new0644/existing-mode/any-table-boundary tests；final symlink必须在0 remote前失败。
- [x] 4.2 先写RED三行dry-run matrix、status0 missing/file/symlink、partial pull status、late wrong-suffix和retained-tree tests。
- [x] 4.3 先写RED mutation：fake pull在preliminary/final之间改source与registry，final evaluation观察later state且只复制initial hydration三fields。
- [x] 4.4 实现straight-line initial plan→independent dry Prepare→pull→Lstat→independent live Prepare；preliminary Plan丢弃，不新增state machine。
- [x] 4.5 Mutants前移suffix、复用preliminary Plan、pull后才reject TOML symlink或吞掉其它TOML table均必须RED。

## 5. Shopify process adapters、metadata 与 permissive parsers

- [x] 5.1 先写RED四family exact argv/cwd/env/stdio/declaration flush/execution-point tests；parent env inherited且INFO/IDS last-wins，0 shell/env-clear/PTY/group。
- [x] 5.2 实现pull inherited wait、list/push captured stdout、dev inherited spawn，保留nonzero bootstrap captured output。
- [x] 5.3 先写Development parser RED：numeric/string ID、exact name/role、duplicate、unknown first-value fields、trailing second value、lookup status-first、bootstrap allocation-first、lookup top-level/row/name/role null-default no-match与matching/bootstrap null-invalid matrix；实现single typed deserialize且不EOF check。
- [x] 5.4 Mutants加入deny_unknown_fields、EOF check、generic nonzero-first、stream merge/env_clear并证明RED。

## 6. Worktree v2 Development lifecycle

- [x] 6.1 用`worktree_v2.json`写RED version/id/context/prefix/Unicode-limit/unknown/trailing/symlink/corrupt contracts；精确断言new/existing atomic replace后均为`0644`、parent requested `0755`、temp rename前chmod/sync/close与pre-rename identity-proven cleanup，并以保留existing `0600` mode mutant证明RED。
- [x] 6.2 写RED state-before-port、second-write、base precedence、256 circular probe、explicit unavailable/exhausted state retention。
- [x] 6.3 实现target declaration→lookup→optional push→append ID→dev与manual exact-id guidance；state保留、zero automatic delete、zero legacy discovery/migration。
- [x] 6.4 Mutants覆盖remote-before-safe-state、unconditional push/delete、legacy fallback与port failure删除state。

## 7. Watch signature、safe capture 与 runtime JSON decisions

- [ ] 7.1 先写RED exact three-root metadata-only signature、same-size/same-mtime与mode-only fidelity、500ms/300ms normalization及within-tick order。
- [ ] 7.2 先写RED RuntimeJSONFile/Change/Decision/Owner/Event schema、exact enums/reasons、decision matrix、generated-header/semantic JSON、general lossy与decision backpressure。
- [ ] 7.3 先写RED initial capability capture-before-ready及after-ready ancestor/leaf race：后者error/skip tick、previous snapshot/owners、child continue。
- [ ] 7.4 先写RED capability source create/write/delete race：ancestor/leaf映射existing blocked/error reason，owner gate只比较byte SHA，zero external/replacement mutation，child continue。
- [ ] 7.5 实现blocked bytes/authority区分、decision-derived working owners、blocked sorted recheck、recoverable retry、cleanup warning install与rollback-uncertain fatal；不得新增reason/state machine。
- [ ] 7.6 Mutants覆盖safe scanner替代metadata signature、ready-before-capture、failed candidate install、source_mode gate、ordinary error fatal化与rollback retry。

## 8. Direct-child supervisor

- [ ] 8.1 先写selected-path RED table：registration after readiness/allocation、no simultaneous priority、parent same-signal、fatal TERM、ordinary nonjoin/direct-only。
- [ ] 8.2 用injectable deadline/signal errors写ESRCH、non-ESRCH、kill-error仍mandatory reap，约5秒后kill+wait；加入一个bounded real child case。
- [ ] 8.3 实现synchronous direct-PID supervisor；禁止process group/session/pre-exec/descendant cleanup。
- [ ] 8.4 Mutants覆盖send-error early return、kill后不wait、group signal、ordinary watcher join、fatal缺TERM与invented priority。

## 9. Hermetic black-box 与 optional differential

- [ ] 9.1 Rust focused/full与Python stdlib black-box逐byte消费tracked fixtures，fake Git/Shopify记录argv/cwd/env/fd/event/file/exit，覆盖全部11 requirements与deliberate divergences。
- [ ] 9.2 Teardown证明所有fake direct children reaped，unexpected Shopify/delete/network/remote actions为0；不安装或读取真实Shopify auth。
- [ ] 9.3 Differential仅接受caller-provided audited executable：unset skip、invalid fail、只normalize TempDir root；不得证明oracle provenance或remote状态。

## 10. Final gap review 与 archive

- [ ] 10.1 Fresh运行fmt、strict Clippy、full Rust/Python、differential/metadata及dependency-license gate，记录pass/fail/skip。
- [ ] 10.2 Fresh运行OpenSpec 1.10 strict、diff-check、count-only leak scan；逐项核对8个MODIFIED composition requirements、11个dev requirements、six fixtures、two-Prepare、fatality/nonfatal continuation。
- [ ] 10.3 明确标记real Shopify/auth/network/PTY/descendants/crash durability/Git remote/deploy/readback/backfill/Connector/Publish/Live为`Cannot Claim`并取得reviewer approval。
- [ ] 10.4 仅在1–10全部完成后native archive并validate all；archive不授权push、merge、Publish或其它remote action。
