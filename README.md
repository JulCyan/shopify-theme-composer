# Shopify Theme Composer

相关组织明确要求将该通用系统推进为开源；当前个人 private repository 是公开前的
隔离开发与审查，不是规避归属或隐藏来源。LICENSE、第三方版权、依赖、脱敏与
public release 均需独立审查。

它将为多站点 Shopify theme 的本地组合提供单一命令入口；当前仅冻结 CLI
合同，尚未实现配置解析、artifact 生成或任何远程操作。

本地运行：

```sh
cargo test
cargo run -- --help
```
