# Shopify Theme Composer

**多家 Shopify 店铺共用一套主题代码，各自维护页面布局、文案和设置。**

两家店的公告栏要一起换样式，改一个 Liquid 文件就够了。只有甲店要改配送文案，就改甲店的首页 JSON。Composer 将共享代码和单店配置组合成完整的 Shopify 主题，供各店独立检查、预览和部署。

[运行示例](#先看两家店的差异) · [接入已有主题](#接入已有主题) · [主题开发手册](docs/README.md) · [贡献指南](CONTRIBUTING.md)

## 先看两家店的差异

准备 **Go 1.25+**，下载 ZIP 解压或克隆仓库后，进入含 `composer.yaml` 的项目根目录。**无需全局安装 Composer，也不用把它加入 PATH。** 首次编译会下载 Go 依赖。示例在本地运行，Theme Check 和真实预览才需要 Shopify CLI。

**有 GNU Make**，直接运行一条命令。它会调用 Go 编译本地工具 `.composer/bin/shopify-theme-composer`，然后构建两家示例店。

```sh
make demo
```

**不用 Make**，在同一根目录用 Go 编译并运行同一个工具。

```sh
GOWORK=off go -C composer build -trimpath -buildvcs=false -o ../.composer/bin/shopify-theme-composer ./cmd/shopify-theme-composer
./.composer/bin/shopify-theme-composer demo
```

两种方式都使用内置的 **Folio**，无需初始化。两家店共用同一个公告栏，显示的文字和位置各不相同。

| 店铺 | 首页从上到下 | 编辑这里 | 构建结果 |
|---|---|---|---|
| `alpha` | **周末配送** → 封面 | [alpha 首页](stores/alpha/templates/index.json) | `dist/alpha/` |
| `beta` | 封面 → **到店自取** | [beta 首页](stores/beta/templates/index.json) | `dist/beta/` |

打开 [alpha 首页](stores/alpha/templates/index.json)，把 `sections.store_message.settings.message` 改成「周六配送」，再运行 `make demo` 或 `./.composer/bin/shopify-theme-composer demo`。终端会显示新文案，beta 仍显示「到店自取」。想把公告移到封面下方，交换同一个文件里 `order` 数组的两个元素即可。

下文的 Make 快捷命令都有[对应的本地命令](specs/product/contracts/cli.md)。例如 `make dev STORE=alpha` 等同于 `./.composer/bin/shopify-theme-composer dev preflight --store alpha`，只做预检，不连接店铺。

## 改哪个文件

```text
theme/                                   原版主题
overlays/sections/store-message.liquid   共享的公告栏组件
stores/alpha/templates/index.json        甲店的首页
stores/beta/templates/index.json         乙店的首页
```

两个首页都引用 [store-message.liquid](overlays/sections/store-message.liquid)。如果把其中的 `text-align: center` 改为 `text-align: left`，重新构建后，两家店都会用新的样式。

想知道某个文件来自哪里、改了会影响哪些店，运行以下命令。

```sh
make explain STORE=alpha FILE=templates/index.json
make explain STORE=alpha FILE=sections/store-message.liquid
```

`source` 给出实际源文件，`affected_stores` 列出使用它的店铺。第一条只列出 alpha，第二条列出 alpha 和 beta。

店铺提供同名 JSON 时，Composer 采用该店的**整份文件**。两家店都有自己的首页，所以要改甲店文案，请编辑 `stores/alpha/templates/index.json`。`dist/` 里的文件会在下次构建时重建。

## 接入已有主题

假设原版放在仓库旁的 `my-theme/`，里面直接包含 `layout/theme.liquid` 和 `config/settings_schema.json`。后者须有且只有一个 `theme_info` 条目，详见[导入条件](docs/guides/adopt.md#导入条件)。先按[上面任一种方式](#先看两家店的差异)编译工具，再从仓库根目录执行下方命令。先记住工具的绝对路径，再到旁边新建的独立工程 `storefront/` 继续使用。想先试用的话，把 `../my-theme` 换成 `composer/tests/testdata/minimal-theme`。

```sh
composer_bin="$PWD/.composer/bin/shopify-theme-composer"
"$composer_bin" init --from ../my-theme --root ../storefront
cd ../storefront
"$composer_bin" build --store alpha
"$composer_bin" source
```

现在所在的 `storefront/` 是独立工程，第一家店的主题在 `dist/alpha/`。这里没有模板的 Makefile 或内置命令。请留在此目录，继续用 `"$composer_bin"`，或用已安装的 `shopify-theme-composer`。回到模板运行 `make source` 会检查模板自己的 Folio。

按[独立工程接入步骤](docs/guides/adopt.md#独立工程)核对最后一行列出的共享 JSON，再添加店铺。真实店铺的数据和配置请保存在私有工程。

每份 [composer.yaml](composer.yaml) 管理一套主题和它的店铺。`source` 指定原版目录，默认是 `theme/`，已有的 [`src/` 配置](composer/docs/migration-v2.md#已有-v2-工程的原版目录)也能继续用。管理另一套主题时，给它单独的配置，用 `--root` 指向对应工程即可。

<details>
<summary>可选 · 单独安装命令行工具</summary>

有 Go 1.25+ 就可以直接安装，无需克隆仓库或安装 Make。确保 Go 的可执行文件目录在 `PATH` 中。

```sh
go install github.com/JulCyan/shopify-theme-composer/composer/cmd/shopify-theme-composer@main
shopify-theme-composer init --root my-storefront
shopify-theme-composer build --root my-storefront --store alpha
```

`@main` 的解析结果可能受代理缓存影响。先用 `shopify-theme-composer version --json` 核对版本，复现时按[固定提交安装](composer/README.md#固定提交安装)。上面的命令创建一个单店 Folio 工程。要导入自己的主题，在 `init` 命令后加 `--from` 和主题目录。详见[独立 CLI](composer/README.md)。

</details>

## 日常开发

下表适用于带 Makefile 的模板。独立工程请留在自己的目录，使用[对应的 CLI 命令](specs/product/contracts/cli.md)。

| 想做什么 | 在示例工程根目录执行 |
|---|---|
| [检查模板、组件引用和排序](docs/guides/preview.md#离线开发) | `make check STORE=alpha` |
| [只构建一家店](composer/docs/usage.md#构建状态和证据) | `make build STORE=alpha` |
| [用 Shopify CLI 运行 Theme Check](docs/guides/preview.md#离线开发) | `make theme-check STORE=alpha` |
| [预览前检查本机环境](docs/guides/preview.md#进入真实开发环境) | `make dev STORE=alpha` |
| [比较原版升级前后的差异](docs/guides/adopt.md#升级原版) | `make upgrade BASE=../original FROM=../next` |

`make dev` 只做本地检查。启动真实预览会同步到 Shopify 开发主题。Theme Editor 的保存默认先列出差异，确认[哪些文件能写回](docs/reference/ownership.md)后再应用。Composer 不会自动发布线上主题。

## 项目与许可

项目和原创示例主题 Folio 按 [MIT](LICENSE) 许可分发。使用 Dawn 请[查看许可并自行下载](composer/docs/usage.md#自行导入-dawn)。其他依赖见[第三方声明](THIRD_PARTY_NOTICES.md)。

旧版 [Rust 仓库](https://github.com/JulCyan/shopify-theme-composer-rust)已归档。旧克隆请用 `git remote -v` 核对远端，并将它指向 `https://github.com/JulCyan/shopify-theme-composer-rust.git`。两版 Git 历史独立，请另行克隆本仓库并[迁移主题](docs/guides/adopt.md#迁移已有多店工程)。

[产品行为](specs/product/spec.md) · [命令参考](specs/product/contracts/cli.md) · [支持范围](composer/docs/support.md) · [安全反馈](SECURITY.md)
