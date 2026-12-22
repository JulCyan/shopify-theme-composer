# 主题工程协作入口

从仓库根读取[规范索引](docs/standards/index.md)和[产品契约](specs/product/spec.md)。先检查本工作区的分支、配置和改动。默认中文沟通，提交用 `type(scope): 中文描述`。无 Git 历史的源码副本可直接使用，勿把上级仓库当成本工程。

| 改动路径 | 先读和先做 | 验证 |
|---|---|---|
| 配置的原版目录（默认 `theme/`）、`overlays/`、`stores/` | [主题规范](docs/standards/theme.md)、[归属](docs/reference/ownership.md)。确认别名和原版，先用 `make explain` 找到生效文件 | 构建目标店与对照店，检查预期差异，运行 Theme Check |
| `composer/` 或命令行为 | 显式读取 [Go 协作入口](composer/AGENTS.md) | 领域测试、跨进程回归和独立模块测试 |
| `composer.yaml`、Makefile、CI、回流、导出或跨层需求 | 同时读取两套领域规则，先确定用户动作、最终文件来源和真实调用路径 | 运行 `make template-test`、相关引擎回归和 `make source-test`，检查无额外授权 |
| 文档与协作流程 | [贡献指南](CONTRIBUTING.md)。更新受影响的入口和产品契约 | `python3 -B tests/template/maintenance.py` |

常规贡献从 `main` 起分支。先写能复现问题的回归，再做最小修改。变更长期行为时更新 `specs/product/`。维护工作区另有 `docs/maintenance.md`，在该分支先读维护手册、项目原则和当前任务。不要把整个维护分支合入主线。

只使用中性合成样例。禁止读取凭据文件、提交私密数据、直接改 `dist/` 或运行中的副本。默认本地检查，真实店铺、Git 推送、发布及管理操作分别确认授权和目标。未知状态先读回，绝不自动发布 Live。
