# Patch 治理

主题按照共享 `theme/`、公共 `overlays/` 和 `stores/<alias>/` 组合。店铺层只允许受支持的店铺 JSON；它不能接管共享 Liquid、assets 或 settings schema。每个实际产物路径有唯一 owner。

`overlays/manifest.json` 控制公共文件的选择和店铺范围。新增且不与源码碰撞的文件可以作为 additive 定制。替换源码文件或直接修改源码需要登记 patch，不能仅靠文件覆盖顺序决定结果。

```sh
shopify-theme-composer patch list --store alpha
shopify-theme-composer patch check --store alpha --json
```

初始清单为空时，`patch list` 没有可查看的 ID。已有登记项时，从列表中选择实际 ID 赋给 `id`，再运行 `shopify-theme-composer patch show --store alpha --id "$id"`。工程使用其它店铺别名时，请一并替换 `alpha`。

请保留可信原版提交，按实际的 `source` 路径审阅 Git 差异和未跟踪的文件。`patch check` 通过只表示登记项检查通过。未登记且没有标记的原版直改仍可能进入多家店铺的构建。

这些命令只读取本地工程，输出声明、适用店铺、选择状态、实际状态、anchors 与审阅诊断。修改 patch 是对项目治理文件的普通 Git 修改；CLI 不伪造审核人或审核结果。`patch check` 阻断时仍返回完整 evaluation。

## 注册与审阅

registry v2 的每条 patch 包含：

|字段|作用|
|---|---|
|id、declaredState|稳定标识，active 或 retired|
|placement|overlay-replacement 或 direct-src|
|scope|stores 列表或 allStores；必须与实际选择一致|
|changes|每条路径的 oldVendor 与 currentPatched anchors|
|reason、risk、exitCondition|变更原因、风险和退出条件|
|validationEvidence|审阅证据路径及 SHA-256|

oldVendor 使用完整 Git commit ID 与 Git 根相对的 treePath，原版目录以 `source` 为准（示例用 `theme`）；嵌套主题需包含其主题目录前缀。currentPatched 使用完整 Git blob ID。两端还要保存原始内容 SHA-256。不要用分支名、短提交 ID 或当前文件 hash 替代不可变锚点。

审阅文件放在主题内专用目录，例如 `reviews/<patch-id>/review.json`。将脱敏后的必要证据与 patch 一起提交，方便在独立克隆中复核。review 需绑定 patch ID、审过的 vendor/payload hash、payload locator、验证证据、reviewer 和 UTC reviewedAt。验证种类可为 test、theme-check、behavior-smoke、design-review、readback 或 other，并引用有 hash 的实际证据。只有写了字段而没有匹配的证据，不会自动变成 ready。

修改 payload、基础版本、scope、selection 或证据后重新运行 `patch check`。部分选择、跨主题 anchor、重复 owner、vendor 漂移、内容漂移和过期审阅会阻断。输出中 `ready`、`review-required`、`invalid` 表示 evaluator 的结论；declaredState 只是声明。

`patch show --id <标识> --store alpha --json` 的 `effective_owners` 给出该 patch 涉及路径的预计最终归属。即使 patch 被选中，店铺 JSON 仍可能成为最终内容来源。预检被阻断时无法给出最终归属，列表为空。

## 完整示例：只为 alpha 添加一段文字

需要已安装 Composer、Git 和 Python 3。下面在新目录中使用 Composer 内置的原创 Folio 示例，不依赖工具源码或安装包中的示例路径。使用自己的主题时，在 init 命令后加 `--from /path/to/theme`。本例只执行本地命令；这是独立演练目录，不会改写你已有的主题工程。

```sh
shopify-theme-composer init --root composer-patch-demo
cd composer-patch-demo
shopify-theme-composer source
```

检查上一步列出的 JSON 是否都能给两家店使用。下面的摘要仅对应本版未经修改的 Folio。导入其他主题或改过原版时，先把专属数据移至店铺层，恢复共享原版。再次执行 `source`，核对后用实际摘要替换下方 `shared_data_sha256` 的值。

```sh
cat > composer.yaml <<'YAML'
version: 2
project: patch-demo
theme:
  key: storefront
  root: .
  shared_data_sha256: 23f170bc04560bb7f6a0e0d8fcd1e9e8db8ddc68dc37bb33f8830483aadfc89a
source: theme
stores:
  alpha:
    domain: alpha.myshopify.com
  beta:
    domain: beta.myshopify.com
YAML

git init
git add theme composer.yaml overlays stores COMPOSER.md COMPOSER-PATCHES.md
if test -f FOLIO-LICENSE.txt; then git add FOLIO-LICENSE.txt; fi
git commit -m "feat(theme): 保存主题 vendor 基线"
```

