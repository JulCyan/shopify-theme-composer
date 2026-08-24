## 1. 私有项目骨架与 CLI 合同

- [x] 1.1 创建 edition 2024 的单 package `Cargo.toml`、`rust-toolchain.toml`、`src/lib.rs`、`src/main.rs` 与最小 README；设置 `publish = false`、单 binary 名称 `shopify-theme-composer`、严格 Clippy lint，并用 `cargo metadata --no-deps` 验证只有一个 package/target 且仓库没有 LICENSE、Node 项目或未来 Skill。
- [x] 1.2 在 `tests/cli_contract.rs` 先写 RED contracts：顶层 help=0、缺少/未知命令=1、`check|build --help` 写 stderr 且=1、未实现命令不能成功；运行 `cargo test --test cli_contract`，确认因 CLI 尚未实现而按预期失败。
- [x] 1.3 最小实现 `src/cli.rs` 与 process exit adapter，使 1.2 GREEN；运行目标测试与全量 `cargo test`，随后创建 `feat(cli): 建立组合命令入口` 本地 commit。

## 2. Registry 与项目解析

- [x] 2.1 在 `src/project.rs` 单元测试先冻结有效 registry、duplicate/unknown/multiple-doc/credential-like key、golden/enabled/status/safe-id、canonical `src`/`stores/<store>` 与 legacy JSON 拒绝；逐项运行 RED 并确认失败原因来自缺少 production parser。
- [x] 2.2 使用 `serde_yaml_ng` typed parse + 独立 key scan 实现严格 YAML registry 与 store resolution；运行 project 单元测试 GREEN，并运行 `cargo clippy --all-targets --all-features -- -D warnings` 验证无弱化解析或 lint 例外。
- [x] 2.3 在 `tests/fixtures/minimal-project/` 添加只含 `alpha-store`/`beta-store`/`example.myshopify.com` 的中性 fixture，并在 `tests/project_contract.rs` 覆盖错误发生在 theme scan 前；运行目标测试后创建 `feat(project): 冻结多站点配置合同` 本地 commit。

## 3. Frozen tree、overlay selection 与 composition plan

- [x] 3.1 在 `src/composition/tree.rs` 先写 RED tests，覆盖 allowed roots、canonical UTF-8 path、hidden/generated segment、symlink/non-regular file、store runtime code、Git mode、二次读取变化与 `theme-tree-sha256-v2` 手算 literal；运行目标 tests 并确认均因 scanner/hash 缺失失败。
- [x] 3.2 最小实现安全 tree freeze、file/owner SHA-256、mode normalization 与 root hash，使 3.1 GREEN；运行 mutation-oriented cases（错误 path、错误 mode、空 artifact、重复 path）证明合同能捕获 realistic break。
- [x] 3.3 在 `src/composition/manifest.rs` 先写 RED tests，覆盖 exact manifest/registry fields、version/include/scope/path selection、control files、selected/excluded/scope-excluded、managed additive、source intersection，以及把非空 version-2 patch registry 解析为 unsupported marker 而不解释 entry 字段；不得在 manifest selection 阶段提前返回 `patch-registry-entry-not-supported`。
- [x] 3.4 实现 version 2 manifest、empty/unsupported version 2 patch registry marker 与 deterministic selection，使 3.3 GREEN；selection 结果交给 plan 在 Git resolver startup 后判定 unsupported，不实现或猜测非空 patch evaluator。
- [x] 3.5 在 `src/external/process.rs`、`src/external/git.rs`、`src/composition/plan.rs` 与 `src/evidence.rs` 先写 RED tests：冻结 captured short-command adapter、`which` 8.x lookup、design/spec 中四条 exact structured argv、大小写不敏感移除 inherited `GIT_*` 后设置五个 exact 环境值、root/git-dir/common-dir identity 与 `sha1`/`sha256` gate；断言 registry/theme → manifest/registry → Git/evaluator → frozen plan 的失败顺序、Git 缺失时 partial blocked JSON/stderr/exit 1、non-empty marker 在 Git 成功后 fail-closed，以及 source → overlay → store precedence、findings、`CompositionPlan` owners、deliverable/preflight 与 stable machine schema。JSON literal 不含 materialized owner 或 `repository_hygiene`。
- [x] 3.6 实现 captured `external::process`、使用 design/spec exact argv/environment 的只读 `external::git`、immutable `CompositionPlan` 与 evidence serialization，使 3.5 GREEN；interactive inherited-stdio、long-lived signal/PTY 不建 stub。补充“plan 后修改输入，本次 materialization bytes 不变”测试，并证明排序 owners 由 plan API 提供而不进入 `check --json`，随后创建 `feat(composition): 实现不可变组合计划` 本地 commit。

