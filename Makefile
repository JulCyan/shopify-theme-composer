# Shopify project shortcuts. Run the binary from the project directory.
GO ?= go
NAME := shopify-theme-composer
BIN := .composer/bin/$(NAME)
# Sub-makes and MAKEFLAGS assignments also have origin "command line".
# Inspect the incoming flags before choosing a shop or an external CLI.
# GNU Make 4.4 re-exports flags to $(shell). Reading during expansion of
# MAKEFLAGS uses the parent environment. Restore both settings immediately.
ifneq ($(filter demo check build theme-check explain dev store-init source adopt upgrade,$(MAKECMDGOALS)),)
ifeq ($(origin THEME),command line)
$(error THEME 不选择主题。请用 make tool 编译，再用 .composer/bin/shopify-theme-composer build --root 主题目录 --store 店铺别名)
endif
saved_overrides := $(MAKEOVERRIDES)
saved_gnu_flags := $(GNUMAKEFLAGS)
export GNUMAKEFLAGS = $(shell printf '%s\n' "$$MAKEFLAGS" "$$GNUMAKEFLAGS")
MAKEOVERRIDES = $(GNUMAKEFLAGS)
incoming := $(if $(findstring MAKEOVERRIDES,$(value MAKEFLAGS)),$(MAKEFLAGS),$(MAKEOVERRIDES))
MAKEOVERRIDES := $(saved_overrides)
GNUMAKEFLAGS := $(saved_gnu_flags)
inherited_args := $(foreach key,STORE FILE FROM BASE COMPOSER,\
    $(filter $(key)=% $(key):% $(key)+=% $(key)?=% $(key)!=%,$(incoming)))
ifneq ($(strip $(inherited_args)),)
$(error 请清除继承的主题参数并在本次命令显式指定。只编译工具请用 make tool)
endif
endif
export STORE FILE FROM BASE COMPOSER
.DEFAULT_GOAL := help
.PHONY: help demo check build theme-check explain dev store-init source adopt upgrade tool cli select test-tool test race vet cross smoke verify template-test source-test bench-test shopify-cli release
help:
	@printf '%s\n' 'Shopify Theme Composer' '  make demo                       构建两家样例店，查看首页差异' '  theme/ 原版 → overlays/ 共享定制 → stores/ 各店 JSON' '  make source                     核对原版与共享数据来源' '  make check STORE=alpha           检查本店' '  make build STORE=alpha           生成 dist/alpha/' '  make explain STORE=alpha FILE=templates/index.json' '  make store-init STORE=alpha      预演补店' '  make dev STORE=alpha             本地预检，不连接店铺' '  make theme-check STORE=alpha     检查实际产物，需要 Shopify CLI' '  make adopt FROM=../theme         预演首次接入' '  make upgrade BASE=../old FROM=../new   预演升级' '  make tool / test-tool / verify   工具与本地验证'
tool:
	@test ! -L .composer && test ! -L .composer/bin && test ! -L $(BIN) || { echo '拒绝通过链接写入工具' >&2; exit 1; }
	@GOWORK=off $(GO) -C composer build -trimpath -buildvcs=false -o ../$(BIN) ./cmd/$(NAME)
ifneq ($(origin COMPOSER),command line)
override COMPOSER := ./$(BIN)
cli: tool
else
cli:
	@test -f "$$COMPOSER" && test -x "$$COMPOSER" || { echo 'COMPOSER 须为可执行文件的路径' >&2; exit 2; }
endif
select:
	@test "$(origin STORE)" = "command line" && test -n "$$STORE" || { echo '请显式指定 STORE=店铺别名' >&2; exit 2; }
demo: cli
	@"$$COMPOSER" demo
check: select cli
	@"$$COMPOSER" check --store "$$STORE"
ifeq ($(origin STORE),command line)
build: select cli
	@"$$COMPOSER" build --store "$$STORE"
else
build: tool
	@echo '已编译工具。请迁至 make tool。构建主题用 make build STORE=alpha。'
endif
theme-check: select cli
	@"$$COMPOSER" theme-check --store "$$STORE"
explain: select cli
	@"$$COMPOSER" explain --store "$$STORE" --file "$$FILE"
dev: select cli
	@"$$COMPOSER" dev preflight --store "$$STORE"
store-init: select cli
	@"$$COMPOSER" store init --store "$$STORE"
source: cli
	@"$$COMPOSER" source
adopt: cli
	@"$$COMPOSER" adopt --from "$$FROM"
upgrade: cli
	@"$$COMPOSER" upgrade --base "$$BASE" --from "$$FROM"
test test-tool:
	GOWORK=off $(GO) -C composer test -count=1 -p 1 ./...
race:
	GOWORK=off $(GO) -C composer test -race -count=1 -p 1 ./...
vet:
	GOWORK=off $(GO) -C composer vet ./...
cross:
	GOOS=windows GOARCH=amd64 CGO_ENABLED=0 $(GO) -C composer build -trimpath -buildvcs=false -o ../$(BIN)-windows-amd64.exe ./cmd/$(NAME)
smoke: tool
	$(GO) -C composer test -p 1 ./internal/cli -run 'TestCommandContracts|TestInitConflictListsOnlyPlannedInputs|TestStoreInitSecondEditorSave'
template-test:
	python3 -B tests/template/experience.py
source-test:
	python3 -B tests/template/public_source_test.py
	python3 -B tests/template/maintenance.py
ifneq ($(wildcard scripts/sync.py),)
	python3 -B tests/template/maintainer.py
	python3 -B tests/template/sync.py
.PHONY: preset-test
preset-test:
	python3 -B tests/template/presets.py
endif
bench-test:
	cd composer && python3 -B benchmarks/selftest.py && python3 -B benchmarks/dev_feedback_test.py && python3 -B benchmarks/native_transport_test.py
shopify-cli:
	cd composer && python3 -B scripts/shopify_cli.py
release:
	python3 -B scripts/release.py
verify:
	$(MAKE) test-tool
	$(MAKE) race
	$(MAKE) vet
	$(MAKE) bench-test
	$(MAKE) template-test
	$(MAKE) source-test
