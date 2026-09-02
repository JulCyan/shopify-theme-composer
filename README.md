# Shopify Theme Composer

Shopify Theme Composer 是面向 Shopify 多站点主题开发与交付的命令行工具链。它以
共享主题源码为基础，通过 overlay 与 store-specific JSON 生成每个站点的可审计
composition plan 和 theme artifact，并覆盖本地开发、deploy、target/readback、
backfill 与结构化 evidence。

项目核心使用 Rust，保持单 Cargo package、单正式 binary。纯本地 composition
不要求 Shopify CLI；需要 Shopify 或 Git 的能力通过结构化参数调用外部 executable，
并把 local、artifact、deploy、readback、Publish 与 Live 证据分开报告。

## 构建

仓库当前不发布 Cargo package，可从源码构建：

```sh
cargo build --release
./target/release/shopify-theme-composer --help
```

## 使用

先查看命令帮助，再按目标 store 运行对应流程：

```sh
shopify-theme-composer check --root <project-root> --store alpha-store --json
shopify-theme-composer build --root <project-root> --store alpha-store \
  --out <project-root>/dist/alpha-store
shopify-theme-composer dev --help
shopify-theme-composer deploy --help
shopify-theme-composer backfill-plan --help
```

真实远程操作不由本 README 推定成功；应以命令生成的 plan、report、readback 和目标
环境证据分别判断。

## 发布状态

当前个人 private repository 是公开前的隔离开发与审查区。LICENSE、第三方版权与
依赖、脱敏结果、public visibility、Release 和 package publication 均需独立审查与
授权。
