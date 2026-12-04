## 1. 安全预检与规范冻结

- [x] 1.1 Fetch 后确认 isolated worktree 位于 commit `c8b161a`，仅有未跟踪 `dist/`；fresh 运行 13 个 dev lifecycle tests 与 2 个 Dawn repository black-box tests，均为 0 failure。
- [x] 1.2 使用 Shopify CLI 4.7.1、显式个人 alias 和两个显式 target 运行 read-only list/info；确认 `alpha-store` 目标可访问且 Development count=2，`beta-store` 目标可访问且 Development count=0，stderr 均为空。
- [x] 1.3 初始完成纯验证 proposal/design/tasks 与 OpenSpec 1.11 strict 验证；真实零集合冲突出现后，按原生 delta workflow 将 change 升级为 `dev-runtime-orchestration` modified capability，tracked 内容继续只保留脱敏聚合。

## 2. beta-store 零集合自举闭环

- [x] 2.1 从 exact committed baseline 建立 ignored 一次性双店实验项目，只在未提交 registry 写入两个个人 target；两店 `check`、`build` 与 `dev --dry-run --json` 均 exit 0、artifact hash distinct、0 Shopify。串行 plan 合法复用 9550；占用 9550 的最小 probe 使 alpha 选择 9551，证明 point-in-time availability 行为而非静态跨店端口 reservation。
- [x] 2.2 Read-only 证明完整 list status 0 且 Development count=0，但 role-only 与 role+name filters 均 status 1/stdout empty；固定 Go source status-first、Go fake status-0-empty 与真实 CLI 三层冲突，未执行 beta push。
- [x] 2.3 先写真实零集合 fake 的 RED lifecycle contract，再删除 list adapter 的 server-side filters；RED 精确因 list status 1 失败，GREEN 为一次 `list→push→dev`，受影响 process 6/6 与 lifecycle 14/14 通过，真实 list 非零 gate 未放宽。
- [x] 2.4 构建 release binary，在再次 read-only 证明 Development count=0 后运行 `beta-store` missing-runtime live dev；空 runtime pull、完整 list no-match、恰一次 Development allocation 与 dev startup 均成立，无重试式重复 push。
- [x] 2.5 beta 串行本地代理主页 HTTP 200、additive overlay exact、beta store-specific semantic exact、alpha file absent；一次 SIGINT 后 Composer/direct child 均退出且端口关闭，Preview/Editor URL 只作为生成事实。
- [x] 2.6 explicit beta theme ID 独立 readback 为347↔347、relative set exact、raw JSON diff=60、JSONC semantic diff=0、mode mismatch=0、overlay/store-specific exact；role=development，未执行 Publish/Live/delete。

## 3. alpha-store 已有 contexts 闭环

- [x] 3.1 Read-only 冻结 alpha Development count=2；missing-runtime 只读选择个人 Dawn 草稿，final Prepare 后 exact-name parser 忽略两个非匹配 rows并只 push 一次，新 context read-only 证明恰一 development match，Live count仍为1。
- [x] 3.2 alpha 代理首页 HTTP 200；overlay bytes exact、alpha store-specific exact、beta store-specific absent。PTY 实际选择 remote reconciliation，watcher按 review gate阻止需审查 JSON 回写；一次 SIGINT 后 Composer/direct child 均退出、9551关闭。
- [x] 3.3 explicit alpha theme ID readback 为347↔347、relative set exact、raw JSON diff=60、JSONC semantic diff=0、mode mismatch=0、overlay exact、alpha store-specific semantic exact、beta store-specific absent；beta 零状态与 runtime 均未修改。

## 4. 双店回流与重建

- [x] 4.1 alpha throwaway backfill plan/apply 为17 accepted/330 rejected、15 semantic changed/2 semantic equal；17 个完整 Git status paths 与 accepted targets exact，unexpected/missing=0、semantic/mode mismatch=0、`remote_write=false`。重建347 files、ready/deliverable，与 readback tree exact、semantic/mode diff=0。
- [x] 4.2 beta 独立 throwaway backfill plan/apply 为17 accepted/330 rejected、15 semantic changed/2 semantic equal；实际 Git paths exact accepted targets、mode/semantic mismatch=0、`remote_write=false`，重建与 readback semantic/mode exact。
- [x] 4.3 combined throwaway 按 beta→alpha 应用；每步实际 Git paths exact，union=33、共享 owner=1、共享 semantic conflict=0、unexpected/missing=0，没有静默 last-wins 冲突。
- [x] 4.4 Combined 后两店 `check`/`build` 均通过、ready/deliverable、347 files、artifact hash distinct，overlay/store-specific 隔离与各自 readback semantic/mode exact；两店 deploy dry-run 为18 fake Git/0 Shopify，fake target/readback tests 23 passed，无真实 deploy/Connector/Publish/Live。
- [x] 4.5 两个稳定 context 同时启动于9550/9551；两个 runtime/overlay/store-specific 与 direct child 隔离均通过，逐个 SIGINT 后全部回收。并发 HTTP 样本为 beta 5/5 200、alpha 3/5 200 + 2/5 Shopify access-token 401，停止 beta 后 alpha 5/5 200；因此逐店 proxy 通过，但同账号双代理稳定 HTTP 明确为 `Cannot Claim`，不增加 CLI 兼容层。

## 5. Fresh 门禁、归档与本地提交

- [x] 5.1 Fresh `cargo fmt --check` 与严格 Clippy exit 0；完整单线程 Cargo tests 为 998 passed、0 failed、0 ignored。
- [x] 5.2 Python compileall exit 0、完整 black-box 为 98 passed；固定 SHA oracle/source differential 首轮 77 passed/2 namespace skipped，随后由已校验 source 自动提取 namespace 并单独补跑 2 passed，因此 79/79 均有实际通过证据。
- [x] 5.3 Dawn source 与实验副本 exact diff exit 0；两店 artifact 的 Theme Check text/JSON 均 exit 0、156 files、11 warnings、0 errors；OpenSpec strict all 为6 passed/0 failed，`git diff --check` exit 0，prospective content 的 source/domain/account/theme-ID/credential count-only 扫描均为0。
- [x] 5.4 release binary 对同一347-file existing-runtime final Prepare 连续样本为2.850s/1.986s/1.958s，中位数1.986s；3/3 exit 0、JSON 可解析、0 fake Shopify，不触发本 change 性能重构。
- [x] 5.5 全部门通过且无未裁决冲突后完成 OpenSpec native archive/sync，并将本 change 作为 `type(scope): 中文描述` 本地 commit 交付；未执行 rebase、push、建 PR、merge、delete、Publish 或 Live。
