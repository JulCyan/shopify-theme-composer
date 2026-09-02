## 1. 基线与行为冻结

- [x] 1.1 从 `b738db6166f2f0f61fb01db47746db4a1cde5807` 建立 `codex/dawn-end-to-end-validation` worktree，运行 `cargo build --locked` 与 `cargo test --all-targets --all-features -- --test-threads=1` 并确认 exit 0。
- [x] 1.2 以 `git ls-remote` 和隔离浅克隆冻结 Dawn `v16.0.0` / `bc39a7d2024f1e5c14c42f855bd3552b4913e204`，确认 345 个 runtime files、许可证限制、Composer check/build 成功及 Shopify CLI 4.7.1 Theme Check 的 0 error / 11 warning baseline。
- [x] 1.3 运行 `npx --yes @fission-ai/openspec@1.11.0 validate establish-dawn-end-to-end-validation --type change --strict --no-interactive`，确认 proposal/design/tasks 与 `skip_specs` 原生状态有效。

## 2. Rust 内部目录迁移

- [x] 2.1 先把 `Cargo.toml` target paths 改为 `[lib] path = "composer/lib.rs"` 与 `[[bin]] path = "composer/main.rs"`，运行 `cargo check --locked` 并确认因目标文件尚不存在而 expected RED。
- [x] 2.2 使用 `git mv src composer` 一次性迁移全部 Rust modules，不保留 forwarding file/symlink/legacy path；运行 `cargo check --locked`、`cargo test --test cli_contract` 与 `cargo test --test shopify_process_contract -- --test-threads=1` 使迁移 GREEN。
- [x] 2.3 运行 `cargo metadata --no-deps --format-version 1`，断言只有一个 package、一个 library target、一个正式 binary，target source paths 分别为 `composer/lib.rs` 与 `composer/main.rs`。
- [x] 2.4 运行完整 Cargo suite，逐项确认 CLI JSON、exit status、external process 与 sourcePath=`src` 合同无行为漂移。

## 3. Dawn snapshot 与自举输入

- [x] 3.1 新建 `tests/blackbox/test_dawn_repository.py`，先运行其 Dawn identity/build/rebuild cases，确认因根 Theme source/config 尚不存在而 expected RED；测试必须消费真实 binary、临时 Git repository 与独立 literal expectations。
- [x] 3.2 从 exact Dawn commit 只导入 `assets|config|layout|locales|sections|snippets|templates` 到根 `src/`，把原样 `LICENSE.md`、`.theme-check.yml` 与机器可读 tag/commit/included-roots 记录放到 `third_party/dawn/`。
- [x] 3.3 新增中性 `stores-config.yaml`、version-2 `overlays/manifest.json` / `patches.json`、不覆盖 Dawn 的 additive overlay 与允许的 alpha/beta store JSON；运行 `shopify-theme-composer check --root . --store alpha-store --json` 确认 Dawn 16.0.0、ready、zero finding。
- [x] 3.4 运行 Dawn black-box GREEN，断言 artifact relative tree/bytes/modes、owner precedence、deterministic root SHA、stale output deletion、structured JSON 与 exit status。
- [x] 3.5 对隔离浅克隆的 included roots、license 与 Theme Check config 做逐文件 diff，确认 zero drift；确认未导入 `.git`、`.github`、README、release notes、Node project 或额外 Dawn tooling。

## 4. 本地与 fake 完整实验

- [x] 4.1 连续运行 repository `check`、`build`、人工注入 stale artifact 后重建，确认输出仅在 `dist/alpha-store`、stale file 被删除、source/store inputs 不变且 evidence/hash 可复算。
- [x] 4.2 运行 `shopify theme check --path dist/alpha-store --config third_party/dawn/.theme-check.yml --output text` 与 `--output json`，确认 error=0、warning=11；新增 warning 或任一 error 必须调查而不是放宽 gate。
- [x] 4.3 对 Dawn repository 运行 `dev --dry-run --json`，并运行 `cargo test --test dev_lifecycle_cli_contract -- --test-threads=1` 与 `cargo test --test shopify_process_contract -- --test-threads=1`，确认 fake Shopify structured argv、parent auth-alias inheritance、stdio、signal/reap 与 zero remote action。
- [x] 4.4 运行 `cargo test --test deploy_cli_dry_contract -- --test-threads=1`、`cargo test --test deploy_readback_process_contract -- --test-threads=1`、`cargo test --test dev_snapshot_backfill_contract -- --test-threads=1` 与对应 Python black-box，确认 Dawn artifact 不改变 deploy/readback/backfill 的 frozen external boundaries。
- [x] 4.5 运行 `python3 -m unittest discover -s tests/blackbox -p 'test_*.py' -v`，确认所有 fake Git/Shopify logs 只含中性数据，未发生真实 network、theme delete、Publish 或 Live。

## 5. 个人开发店远程实验

