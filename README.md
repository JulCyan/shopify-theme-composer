# Shopify Theme Composer

**多家 Shopify 店铺共用一套主题代码，各自维护页面布局、文案和设置。**

两家店的公告栏要一起换样式，改一个 Liquid 文件就够了。只有甲店要改配送文案，就改甲店的首页 JSON。Composer 将共享代码和单店配置组合成完整的 Shopify 主题，供各店独立检查、预览和部署。

[运行示例](#先看两家店的差异) · [接入已有主题](#接入已有主题) · [主题开发手册](docs/README.md) · [独立 CLI](composer/README.md) · [贡献指南](CONTRIBUTING.md)

## 先看两家店的差异

准备 **Go 1.25+** 和 **GNU Make**。首次编译会下载缺少的 Go 依赖。示例在本地运行，无需 Shopify 账号或 Shopify CLI。

```sh
git clone https://github.com/JulCyan/shopify-theme-composer.git
cd shopify-theme-composer
make demo
```

也可以下载 ZIP，解压后在根目录运行 `make demo`。仓库内置示例主题 **Folio**，无需初始化。两家店共用同一个公告栏，显示的文字和位置各不相同。

| 店铺 | 首页从上到下 | 编辑这里 | 构建结果 |
|---|---|---|---|
| `alpha` | **周末配送** → 封面 | [alpha 首页](stores/alpha/templates/index.json) | `dist/alpha/` |
| `beta` | 封面 → **到店自取** | [beta 首页](stores/beta/templates/index.json) | `dist/beta/` |

打开 [alpha 首页](stores/alpha/templates/index.json)，把 `sections.store_message.settings.message` 改成「周六配送」，再运行一次 `make demo`。终端会显示新文案，beta 仍显示「到店自取」。想把公告移到封面下方，交换同一个文件里 `order` 数组的两个元素即可。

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

假设你的主题放在仓库旁的 `my-theme/`，里面能直接看到 `layout/theme.liquid` 和 `config/settings_schema.json`。从本仓库根目录运行以下命令，将它导入新建的 `storefront/`，保留原件。

```sh
make tool
.composer/bin/shopify-theme-composer init --from ../my-theme --root ../storefront
.composer/bin/shopify-theme-composer build --root ../storefront --store alpha
```

第一家店的主题在 `../storefront/dist/alpha/`。`alpha` 是本地别名。添加第二家店前，先把第一家店独有的设置和页面留在它自己的目录里，再按[接入指南](docs/guides/adopt.md)确认哪些数据可以共享。真实店铺的配置和数据请保存在私有工程。

每份 [composer.yaml](composer.yaml) 管理一套主题和它的店铺。`source` 指定原版目录，默认是 `theme/`，已有的 [`src/` 配置](composer/docs/migration-v2.md#已有-v2-工程的原版目录)也能继续用。管理另一套主题时，给它单独的配置，用 `--root` 指向对应工程即可。

<details>
<summary>只想安装命令行工具？</summary>

有 Go 1.25+ 就可以直接安装，无需克隆仓库或安装 Make。确保 Go 的可执行文件目录在 `PATH` 中。

```sh
go install github.com/JulCyan/shopify-theme-composer/composer/cmd/shopify-theme-composer@main
shopify-theme-composer init --root my-storefront
shopify-theme-composer build --root my-storefront --store alpha
```

上面的命令创建一个单店 Folio 工程。要导入自己的主题，在 `init` 命令后加 `--from` 和主题目录。详见[独立 CLI](composer/README.md)。

</details>

## 日常开发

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
