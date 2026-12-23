# Shopify Theme Composer 引擎

已下载完整项目时，在含 `composer.yaml` 的根目录运行 `make demo` 即可编译并启动示例。没有 Make 时也可以在该目录直接运行下方两行。两种方式都使用项目内的程序，无需全局安装或修改 PATH。

```sh
GOWORK=off go -C composer build -trimpath -buildvcs=false -o ../.composer/bin/shopify-theme-composer ./cmd/shopify-theme-composer
./.composer/bin/shopify-theme-composer demo
```

## 单独构建和测试引擎

此目录可单独复制。需要 Go 1.25 或更高版本。以下构建和 Go 测试命令在含 `go.mod` 的模块根目录运行。完整模板请先 `cd composer`。首次需要获取 go.mod 中的依赖。

```sh
GOWORK=off go build -trimpath -buildvcs=false -o ./bin/shopify-theme-composer ./cmd/shopify-theme-composer
./bin/shopify-theme-composer help
GOWORK=off go test -p 1 ./...
```

独立 CLI 可通过 `init` 创建新主题，默认离线生成原创示例 Folio。已有主题可通过 `init --from` 导入。使用 Dawn 请先[查看许可并自行获取](docs/usage.md#自行导入-dawn)。模板已有 `composer.yaml`，请在项目根直接调用 `make demo` 或 `make build STORE=别名`。独立模块不读取外层主题。只更新引擎时先以 Git 对比本地修改，在分支里替换整个 `composer/`，重新编译并对比各店产物，再决定是否合入。保留旧版本以便回退。

## 选择 Shopify CLI

构建和本地检查无需 Shopify CLI。Theme Check 和已授权的远端操作需要它。用 `shopify --version` 核对执行文件，参考[支持范围](docs/support.md)和[可选认证补丁](integrations/shopify-cli/README.md)。引擎不自动安装、登录或发布。

## 维护和分发

[命令与恢复](docs/usage.md) · [协作入口](AGENTS.md) · [依赖声明](THIRD_PARTY_NOTICES.md)

Go 模块路径为 `github.com/JulCyan/shopify-theme-composer/composer`。如需单独安装 CLI，可在工程外执行以下可选命令。主线会随开发变化，复现指定版本时将 `@main` 换成已核对的提交哈希。

```sh
go install github.com/JulCyan/shopify-theme-composer/composer/cmd/shopify-theme-composer@main
```

## 固定提交安装

`@main` 随主线变化，Go 模块代理有时仍会返回较早的提交。先检查实际运行的可执行文件和模块版本。安装目录需在 `PATH` 中。

```sh
command -v shopify-theme-composer
shopify-theme-composer version --json
go version -m "$(command -v shopify-theme-composer)"
```

对照 `tools.composer` 和 `go version -m` 中的 `mod` 行。伪版本末尾带有提交短哈希，`source_revision` 可能缺省。需要复现指定提交时，先将已核对的完整 Git 提交哈希赋给变量 `revision`，再执行下方命令并重复上述核对。

```sh
go install "github.com/JulCyan/shopify-theme-composer/composer/cmd/shopify-theme-composer@$revision"
```

模块位于子目录。后续发布模块版本时，仓库标签使用 `composer/vX.Y.Z`，安装时指定 `@vX.Y.Z`。源码构建无法核实版本时保留 `(devel)`，不推断 Git 身份。