## 4. Replacement materialization

- [x] 4.1 在 `tests/materialization_contract.rs` 先写 RED contracts：首次 build、`.runtime`/`dist` store containment、项目外/overlap/store mismatch/symlink 拒绝、stale file/root deletion、mode/hash、control file absence 与旧 artifact rollback。
- [x] 4.2 在 `src/composition/materialize.rs` 实现 sibling stage、exclusive lock、stage hash readback、output→backup→stage rename 与 pre-commit restore，使 4.1 GREEN；production materializer 只接受 frozen plan，不重读输入层。
- [x] 4.3 加入 transaction test hooks，分别注入 stage write、seal、backup、publish 与 cleanup failure；验证 commit 前旧 artifact 保留、commit 后 cleanup warning 不否定新 artifact事实，运行全量 Cargo tests 后创建 `feat(materialize): 实现可恢复制品发布` 本地 commit。

## 5. CLI black-box 与 differential evidence

- [x] 5.1 在 `tests/blackbox/test_cli.py` 使用标准库 `unittest` 先写 RED：构建 binary 后执行有效/无效 `check --json` 与 `build`，断言 stdout/stderr、exit、common JSON schema、Git failure partial blocked report、filesystem bytes/deletion/hash。首个正式 RED 实际为旧 CLI 拒绝 `--root`（`unexpected argument '--root'`），与 brief 预期的 `is not implemented` 不同；不追溯重造 RED，完成状态以最终冻结合同与 fresh gates 为准。
- [x] 5.2 把 `check`/`build` 接到 project → plan → materializer，保持失败顺序与 exit 1，使 Python black-box GREEN；命令为 `python3 -m unittest discover -s tests/blackbox -p 'test_*.py' -v`。
- [x] 5.3 在 `tests/differential/test_composition.py` 实现可选 `SHOPIFY_THEME_COMPOSER_GO_ORACLE` harness；只比较 common-contract JSON fields、退出状态、artifact relative path/bytes/mode/root hash，并 normalization 绝对临时路径，同时从 reference side 移除不可复制或泛化的 `repository_hygiene`。未设置 oracle 时明确 skip，设置当前基线 oracle 时必须 GREEN。
- [x] 5.4 添加 fake `shopify` 与 fake `git` executable 到临时 PATH，运行 composition black-box 并断言零 Shopify 调用、四条精确只读 Git 调用及环境净化；另覆盖 Git 缺失时 registry/theme 与 manifest/registry 已完成、frozen source/store plan 尚未构造的失败顺序，以及 partial blocked JSON 先于 stderr error、exit 1。原实现提交为 `test(contract): 固化组合差异合同`；两轮 review 收紧分别以 successor commits `fix(contract): 收紧 CLI 差异边界` 与 `fix(cli): 精确归类缺失参数值` 保留可审计历史。

## 6. 阶段验证、泄漏审查与 OpenSpec 生命周期

- [ ] 6.1 fresh 运行 `cargo fmt --check`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo test --all-targets --all-features`、Python black-box、带当前 oracle 的 differential tests，记录精确 pass/fail/skip 数；不得用历史输出代替。
- [ ] 6.2 fresh 运行 `npx --yes @fission-ai/openspec@1.10.0 validate establish-composition-core --type change --strict --no-interactive`、`git diff --check` 与 tracked-file 泄漏扫描；扫描只返回计数/状态，不打印任何命中内容，命中即阻断归档。
- [ ] 6.3 对照 `specs/theme-composition/spec.md` 做逐 requirement gap review，确认未实现 slice 在 proposal/design/final handoff 明确列出；只声明已验证的本地只读 Git evidence，Shopify、Git write/remote、网络、Connector、readback、Publish 与 Live 均为 `Cannot Claim`。
- [ ] 6.4 仅在 6.1–6.3 全部通过后勾选全部 tasks，执行 OpenSpec 原生 `archive establish-composition-core -y` 同步 current spec，再以 `npx --yes @fission-ai/openspec@1.10.0 validate --all --strict --no-interactive` readback；创建最终 `docs(openspec): 归档组合能力规范` 本地 commit，不 push、不 merge。
