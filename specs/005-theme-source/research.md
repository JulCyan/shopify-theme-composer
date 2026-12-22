# 协作文件调研

按产品相近程度选取 4 个 Shopify 主题及工具项目、6 个 Go 工具及语言项目。用 GitHub API 获取默认分支的根树，只统计根目录的 AGENTS.md 和 .specify/。另查根目录与 .github/ 中的 CONTRIBUTING 文件。表内链接对应本次读取的 Git tree，可复核文件清单。样本未随机抽取，未检查团队私有工作流或每个子目录。

| 项目 | AGENTS.md | .specify/ | 贡献说明 |
|---|---|---|---|
| [Shopify/skeleton-theme](https://api.github.com/repos/Shopify/skeleton-theme/git/trees/a7a655e79b21e68316c228dc7e437b0b32550888) | 有 | 未见 | CONTRIBUTING.md |
| [Shopify/dawn](https://api.github.com/repos/Shopify/dawn/git/trees/ff017e5e8e628baecea4dd43fc94b6c1116fee3e) | 未见 | 未见 | .github/CONTRIBUTING.md |
| [Shopify/cli](https://api.github.com/repos/Shopify/cli/git/trees/ed0f656f209c2b2e495e791daf28499489505bfa) | 有 | 未见 | CONTRIBUTING.md |
| [Shopify/theme-tools](https://api.github.com/repos/Shopify/theme-tools/git/trees/5f3ec035278fa29f988e62242b027b5cba71233d) | 未见 | 未见 | CONTRIBUTING.md |
| [cli/cli](https://api.github.com/repos/cli/cli/git/trees/6fa5b58fbc9b54cb7fd57e63ad6315864467598b) | 有 | 未见 | .github/CONTRIBUTING.md |
| [gohugoio/hugo](https://api.github.com/repos/gohugoio/hugo/git/trees/798256f292c0dee04dabb1c6e4aec33802dfdaed) | 有 | 未见 | CONTRIBUTING.md |
| [spf13/cobra](https://api.github.com/repos/spf13/cobra/git/trees/7e347144575b042e329f09a3d14110197f6d293a) | 未见 | 未见 | CONTRIBUTING.md |
| [go-task/task](https://api.github.com/repos/go-task/task/git/trees/8de77aa19d57a0640e9e7117d436d9639f37ba01) | 未见 | 未见 | 未见 |
| [goreleaser/goreleaser](https://api.github.com/repos/goreleaser/goreleaser/git/trees/241b44bb91dbdcf324efc717386aa976de7b05cf) | 有 | 未见 | CONTRIBUTING.md |
| [golang/go](https://api.github.com/repos/golang/go/git/trees/01ca1818d219ff6f997ece77841609dd862382e8) | 未见 | 未见 | CONTRIBUTING.md |

## 对本项目的影响

样本中 5 个根目录包含 AGENTS.md，9 个提供上述位置的贡献指南，10 个根目录均未发现 .specify/。仅凭 specs/ 也无法判断项目是否使用 Spec Kit。[Shopify Skeleton Theme](https://github.com/Shopify/skeleton-theme/blob/main/AGENTS.md) 明确说明 AGENTS.md 用于主题规则，[GitHub CLI](https://github.com/cli/cli/blob/trunk/AGENTS.md) 同时提供代理与贡献入口。[AGENTS.md 说明](https://agents.md/)建议在其中记录构建、验证和约定。

[Spec Kit](https://github.com/github/spec-kit) 提供按规格协作的工具。这个项目的原生任务选择、模板生成、托管文件摘要与预设安装检查确实使用它。主题构建、独立 CLI 和 Go 包运行均可脱离这些工具。将原生脚本、技能、预设、许可、维护专用测试及过程资料留在 maintainer。main 保留产品契约、两级 AGENTS.md、贡献指南、运行及产品测试。两边复用同一份 Go 模块。

[GitHub 仓库可见性说明](https://docs.github.com/en/repositories/creating-and-managing-repositories/about-repositories)明确了公开仓库的访问范围。两个分支用于区分工作流程。维护分支也只接受可公开的材料，任何私有记录均应保存在独立的受限位置。

验收采用干净导出，检查 main 无维护专属文件时能否从零构建、修改、测试并生成归档。在 maintainer 核验原生清单、创建下一项需求、检查贡献回收与主线候选差异。若产品运行或常规回归需要维护专属目录，此拆分不成立。
