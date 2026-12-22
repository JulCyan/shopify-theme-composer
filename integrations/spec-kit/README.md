# 原生 Spec Kit 协作规则

适用于 Spec Kit 1.4.7，来源为此仓库的固定提交。通用 preset 可在任意技术栈独立采用。使用前审阅对应目录的 preset.yml 和 Markdown；记录来源提交、安装版本、priority 与采用的项目标准位置。示例位于 examples，可选取适用段落写入项目自有文件。

## 接入

以下命令使用 uv 和 Python 3.11+。首次执行时需能取得解释器与依赖。先在 Composer 源码根目录设置 `assets="$(pwd -P)/integrations/spec-kit"`。在同一终端进入接收方项目，定义下面的 `sk` 函数。仅新项目需要在其父目录运行 `sk init` 和 `cd consumer`。

```sh
sk() { uv tool run --python '>=3.11' --isolated --no-env-file --from specify-cli==1.4.7 specify "$@"; }
sk init consumer --integration codex --integration-options=--skills --script py --ignore-agent-tools --non-interactive
cd consumer
sk preset add --dev "$assets/general" --priority 20
# Shopify 项目另外采用此包
sk preset add --dev "$assets/shopify" --priority 10
sk preset resolve plan-template
sk preset resolve speckit.implement
sk integration status --json
```

assets 指本目录绝对路径。通用增量引导适用标准和任务证据，主题增量引导目标、归属与检查。原生命令组合保留既有执行正文。检查生成的 .agents/skills/speckit-implement/SKILL.md 及新 feature 的 plan。若有同名项目模板 override，原生解析器优先使用 override；审阅后由项目决定保留或采纳增量。

## 更新与回退

1. 保存旧来源、版本和优先级。列出受管范围（两个 preset 内的文件与其声明的生成命令），记录 Constitution、standards、既有 specs、人工 skills 和模板 overrides 的哈希。保存现有项目提交或备份。
2. 在临时同配置消费者先安装候选包，对比实际安装目录、原生解析层及生成的 skills。检查安装前后的 diff 和 integration status。若有重叠的人工编辑，先由文件维护者裁决。仓库的 tests/integration/presets.py 演示两种组合的完整回读。
3. 核对后运行 `sk preset update composer-general --dev "$next/general" --priority 20`。Shopify 包使用对应 ID 和 priority 10。该版本先移除后添加，默认优先级也会改变。失败后核对 list，以旧来源、原优先级重新 add 或 update。
4. 再次运行 resolver 和 integration status，逐一核对 status 列出的每个差异。仅在已备份且确认所有差异都是本次受管投影后，可运行 `sk integration upgrade codex --integration-options=--skills --force` 重建登记，重新对比全部受保护文件哈希、生成正文与 status。出现其他差异应先处置或恢复。不要直接改生成清单。
