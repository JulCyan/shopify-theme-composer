## 1. Dev CLI 与 Plan schema

- [ ] 1.1 依据 baseline `6fae358a6dcecb51dbc77ae775e2bf3fa665b850` 的 `cmd/shopify-theme/main.go:1625-1866`、`internal/devworkflow/devworkflow.go:59-214` 和对应 `main_test.go:1612-1943`，先在 Rust unit/integration tests 冻结 `dev` flags、missing store、JSON/review-intent dry-run guards、live-reload enum、runtime type gate、early error 零副作用及 two-space/newline/omit-empty Plan JSON；运行 focused Cargo tests并确认因 dev API/behavior 尚不存在而 RED。
- [ ] 1.2 在 `src/cli.rs` 与新的 `src/dev/` 内最小实现 typed options、Plan/hydration/watch schema、flag error mapping 和 registry/runtime resolution；保持 registry → runtime → governance 的顺序，运行 1.1 focused tests GREEN，且不连接 Shopify、不创建 future-slice stub。
- [ ] 1.3 加入 failure-order mutation checks，分别临时前移 theme scan、放宽 JSON/review-intent guard、接受非法 live-reload，并证明 contracts RED后恢复；fresh运行 `cargo fmt --all --check`、strict Clippy、focused/full Cargo tests、active OpenSpec strict validation 与 `git diff --check`，经 scoped spec/code review通过后创建 `feat(dev): 冻结开发命令合同`。

## 2. Preserving runtime、dry-run matrix 与 TOML

- [ ] 2.1 依据 `internal/devworkflow/devworkflow.go:217-445,710-815,1141-1165`、`internal/overlay/materialize.go:622-644` 与 audit 的三行 matrix，先在 `tests/dev_runtime_contract.rs` 写 RED：missing normal dry-run不建runtime但写TOML、existing dry-run更新managed且保留unmanaged、unique dry-run写TOML/context、所有row零Shopify，以及 live wrong-suffix精确执行`preflight/TOML → pull → retained tree → reject → zero dev`。
- [ ] 2.2 在 `src/dev/runtime.rs` 实现只替换 sorted owner paths 的 preserving materializer/last-good snapshot，在 `src/dev/theme_toml.rs` 以 `toml_edit::DocumentMut` 实现 project-root scoped upsert与同目录temporary+rename；让missing-runtime inspect-only与live post-pull Prepare复用同一immutable plan而不调用build replacement materializer。
- [ ] 2.3 运行 2.1 focused tests GREEN，并用三个临时mutant证明合同能杀死“删除unmanaged files”“把suffix gate移到pull前”“全局dry-run直接return”；恢复后fresh运行fmt、strict Clippy、focused/full Cargo tests、OpenSpec strict与diff-check，经 scoped review通过后创建 `feat(dev): 实现保留式运行时准备`。

## 3. Shopify process adapters、metadata 与 permissive parsers

- [ ] 3.1 依据 `cmd/shopify-theme/main.go:1868-2024`、`internal/devworkflow/devworkflow.go:217-445` 与 `main_test.go:2108-2490`，先写RED contracts覆盖pull/dev/list/push exact argv、project-root cwd、inherit/capture stdio、parent env inheritance、同名metadata last-wins、crate version、hydration/hot-reload IDs，以及 declaration-before-child output与missing executable execution point。
- [ ] 3.2 在 `src/external/shopify.rs` 以`std::process::Command`实现pull的inherited wait、list/push的stdout capture+stdin/stderr inherit、dev的inherited spawn；逐项argv且禁止shell，精确设置脱敏 `SHOPIFY_CLI_AGENT_INFO/IDS`，不清空其它parent env、不分配PTY。
- [ ] 3.3 先写Development parser RED matrix：numeric/string decimal ID、exact name/role、duplicate lookup、unknown fields、trailing second JSON value、lookup non-zero rejection、bootstrap valid allocation即使non-zero仍接受；再在 `src/dev/development.rs` 以单次 `serde_json::Deserializer` decode且不调用`end()`最小实现，使matrix GREEN。
- [ ] 3.4 用临时mutant分别加入`deny_unknown_fields`/EOF check、把bootstrap non-zero提前return、合并stdout/stderr或清空environment，证明focused contracts RED；恢复后fresh运行fmt、strict Clippy、focused/full Cargo tests、OpenSpec strict与diff-check，经 scoped review通过后创建 `feat(external): 编排 Shopify 开发进程`。

