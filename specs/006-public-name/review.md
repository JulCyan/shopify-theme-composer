# 公开命名复核

## 已确认的输入

仓库定名为 [Shopify Theme Composer](https://github.com/JulCyan/shopify-theme-composer)，使用独立 Go 子模块和两条公开分支。旧版保留在 [Rust 仓库](https://github.com/JulCyan/shopify-theme-composer-rust)。本次只改变仓库身份与交接说明，沿用 CLI 名称和已验证的主题目录约定。目标和范围已明确，无需再选择技术路线。

## 主要风险与处理

- **迁移遗漏**。编译通过只能说明当前模块内部一致。新增回归直接核对模块声明、安装说明和离线初始化示例的文档与支持链接。该回归在改名前失败，更新后通过。
- **历史混用**。重用仓库名会结束旧地址向 Rust 版的跳转。原克隆必须重新指向历史仓库。新项目使用独立历史，使用者另建工作目录迁移，避免将两版合并。参见 [GitHub 改名说明](https://docs.github.com/en/repositories/creating-and-managing-repositories/renaming-a-repository)。
- **离线示例偏离**。从已审阅的 Folio 原版重新生成内置归档。核对 17 个成员，只有主题信息中的两个 URL 变化。内容和权限比对通过后才更新固定摘要。
- **版本误读**。Go 模块位于 `composer/`。按 [Go 子目录模块规则](https://go.dev/doc/modules/managing-source)使用 `composer/vX.Y.Z` 标签。主线安装和本地候选包不表示已创建正式版本。
- **分支范围**。主线保留运行、测试、产品规格和两级协作入口。维护分支附加可公开的维护资料。两条分支的历史均可被访问。此前的任务 005 记录最初的本地候选，提交号只用于识别该次验收。
