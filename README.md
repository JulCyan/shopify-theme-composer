# Shopify Theme Composer

相关组织明确要求将该通用系统推进为开源；当前个人 private repository 是公开前的
隔离开发与审查，不是规避归属或隐藏来源。LICENSE、第三方版权、依赖、脱敏与
public release 均需独立审查。

它为多站点 Shopify theme 的本地组合提供单一命令入口。当前已实现本地项目与
store 配置解析，将 source、overlay 与 store 输入冻结为不可变的 composition
plan 和结构化 evidence，并通过 replacement materialization 生成 artifact。

dev、deploy、Shopify target resolution/readback、backfill，以及交互式或长生命周期
外部进程管理尚未实现。当前也不执行任何远程 Shopify 或 Git 操作。

本地运行：

```sh
cargo test
cargo run -- --help
```
