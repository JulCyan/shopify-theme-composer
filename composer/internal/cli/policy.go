package cli

import (
	"context"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
)

func (a *app) policy(ctx context.Context) (object, error) {
	o := dev.Options{Store: a.alias, Context: a.o.v("context"), Execute: a.o.bool("execute")}
	var pl dev.PolicyPlan
	var err error
	if a.o.name != "dev policy plan" {
		pl, err = dev.LoadPolicy(a.p, a.alias, a.o.v("plan"))
		if err != nil {
			return nil, err
		}
	}
	if a.o.name != "dev policy show" {
		if err = a.dependencies(ctx, false); err != nil {
			return nil, err
		}
		o.Tools = a.tools
		if a.o.name == "dev policy plan" {
			pl, err = dev.PlanPolicy(ctx, a.p, shopify.Client{}, o, a.o.add)
		} else {
			err = dev.ApplyPolicy(ctx, a.p, shopify.Client{}, o, pl)
		}
		if err != nil {
			return nil, err
		}
	}
	return object{"plan": pl.Digest, "plan_file": pl.File(), "target": pl.Target, "remote_owned_patterns": pl.StorePatterns,
		"maintenance_contexts":    pl.MaintenanceContexts,
		"maintenance_order":       []string{"保持所有共用 composer.yaml 的 dev 会话停止，用原配置独立观察待恢复运行。", "逐店为该店全部相关 context 生成计划、编辑配置、逐个 apply。", "所有店铺完成迁移后，按各自 store 和 context 重启 dev。"},
		"other_affected_contexts": pl.OtherContexts, "policy": pl, "remote_write": false, "publish": false}, nil
}
