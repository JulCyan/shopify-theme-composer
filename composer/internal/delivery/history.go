package delivery

import (
	"context"
	"errors"
	"fmt"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func (s scope) history(ctx context.Context, t runstate.Target, base, candidate string) (backfill.Inputs, error) {
	var out backfill.Inputs
	if !oid(base) || !oid(candidate) {
		return out, errors.New("Connector history requires two full commit IDs")
	}
	d, e := s.binding(ctx)
	if e != nil {
		return out, e
	}
	d.Head, e = s.remoteHead(ctx, d)
	if e != nil {
		return out, e
	}
	if d.Head != candidate {
		return out, fmt.Errorf("%w: candidate is not the current artifact branch head", ErrConflict)
	}
	if e = s.fetchHead(ctx, d); e != nil {
		return out, e
	}
	h, e := s.remoteHead(ctx, d)
	if e != nil || h != candidate {
		return out, errors.Join(ErrConflict, e)
	}
	observed, _, e := s.observe(ctx, t.ID)
	if e != nil || observed != t {
		return out, errors.Join(ErrConflict, e)
	}
	binding := fsutil.Hash([]byte(d.Remote + "\x00" + d.Endpoint + "\x00" + d.Branch))
	out.Origin = backfill.Origin{Kind: backfill.ConnectorHistory, Target: &observed, BaseRef: binding + "/" + base, Cursor: binding + "/" + h}
	return out, nil
}
func (svc Service) historyScope(ctx context.Context, o Options) (scope, runstate.Target, func() error, error) {
	s, e := svc.scope(o.Store, o.Context)
	if e != nil {
		return s, runstate.Target{}, nil, e
	}
	if s.p.Config.Digest() != svc.Project.Config.Digest() {
		return s, runstate.Target{}, nil, ErrConflict
	}
	o.Mode = "connector"
	id, e := s.id(o)
	if e != nil {
		return s, runstate.Target{}, nil, e
	}
	if e = s.dependency(ctx, o.Mode); e != nil {
		return s, runstate.Target{}, nil, e
	}
	unlock, e := runstate.AcquireLock(s.p, s.alias, s.context, id)
	if e != nil {
		return s, runstate.Target{}, nil, e
	}
	fresh, e := project.Load(s.p.ConfigRoot)
	if e != nil || fresh.Config.Digest() != s.p.Config.Digest() {
		unlock()
		return s, runstate.Target{}, nil, errors.Join(ErrConflict, e)
	}
	t, _, e := s.observe(ctx, id)
	if e != nil || t.Role != "unpublished" {
		unlock()
		return s, t, nil, errors.Join(ErrConflict, e)
	}
	return s, t, unlock, nil
}
func (svc Service) HistoryPlan(ctx context.Context, o Options, base, candidate string) (backfill.BackfillPlan, error) {
	s, t, unlock, e := svc.historyScope(ctx, o)
	if e != nil {
		return backfill.BackfillPlan{}, e
	}
	defer unlock()
	in, e := s.history(ctx, t, base, candidate)
	if e != nil {
		return backfill.BackfillPlan{}, e
	}
	return backfill.Plan(ctx, s.p, s.alias, in)
}
func (svc Service) HistoryApply(ctx context.Context, o Options, pl backfill.BackfillPlan) (backfill.ApplyResult, error) {
	var out backfill.ApplyResult
	if e := pl.ValidateScope(svc.Project, o.Store); e != nil {
		return out, e
	}
	if pl.Origin.Target == nil || pl.Origin.Kind != backfill.ConnectorHistory {
		return out, ErrConflict
	}
	if o.ThemeID != "" && o.ThemeID != pl.Origin.Target.ID || o.Context != "" && o.Context != pl.Origin.Target.Context {
		return out, ErrConflict
	}
	o.ThemeID = pl.Origin.Target.ID
	o.Context = pl.Origin.Target.Context
	s, t, unlock, e := svc.historyScope(ctx, o)
	if e != nil {
		return out, e
	}
	defer unlock()
	_, base, _ := strings.Cut(pl.Origin.BaseRef, "/")
	_, cursor, _ := strings.Cut(pl.Origin.Cursor, "/")
	in, e := s.history(ctx, t, base, cursor)
	if e != nil {
		return out, e
	}
	return backfill.Apply(ctx, s.p, s.alias, pl, in)
}
