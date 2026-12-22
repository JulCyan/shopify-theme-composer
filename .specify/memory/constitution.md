# Shopify Theme Composer Constitution

## Core Principles

### I. 主题模板与独立引擎
仓库根提供可直接开发的多店 Shopify 主题。共享原版、公共定制和单店数据分别维护。composer/ 拥有独立 Go module 和正式 CLI。运行内核不依赖 Spec Kit、私有仓库或业务服务。新增依赖必须能说明具体需要。

### II. 确定性与源码归属
同一输入产生相同 artifact。源码、生成目录、远端数据和证据职责分离。所有写回先明确 owner、基线和冲突；未知数据不得静默接管。所有路径必须 containment 校验，拒绝逃逸与符号链接。

### III. 明确远端边界
纯本地命令不调用 Shopify。远端写入必须绑定明确动作和目标，写入前重验，完成后回读。默认拒绝 Live；deploy、Connector、readback、Publish 是独立事实。不能从登录状态推定授权。

### IV. 可诊断与可恢复
失败报告已完成步骤、失败原因和下一步。恢复先检查事实，不盲目重放可能成功的写入；不承诺 exactly-once。证据绑定不可变输入、目标与终止 run，敏感信息不得进入报告。

### V. 可验证与可公开
生产行为 test-first，覆盖失败、冲突、取消与重复调用。公开测试独立可复现，远端测试 opt-in。性能两侧同环境至少三次取中位数，约 ±5–10% 容差。未执行验证明确列出，不以模拟或历史证据替代。

## Standards

`docs/standards/` 拥有领域规则，plan 必须列 Standards References。feature 的 spec/plan/tasks/review/validation 归其目录。模板只引导加载，不复制规则正文。

## Workflow

使用原生 Spec Kit，从 specify、按需 clarify、plan、tasks、analyze 到 implement 和 review/converge。先核对项目原则，跳过澄清时记录依据。其他工具可辅助执行，需求与验收仍归同一 feature。按当前任务确认授权范围，历史记录不授予新权限。

## Governance

修订需写原因、影响、验证与版本；保留已批准边界。规则变化在 owning feature 留痕。代码审查检查以上原则，例外不得默默引入。

**Version**: 1.1.0 | **Ratified**: 2026-12-03 | **Last Amended**: 2026-12-21