Git 使用你已有的提交身份与校验。若新环境未配置身份，按 Git 的提示在这个示例工程配置 `user.name` 和 `user.email` 后再提交。空 `stores/<alias>` 可以用于只读取共享层的构建；要启用新增店铺的 Editor 回流，先按工程内 `COMPOSER.md` 准备该店初始 JSON。本例验证 Liquid patch 的范围与审阅。

先创建候选修改。此时 `theme` 保持 vendor 原文，替换文件位于 `overlays`。两个 marker 必须各出现一次、顺序正确，ID 与 registry 中一致。

```sh
python3 - <<'PY'
from pathlib import Path

vendor = Path("theme/layout/theme.liquid").read_bytes()
addition = (
    b"{% comment %}composer-patch:alpha-layout-banner:begin{% endcomment %}\n"
    b'<p data-composer-example="alpha">Example customization</p>\n'
    b"{% comment %}composer-patch:alpha-layout-banner:end{% endcomment %}\n"
)
assert vendor.count(b"</body>") == 1
target = Path("overlays/layout/theme.liquid")
target.parent.mkdir(parents=True, exist_ok=True)
target.write_bytes(vendor.replace(b"</body>", addition + b"</body>"))
PY

git diff --no-index -- theme/layout/theme.liquid overlays/layout/theme.liquid
```

`git diff --no-index` 的退出码 1 表示看到了差异。审阅这段实际差异及其店铺范围；确认接受后，填写你的实际审阅标识，再执行下段登记。脚本会执行 marker、原文保留和 vendor 基线一致性断言，将这些断言的结果写成验证证据，并把你确认的 review 绑定到准确的 Git 对象与 SHA-256。此证据仅表示这些本地断言和本次人工审阅，不表示执行过 Theme Check 或远端视觉验收。

```sh
export PATCH_REVIEWER="实际审阅人"
python3 - <<'PY'
from datetime import datetime, timezone
from pathlib import Path
import hashlib
import json
import os
import subprocess

def sha(body):
    return hashlib.sha256(body).hexdigest()

def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")

def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", *args])

reviewer = os.environ["PATCH_REVIEWER"].strip()
assert reviewer and reviewer != "实际审阅人", "请填写完成本次审阅的实际标识"
patch_id = "alpha-layout-banner"
path = "layout/theme.liquid"
vendor = Path("theme", path).read_bytes()
payload = Path("overlays", path).read_bytes()
revision = git("rev-parse", "HEAD").decode().strip()
assert git("show", revision + ":theme/" + path) == vendor
addition = (
    b"{% comment %}composer-patch:alpha-layout-banner:begin{% endcomment %}\n"
    b'<p data-composer-example="alpha">Example customization</p>\n'
    b"{% comment %}composer-patch:alpha-layout-banner:end{% endcomment %}\n"
)
assert payload == vendor.replace(b"</body>", addition + b"</body>")
for suffix in ("begin", "end"):
    assert payload.count(("composer-patch:" + patch_id + ":" + suffix).encode()) == 1
oid = git("hash-object", "-w", "overlays/" + path).decode().strip()
locator = {"kind": "git-blob", "objectId": oid}
directory = "reviews/" + patch_id
validation_path = directory + "/validation.json"
review_path = directory + "/review.json"
write_json(validation_path, {
    "check": "marker-and-vendor-preservation", "result": "pass", "path": path,
    "vendor_sha256": sha(vendor), "payload_sha256": sha(payload),
})
write_json(review_path, {
    "schemaVersion": 2, "patchId": patch_id, "result": "approved",
    "reviewedVendorHashes": {path: sha(vendor)},
    "reviewedPayloadLocators": {path: locator},
    "reviewedPayloadHashes": {path: sha(payload)},
    "validations": [{"kind": "test", "evidence": {
        "path": validation_path, "sha256": sha(Path(validation_path).read_bytes()),
    }, "result": "pass"}],
    "reviewer": reviewer,
    "reviewedAt": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
})
write_json("overlays/manifest.json", {
    "version": 2, "id": "alpha-selection", "includeMode": "selected",
    "includes": [path], "excludes": [], "stores": ["alpha"], "allStores": False,
})
write_json("overlays/patches.json", {"version": 2, "patches": [{
    "id": patch_id, "declaredState": "active", "placement": "overlay-replacement",
    "scope": {"stores": ["alpha"], "allStores": False},
    "reason": "仅为 alpha 增加示例文字", "risk": "low",
    "changes": [{"path": path,
        "oldVendor": {"locator": {"kind": "git-object", "revision": revision,
                                  "treePath": "theme/" + path}, "sha256": sha(vendor)},
        "currentPatched": {"locator": locator, "sha256": sha(payload)},
    }],
    "validationEvidence": [{"path": review_path, "sha256": sha(Path(review_path).read_bytes())}],
    "exitCondition": "移除示例文字时退休此 patch",
}]})
PY

shopify-theme-composer patch show --store alpha --id alpha-layout-banner --json
shopify-theme-composer patch check --store alpha --json
shopify-theme-composer patch show --store beta --id alpha-layout-banner --json
shopify-theme-composer build --store alpha
shopify-theme-composer build --store beta

python3 - <<'PY'
from pathlib import Path
assert Path("dist/alpha/layout/theme.liquid").read_bytes() == Path("overlays/layout/theme.liquid").read_bytes()
assert Path("dist/beta/layout/theme.liquid").read_bytes() == Path("theme/layout/theme.liquid").read_bytes()
PY

git add composer.yaml overlays reviews
git commit -m "feat(patch): 登记 alpha 示例文字及审阅证据"
```

