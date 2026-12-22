package cli

import (
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/delivery"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
)

func TestFailureCategories(t *testing.T) {
	for _, test := range []struct {
		err    error
		code   string
		exit   int
		action string
	}{
		{delivery.ErrPushGate, "git_push_gate", 4, "允许执行"},
		{delivery.ErrConfiguredPrePush, "git_configured_pre_push", 4, "原生 Git"},
		{delivery.ErrDependency, "git_dependency", 4, "2.42"},
		{dev.ErrReviewBaseline, "baseline_review", 3, "创建记录"},
		{&dev.BaselineMismatch{}, "baseline_review", 3, "两份快照"},
		{shopify.ErrPermission, "permission", 5, "权限"},
		{shopify.ErrAuthentication, "authentication", 5, "登录"},
		{shopify.ErrStorefrontSession, "storefront_session", 5, "storefront"},
		{shopify.ErrStorefrontPassword, "storefront_password", 5, "交互式提示"},
		{shopify.ErrInteractionRequired, "interactive_setup", 5, "官方 Shopify CLI"},
		{errors.Join(context.Canceled, delivery.ErrPushGate), "interrupted", 130, "status"},
	} {
		got := problem(test.err, "test")
		if got.code != test.code || got.exit != test.exit || !strings.Contains(got.message+got.next, test.action) {
			t.Fatalf("%s: %#v", test.code, got)
		}
	}
}