## 4. Unique worktree Development lifecycle

- [ ] 4.1 依据 `internal/devworkflow/devworkflow.go:884-1090` 与 `cmd/shopify-theme/main.go:2026-2048`、`main_test.go:2108-2490`，先写RED tests覆盖`.runtime/shopify/worktree-dev.json` context/port create/reuse、unique TOML environment、target declaration先于list、exact lookup→optional push→dev顺序、allocation ID追加到dev argv末尾、manual cleanup text、bootstrap failure state retention与零delete。
- [ ] 4.2 在 `src/dev/worktree.rs` 实现audited context/port state解析与同目录temporary+rename，在orchestrator接入exact allocation flow和manual list/delete guidance；停止、失败与normal exit均只保留state并输出指导，不执行任何theme delete。
- [ ] 4.3 用临时mutant分别让push无条件执行、让target declaration晚于list、自动delete或在bootstrap failure删除state，证明focused tests RED；恢复后fresh运行fmt、strict Clippy、focused/full Cargo tests、OpenSpec strict与diff-check，经 scoped review通过后创建 `feat(dev): 管理工作树开发上下文`。

## 5. Watch readiness、debounce 与 runtime JSON convergence

- [ ] 5.1 依据 `internal/devworkflow/devworkflow.go:447-690,817-835,1438-1495` 与 `devworkflow_test.go:738-1684`，先写deterministic RED tests覆盖500ms interval/300ms debounce defaults及non-positive normalization、input/runtime/owner initial snapshot、ready-before-child、pre-ready failure zero child、source debounced rebuild、recoverable error last-good和fatality classification。
- [ ] 5.2 先写runtime JSON RED matrix并精确断言`applied`写回明确owner source、app-owned `noop`零写回、governed/conflicting `blocked`保留last-good，以及runtime decision consumer-wait而general event可lossy；测试使用中性JSON和injectable clock/poll hook，不依赖real filesystem timing。
- [ ] 5.3 在 `src/dev/watch.rs` 用标准thread、atomic cancellation、`std::sync::mpsc`、safe scanner/signature与preserving runtime实现watch loop；不引入async runtime或filesystem notification crate，使5.1–5.2 GREEN。
- [ ] 5.4 用临时mutant分别在ready前spawn child、跳过debounce、用失败candidate覆盖last-good、把runtime decision改成lossy send，证明contracts RED；恢复后fresh运行fmt、strict Clippy、focused/full Cargo tests、OpenSpec strict与diff-check，经 scoped review通过后创建 `feat(dev): 实现开发监听收敛`。

## 6. Direct-child supervisor 与 Unix signals

- [ ] 6.1 依据 `cmd/shopify-theme/main.go:1625-1866`、`main_test.go:1945-2106` 与 audit signal observations，先写Unix RED tests：SIGINT/SIGTERM只到direct child、SIGINT neutral exit130、约5秒wait后kill+reap、fatal watcher发送TERM并join errors、ordinary child exit/start failure只cancel不join，以及grandchild/process-group明确未被signal。
- [ ] 6.2 在 `Cargo.toml` 添加最小`signal-hook`并为已有rustix启用`process` feature；在 `src/dev/supervisor.rs` 以`Signals::pending()`、`Child::try_wait/wait/kill`、`rustix::process::kill_process`和`Instant` deadline实现同步direct-child supervisor，禁止`process_group`、`setsid`、unsafe `pre_exec`或PTY allocation。
- [ ] 6.3 添加unsupported-platform compile/runtime contracts：未独立审计的平台必须在runtime mutation与Shopify spawn前fail-closed；Unix tests还必须证明fatal watcher path等待/回收child而ordinary return保持non-join，并使用test-only timeout hook避免每个unit case真实等待5秒。
- [ ] 6.4 用临时mutant分别signal process group、移除5秒后的wait/reap、在ordinary path join watcher或在fatal path不发TERM，证明contracts RED；恢复后fresh运行fmt、strict Clippy、focused/full Cargo tests与bounded real-time fake-child case，经 scoped review通过后创建 `feat(dev): 监督直接 Shopify 子进程`。

