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

- [ ] 5.1 仅在用户确认 `composer-personal-lab` alias 属于个人账号、且 nonempty `SHOPIFY_THEME_COMPOSER_PERSONAL_STORE` 属于个人开发店后，运行 `shopify auth login --alias composer-personal-lab`；不读取默认 auth status、不运行 logout，任一确认缺失则本组保持未完成。
- [ ] 5.2 从已提交 commit 建立 ignored 一次性实验 worktree，在其中把 registry store domain 替换为 `${SHOPIFY_THEME_COMPOSER_PERSONAL_STORE}` 且保持 uncommitted；运行带 `SHOPIFY_FLAG_AUTH_ALIAS=composer-personal-lab` 的 Composer `dev --worktree-dev --watch=false`，确认只创建/复用独立 Development theme。
- [ ] 5.3 在 test-owned dev child 启动并输出 Preview/Editor 后做受控 SIGINT 与 direct-child reap，再用同一 alias/store执行 `shopify theme pull --development` 到新的 `.runtime/readback`；比较 governed paths、JSON readback 与 Dawn artifact，未 readback 不报告 remote success。
- [ ] 5.4 记录脱敏 Development theme、Preview/Editor、pull/readback 层级与残留状态；确认命令和 output 均无公司 store、`--live`、`--allow-live`、`--publish`、theme delete 或 Live claim。

## 6. Fresh closure、commit 与 OpenSpec 状态

- [x] 6.1 Fresh运行 `cargo fmt --check`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo test --all-targets --all-features -- --test-threads=1`，报告实际 pass/fail 数而不复用历史输出。
- [x] 6.2 运行 `python3 -m compileall -q tests`、完整 Python black-box，以及设置 caller-provided `SHOPIFY_THEME_COMPOSER_GO_ORACLE` 后的 `python3 -m unittest discover -s tests/differential -p 'test_*.py' -v`；unset/invalid oracle 不得被报告为 differential pass。
- [x] 6.3 运行 Dawn source exact-diff、Theme Check text/JSON、Cargo metadata/tree 与 dependency license inventory；分别报告 Dawn 第三方许可事实和项目 public-license `Cannot Claim`。
- [x] 6.4 运行 OpenSpec 1.11 strict、`git diff --check`、ignored/untracked audit及 count-only source-module、非中性 myshopify domain/email、credential-like pattern 扫描；只输出计数，不输出潜在敏感命中。
  - Commit-range full check 的 65 个尾随空格 finding 全部来自 17 个 exact-upstream Dawn `src/` 文件；Dawn 以逐字节 diff=0 锁定该上游基线，排除 `src/**` 后 Composer 自编文件 `git diff --check` 通过。本次不修改第三方字节来伪造全局绿色。
- [x] 6.5 使用 `refactor(layout): 迁移 Rust 实现目录` 与 `test(dawn): 建立端到端验证基线` 等 `type(scope): 中文描述` 创建本地 commits；未经新授权不 push、merge、rebase、创建 PR 或公开仓库。
- [ ] 6.6 只有第 1–6 组全部完成后才运行 OpenSpec native archive 并 validate all；若个人 remote gate未闭合，change 保持 active，并把 remote/readback/Preview/Editor/Publish/Live 明确标为 `Cannot Claim`。