- [x] 5.1 用户确认 exact store 与现有 alias 均属于个人账号；完成只在指定无痕窗口进行的 CLI 登录，并用显式 alias 的 read-only theme list 验证 session。没有读取默认 auth status、运行 logout，实际 alias/store/password/token 不进入 tracked bytes。
- [x] 5.2 从已提交 commit 建立 ignored 一次性 detached 实验 worktree，在其中只替换 registry store domain 且保持 uncommitted。真实 CLI 证明缺失 `--path` 和零匹配 Development list 与冻结 Go/fake 合同冲突；为继续独立后续验证，只在 ignored 实验中人工预置 runtime 与隔离 Development theme，随后 Composer `dev --worktree-dev --watch=false` 只复用该 theme。该步骤不构成原生零状态自举成功。
- [x] 5.3 test-owned dev child 输出 Preview/Editor 后，本地主页与 additive overlay asset 均为 HTTP 200；受控 SIGINT 后 direct child 被回收且端口关闭。同一 alias/store 的 `shopify theme pull --development` exit 0；347/347 文件集合一致，60 个 raw JSON diff 在剥离 Shopify 自动生成注释后语义差异为 0，overlay bytes 与 store 专属文件均通过。
- [x] 5.4 记录脱敏 Development theme、Preview/Editor URL 生成、pull/readback 与残留 development role；确认没有默认认证、公司 store、`--live`、`--allow-live`、`--publish`、theme delete 或 Live claim。指定无痕窗口无法由浏览器扩展访问，因此远端视觉验收保持 `Cannot Claim`。
- [x] 5.5 对真实 CLI 证据重新复核并取得最小行为裁决：只修改已确认的 missing-runtime path 合同；零匹配 list 的非零判断因无法复现而撤回，现有 status-first/exact-name parser 保持不变，不增加吞错或版本兼容层。
- [x] 5.6 先写 pull 前 exact 空目录、raced path 与 status-0 no-op 的 RED 合同测试，再实现 capability-relative root creation、identity proof 与实际 hydration gate；13 个 orchestration unit tests、13 个 CLI lifecycle process tests 与严格 Clippy 均 GREEN。
- [x] 5.7 用全新 Development context 从 missing runtime 执行 Composer pull→list→push→dev；已有非匹配 Development theme 时成功创建 distinct context。主页/overlay HTTP 200，受控停止后 child reaped/port closed；独立 readback 408/408、raw diff 60、semantic diff 0。真实 readback 的 backfill plan 为 24 accepted/384 rejected，throwaway apply 24 paths且0越权/0语义或mode mismatch，再 build 为 ready/0 finding；未删除 theme、Publish 或 Live。

## 6. Fresh closure、commit 与 OpenSpec 状态

- [x] 6.1 根行为与双站验收测试修改后 fresh 运行 `cargo fmt --check` 与严格 Clippy 均 exit 0；完整单线程 Cargo suite 为 998 passed、0 failed、0 ignored。
- [x] 6.2 Fresh `python3 -m compileall -q tests` exit 0，完整 Python black-box 为 98 passed；固定 SHA-256 oracle 与隔离 exact-baseline source 同时提供后，Go/Rust differential 为 79 passed、0 skipped、0 failed。只提供单一 oracle 时观察到的 optional skip 未被冒充为通过。
- [x] 6.3 Dawn `v16.0.0` exact commit 的 345 个 runtime files、mode、`LICENSE.md` 与 `.theme-check.yml` 均为 0 drift；Theme Check text/JSON 为 156 files inspected、0 error、11 baseline warnings。Cargo metadata/tree 证明一个 workspace package、一个 library、一个正式 binary；92 个依赖均声明 license/license-file metadata，但项目许可证与 Dawn public redistribution 仍为 `Cannot Claim`，公开前独立审查。
- [x] 6.4 OpenSpec 1.11 change strict 与 working diff check 均 exit 0；commit-range 的 65 个 finding 仅属于 exact-upstream Dawn，排除 `src/**` 后自编文件为 0。count-only 扫描得到原 Go module=0、个人/公司标识=0、非 `example.myshopify.com` 域名=0、高置信 credential=0、literal secret assignment=0；untracked `dist/` 与 ignored runtime/target/cache roots 已审计且不纳入提交。
  - Commit-range full check 的 65 个尾随空格 finding 全部来自 17 个 exact-upstream Dawn `src/` 文件；Dawn 以逐字节 diff=0 锁定该上游基线，排除 `src/**` 后 Composer 自编文件 `git diff --check` 通过。本次不修改第三方字节来伪造全局绿色。
- [x] 6.5 使用 `refactor(layout): 迁移 Rust 实现目录` 与 `test(dawn): 建立端到端验证基线` 等 `type(scope): 中文描述` 创建本地 commits；未经新授权不 push、merge、rebase、创建 PR 或公开仓库。
- [x] 6.6 5.6、5.7 与 fresh 第 6 组全部完成后已运行 OpenSpec native archive/sync；归档目录为 `2026-09-02-establish-dawn-end-to-end-validation`，随后严格 validate all。远端 Preview/Editor 视觉验收、真实第二个人店、Publish 与 Live 没有独立证据，继续明确标为 `Cannot Claim`，但不伪造为产品实现阻断。