alpha 的 assessment 应为 `applicable=true`、`selected=true`、`effectiveState=ready`；beta 为 `applicable=false`、`selected=false`，其产物保持 vendor 内容。`patch show` 是只读检查，`materialized=false` 不代表构建失败。只有该次物化的报告才能描述已物化状态。

`manifest.stores` 决定哪些店选择 overlay，`patch.scope` 决定哪些店允许应用 patch。这是两个独立条件。若将 manifest 的 stores 扩为 alpha/beta，beta 可以显示 `selected=true`，但仍因 `applicable=false` 保留 vendor。若临时排除唯一文件，请用 `includeMode="all"`、`includes=[]`、`excludes=["layout/theme.liquid"]`；selected 模式要求 includes 非空。

### 验证未审阅漂移会阻断

以下仅给刚创建的示例 overlay 追加一段临时注释。`patch check` 应退出 3，显示 `review-required` 和 `payload_content_drift`；build 也应失败，并保留前次 `dist/alpha`。

有适用于本店的 `review-required` 时，可在批准前用 `--review-intent` 写明审阅目的并生成本地副本。输出固定在 `.composer/review/<店铺>/<运行 ID>/`，`deliverable=false`，不改变正式产物、审阅状态和远端。不得搭配 `--out`。无适用待审项或存在无效证据时会拒绝。

```sh
python3 - <<'PY'
from pathlib import Path
path = Path("overlays/layout/theme.liquid")
path.write_bytes(path.read_bytes() + b"\n{% comment %}unreviewed-demo{% endcomment %}\n")
PY
shopify-theme-composer patch check --store alpha --json
shopify-theme-composer build --store alpha
shopify-theme-composer build --store alpha --review-intent "核对待审注释"

python3 - <<'PY'
from pathlib import Path
import subprocess
reviewed = subprocess.check_output(["git", "--no-replace-objects", "show", "HEAD:overlays/layout/theme.liquid"])
assert Path("dist/alpha/layout/theme.liquid").read_bytes() == reviewed
path = Path("overlays/layout/theme.liquid")
suffix = b"\n{% comment %}unreviewed-demo{% endcomment %}\n"
body = path.read_bytes()
assert body == reviewed + suffix
path.write_bytes(body[:-len(suffix)])
PY
shopify-theme-composer patch check --store alpha --json
shopify-theme-composer build --store alpha
```

更新 vendor 或正式修改 payload 时，应重新审阅、更新对应不可变 anchor 和验证证据，再登记新的 review。不要仅修改 SHA 字段来让漂移检查通过。提交 overlay 文件使 currentPatched blob 能随 Git clone 保留；提交 review 及其嵌套证据使另一位维护者可复验同一结论。

## 动态文件保护

在 composer.yaml 中用 `remote_owned_patterns` 指定交由 Shopify 或应用管理的路径。例如 `assets/app-*`、`templates/app/**`。匹配文件不进入 Composer 上传或回流，也不能被 patch 接管。项目与店铺规则取保护并集；更改规则会使旧冻结计划失效。