## 7. Python hermetic black-box 与 differential evidence

- [ ] 7.1 扩展`tests/cli_test_support.py`并新增`tests/blackbox/test_dev.py`，在TempDir/PATH中创建fake Git/Shopify与direct-child fixtures；先对未接线binary观察RED，再覆盖early guards、三行dry-run matrix、hydration/preserving runtime、late wrong-suffix、exact argv/cwd/env/fd、stdout/stderr/exit23/42、missing executables、worktree lifecycle、watch readiness/rebuild和bounded signal/kill scenarios。
- [ ] 7.2 在每个black-box teardown统一断言没有未期待的Shopify call、child已wait/回收、没有theme delete、没有用户repo/remote/network写入；运行`python3 -m unittest discover -s tests/blackbox -p 'test_*.py' -v` GREEN，并区分fake call intent与remote success/readback evidence。
- [ ] 7.3 新增`tests/differential/test_dev.py`，只在`SHOPIFY_THEME_COMPOSER_GO_ORACLE`显式指向可执行文件时比较audit neutral scenario fields；unset时explicit skip、invalid path时fail、normalization只替换双方TempDir root，不canonicalize lexical/symlink alias，也不声称oracle provenance。
- [ ] 7.4 用parser strictness、early suffix、global dry-run purity、process-group与all-path watcher join mutants逐项证明Python contracts可杀死非as-is行为；恢复后fresh运行Rust full suite、Python black-box、differential unset/invalid/approved executable、fmt、strict Clippy、metadata、OpenSpec strict、diff-check和count-only leak scan，经 scoped review通过后创建 `test(contract): 固化开发编排差异合同`。

## 8. 阶段验证、gap review 与 OpenSpec archive

- [ ] 8.1 从clean HEAD fresh运行`cargo fmt --all --check`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo test --all-targets --all-features`、Python black-box、differential unset/invalid/显式audited executable与`cargo metadata --no-deps --format-version 1`，记录精确pass/fail/skip；不得用历史输出或real Shopify替代。
- [ ] 8.2 fresh运行`npx --yes @fission-ai/openspec@1.10.0 validate freeze-dev-runtime-orchestration --type change --strict --no-interactive`、`git diff --check`和tracked-file count-only leak scan；扫描覆盖private identity/module org、真实store/domain/theme/account/email、credential-like value、禁止目录/第二名称、raw Graphify、LICENSE、Node与future Skill，任何命中都阻断archive且不打印命中内容。
- [ ] 8.3 对照`specs/dev-runtime-orchestration/spec.md`逐requirement gap review，确认late suffix、permissive JSON、existing-runtime dry-run writes、ordinary non-join与direct-child-only均按as-is实现，并把real Shopify/auth/network、true PTY、descendant cleanup、crash recovery、deploy/readback/backfill/Connector/Publish/Live标记`Cannot Claim`；取得明确reviewer Approved前不得archive。
- [ ] 8.4 仅在8.1–8.3全绿且所有tasks已完成后运行OpenSpec 1.10原生`archive freeze-dev-runtime-orchestration -y`，再fresh执行`validate --all --strict --no-interactive`、list/status readback、diff-check与归档后count-only leak scan；确认current `dev-runtime-orchestration` spec只陈述已验证行为后创建`docs(openspec): 归档开发编排规范`，不push、不merge。
