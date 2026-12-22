# Tasks — [FEATURE]

按 spec.md 的用户场景分组，结合 plan.md 的 Standards References 和 AGENTS.md 中的代码及测试入口。为每项写明实际文件和独立验收结果。只保留适用任务，按依赖顺序连续编号。

## Phase 1 — 前置检查

- [ ] T001 核对目标、输入版本、现有契约与授权范围

## Phase 2 — US1 [用户场景]

- [ ] T002 [US1] 在 tests/template、composer/ 对应包的 *_test.go 或 composer/tests/e2e 中先复现缺口，写出失败断言
- [ ] T003 [US1] 在职责所属文件实现最小变更，复跑成功、失败与恢复路径

## Phase 3 — 回归和复核

- [ ] T004 按 CONTRIBUTING.md 串行验证，更新受影响的产品规格和文档，记录工具版本、证据与未验证事项。不得提交真实数据或本机状态
