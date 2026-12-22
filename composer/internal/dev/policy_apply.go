package dev

import (
	"context"
	"errors"
	"fmt"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

var ErrPolicyDrift = errors.New("development policy plan drift")

func ApplyPolicy(ctx context.Context, p project.Project, c shopify.Client, o Options, pl PolicyPlan) error {
	if !o.Execute {
		return errors.New("policy migration requires --execute")
	}
	if o.Context != "" && o.Context != pl.Target.Context || o.ExpectedTarget != nil && *o.ExpectedTarget != pl.Target {
		return ErrTargetChanged
	}
	o.Context, o.ExpectedTarget = pl.Target.Context, &pl.Target
	s, err := selectScope(p, c, o)
	if err != nil {
		return err
	}
	if err = pl.validate(s); err != nil {
		return err
	}
	configLease, err := runstate.DevelopmentConfigLease(p, false)
	if err != nil {
		if errors.Is(err, runstate.ErrLocked) {
			return errors.Join(ErrPolicyMaintenance, err)
		}
		return err
	}
	defer configLease.Close()
	unlock, err := runstate.AcquireLock(p, s.store, s.context, "")
	if err != nil {
		return err
	}
	defer unlock()
	release, err := s.lockPolicyTarget(pl.Target)
	if err != nil {
		return err
	}
	defer release()
	// Reload under both leases. Reverse the one allowed field in memory to
	// verify the original complete config without presenting it as current.
	s, err = selectScope(p, c, o)
	if err != nil {
		return err
	}
	if s.p.Config.Digest() != pl.AfterConfig || !slices.Equal(s.policy.Patterns(), pl.AfterRules) || !slices.Equal(s.sel.RemoteOwnedPatterns, pl.StorePatterns) || policyConfig(s.p, s.store, pl.BeforeStore).Digest() != pl.BeforeConfig {
		return fmt.Errorf("%w: composer.yaml must match the planned store-only policy change", ErrPolicyDrift)
	}
	old, err := pathpolicy.New(append(slices.Clone(s.p.Config.RemoteOwnedPatterns), pl.BeforeStore...))
	if err != nil {
		return err
	}
	if !slices.Equal(old.Patterns(), pl.BeforeRules) {
		return fmt.Errorf("%w: old effective policy differs", ErrPolicyDrift)
	}
	pending, err := s.readPolicyReceipt(s.pendingPolicy(), pl)
	if err != nil {
		return err
	}
	done, err := s.readPolicyReceipt(s.receiptFile(pl), pl)
	if err != nil {
		return err
	}
	if done != nil {
		b, err := s.readBinding(s.policy.SHA256())
		if err != nil {
			return err
		}
		if b.PolicyPlan != pl.Digest || b.Target != pl.Target {
			return errors.New("completed policy plan belongs to an earlier binding")
		}
		if err = s.verifyPolicyIdle(ctx, b); err != nil {
			return err
		}
		// Normal synchronization may advance Base after publication. Rebuild
		// the original idle binding to verify the receipt's exact seal.
		published := b
		published.Base, published.Sent = pl.Base, nil
		if done.After != published.checksum() {
			return errors.New("completed policy receipt differs from the published binding")
		}
		if _, err = s.observe(ctx); err != nil {
			return err
		}
		if pending != nil {
			if *done != *pending || b.Seal != pending.After {
				return errors.New("inconsistent completed policy receipt")
			}
			return s.clearPendingPolicy()
		}
		return nil
	}
	b, err := s.readBinding(old.SHA256())
	switched := false
	if err != nil && pending != nil {
		// The switch can be durable before its completion receipt is written.
		// Only this exact planned generation/seal may complete that window.
		b, err = s.readBinding(s.policy.SHA256())
		switched = err == nil && b.PolicyPlan == pl.Digest && b.Seal == pending.After
	}
	if err != nil {
		return err
	}
	if b.Target != pl.Target || b.Base != pl.Base || !switched && b.Seal != pl.BindingSeal {
		return fmt.Errorf("%w: binding changed since policy plan", ErrPolicyDrift)
	}
	if switched {
		// Publication is complete. A merchant may have saved another remote edit
		// before recovery. Confirm the same target and exact published binding.
		if _, err = s.observe(ctx); err != nil {
			return err
		}
		return s.finishPolicy(pl, *pending)
	}
	if pending != nil {
		next := b
		next.Rules, next.PolicyPlan = s.policy.SHA256(), pl.Digest
		if next.checksum() != pending.After {
			return errors.New("prepared policy binding differs")
		}
		// A stopped attempt whose exact old seal is still present never published.
		// Retain that fact, then restart preflight. If inputs drifted, the operator
		// can restore the old config and replan without undoing an Editor save.
		if err = storePolicyRecord(s.p, s.unpublishedPolicyFile(pl, pending), *pending); err != nil {
			return err
		}
		if err = s.clearPendingPolicy(); err != nil {
			return err
		}
	}
	if err = s.verifyPolicyIdle(ctx, b); err != nil {
		return err
	}
	saved, err := backfill.LoadSnapshot(ctx, s.p, s.store, s.ref(pl.Target.ID, "policy", pl.Remote))
	if err != nil {
		return err
	}
	if theme.RawDigest(saved) != pl.Remote {
		return errors.New("frozen policy observation differs")
	}
	remote, err := s.observePolicy(ctx, false)
	if err != nil {
		return err
	}
	if remote != pl.Remote {
		return fmt.Errorf("%w: remote theme changed since policy plan", ErrPolicyDrift)
	}
	before, err := s.policyInputs(ctx, pl.BeforeRules)
	if err != nil {
		return err
	}
	after, err := s.policyInputs(ctx, pl.AfterRules)
	if err != nil {
		return err
	}
	if before != pl.BeforeInputs || after != pl.AfterInputs {
		return fmt.Errorf("%w: source or ownership changed since policy plan", ErrPolicyDrift)
	}
	if _, err = selectScope(p, c, o); err != nil {
		return err
	}
	if err = ctx.Err(); err != nil {
		return err
	}
	b.Rules, b.PolicyPlan = s.policy.SHA256(), pl.Digest
	receipt := policyReceipt{1, pl.Digest, pl.BindingSeal, b.checksum(), policyTools(o)}
	if err = storePolicyRecord(s.p, s.pendingPolicy(), receipt); err != nil {
		return err
	}
	if err = s.saveBinding(b); err != nil {
		return err
	}
	return s.finishPolicy(pl, receipt)
}

func (s scope) finishPolicy(pl PolicyPlan, receipt policyReceipt) error {
	if err := storePolicyRecord(s.p, s.receiptFile(pl), receipt); err != nil {
		return err
	}
	return s.clearPendingPolicy()
}
