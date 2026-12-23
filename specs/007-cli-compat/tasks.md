# Tasks — 主题检查与连续接入

## Phase 1 — 前置检查

- [x] T001 核对两侧历史、scripts/sync.py、两级 AGENTS.md、授权与测试环境。

## Phase 2 — 基线

- [x] T002 在临时副本复现各入口问题，记录于 validation.md。

## Phase 3 — US1 真实检查

- [x] T003 [US1] 在 composer/internal/quality、delivery 和 cli/isolation_test.go 复现两种结构、损坏报告和旧产物保护。
- [x] T004 [US1] 在 composer/internal/quality/themecheck.go 及同包适配 [Report.issues](data-model.md)，核实三个版本和交付复验。

## Phase 4 — US2 默认目标

- [x] T005 [US2] 在 composer/tests/e2e 或 tests/template 下复现上下文漂移，检查预览、恢复和回流命令。
- [x] T006 [US2] 统一 composer/docs/usage.md、starter/docs/project-guide.md 和预览指南，核对模拟绑定及显式写回。

## Phase 5 — US3 接入与计划

- [x] T007 [US3] 在 tests/template/experience.py 和 composer/internal/cli 校验独立补店、摘要、路径和过期计划。
- [x] T008 [US3] 修复 cli/args.go、template.go 和 docs/guides/adopt.md，按 README 从最小主题连续演练。

## Phase 6 — US4 示例练习

- [x] T009 [US4] 在 tests/template/experience.py 和干净副本分开验证编辑、固定样例及拒绝覆盖。
- [x] T010 [US4] 同步 CONTRIBUTING.md、README、composer/README.md、benchmarks 与 specs/product，核对安装、占位域名、忽略和 patch 示例。

## Phase 7 — 回归

- [x] T011 串行执行 make verify，按 docs/maintenance.md 比较产品与权限，记录复核和分发验证。

T001 → T002 → 各场景先失败再修复 → T011。先交付检查兼容，再接通命令。每个场景的文档核对与样本准备可独立进行，各套件串行。

## Phase 8 — US5 本地命令续用

- [x] T012 [US5] 在 tests/template/experience.py 和 cli/summary_test.go 复现缺少全局命令、输出转义和恢复路径问题，复核冷缓存。
- [x] T013 [US5] 统一提示中的程序、参数和工程选择，补齐 README、生成指南及贡献指南的本地入口。
- [ ] T014 [US5] 验证用户命令和定向回归，按 scripts/sync.py 与原候选增量同步并核对公开内容。
