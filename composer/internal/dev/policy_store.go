package dev

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
)

func policyTools(o Options) runstate.ToolVersions {
	if o.Tools.Composer != "" {
		return o.Tools
	}
	return runstate.LocalVersions()
}

func policyFile(store, digest string) string {
	return path.Join(project.StateDir, "dev", store, "policy-plans", digest+".json")
}
func (pl PolicyPlan) File() string { return policyFile(pl.Target.Store, pl.Digest) }

// LoadPolicy reads only the selected store's canonical plan file. Show remains
// available on either side of the edit, including when other options drift.
func LoadPolicy(p project.Project, store, selector string) (PolicyPlan, error) {
	var pl PolicyPlan
	alias, _, err := p.SelectStore(store)
	if err != nil {
		return pl, err
	}
	digest := selector
	if !fsutil.SHA256(digest) {
		name := selector
		if !filepath.IsAbs(name) {
			name = filepath.Join(p.Root, name)
		}
		name, err = fsutil.RelativeTo(p.Root, name)
		if err != nil {
			return pl, err
		}
		digest = strings.TrimSuffix(path.Base(name), ".json")
		if !fsutil.SHA256(digest) || name != policyFile(alias, digest) {
			return pl, errors.New("expected a digest or the selected store's managed policy plan path")
		}
	}
	data, err := fsutil.ReadFile(p.Root, policyFile(alias, digest))
	if err != nil {
		return pl, err
	}
	if err = fsutil.DecodeRecord(data, &pl); err != nil {
		return pl, err
	}
	s, err := selectScope(p, shopify.Client{}, Options{Store: alias, Context: pl.Target.Context, ExpectedTarget: &pl.Target})
	if err != nil {
		return pl, err
	}
	if digest != pl.Digest {
		return pl, errors.New("selected policy plan digest differs")
	}
	return pl, pl.validate(s)
}

func (pl PolicyPlan) validate(s scope) error {
	if pl.Version != 1 || pl.Digest != pl.checksum() || pl.Identity != s.identity || pl.Project != s.p.Config.Project || pl.Theme != s.p.Config.Theme || pl.AuthAlias != s.sel.AuthAlias || s.expected == nil || *s.expected != pl.Target {
		return ErrTargetChanged
	}
	if pl.BeforeConfig == pl.AfterConfig || pl.Producer.Go == "" || pl.Producer.Composer == "" {
		return errors.New("invalid policy plan")
	}
	for _, hash := range []string{pl.BeforeConfig, pl.AfterConfig, pl.Base, pl.BindingSeal, pl.Remote, pl.BeforeInputs.Source, pl.BeforeInputs.Owners, pl.BeforeInputs.Evaluation, pl.AfterInputs.Source, pl.AfterInputs.Owners, pl.AfterInputs.Evaluation} {
		if !fsutil.SHA256(hash) {
			return errors.New("invalid digest in policy plan")
		}
	}
	for _, pair := range [][2][]string{{pl.BeforeStore, pl.StorePatterns}, {pl.BeforeRules, pl.AfterRules}} {
		old, err := pathpolicy.New(pair[0])
		if err != nil {
			return err
		}
		next, err := pathpolicy.New(pair[1])
		if err != nil {
			return err
		}
		if old.SHA256() == next.SHA256() {
			return errors.New("policy plan contains no additional rules")
		}
		for _, rule := range old.Patterns() {
			if !slices.Contains(next.Patterns(), rule) {
				return errors.New("policy migration cannot release an existing remote-owned pattern")
			}
		}
	}
	return nil
}

func storePolicyRecord(p project.Project, name string, v any) error {
	data, err := json.Marshal(v)
	if err != nil {
		return err
	}
	if err = fsutil.MkdirAll(p.Root, path.Dir(name), 0700); err != nil {
		return err
	}
	if err = fsutil.AtomicCreate(p.Root, name, data, 0600); !errors.Is(err, fs.ErrExist) {
		return err
	}
	old, err := fsutil.ReadFile(p.Root, name)
	if err != nil {
		return err
	}
	if !bytes.Equal(old, data) {
		return fmt.Errorf("stored policy evidence differs at %s", name)
	}
	return nil
}

type policyReceipt struct {
	Version  int                   `json:"version"`
	Plan     string                `json:"plan"`
	Before   string                `json:"before_binding_sha256"`
	After    string                `json:"after_binding_sha256"`
	Executor runstate.ToolVersions `json:"executor"`
}

func (s scope) pendingPolicy() string { return path.Join(s.dir, "policy-pending.json") }
func (s scope) receiptFile(pl PolicyPlan) string {
	return path.Join(s.dir, "policy-receipts", pl.Digest+".json")
}
func (s scope) unpublishedPolicyFile(pl PolicyPlan, r *policyReceipt) string {
	data, _ := json.Marshal(r)
	return path.Join(s.dir, "policy-unpublished", pl.Digest, fsutil.Hash(data)+".json")
}

func (s scope) noPolicyTransition() error {
	data, err := fsutil.ReadFile(s.p.Root, s.pendingPolicy())
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	var receipt policyReceipt
	if err = fsutil.DecodeRecord(data, &receipt); err != nil {
		return err
	}
	return fmt.Errorf("finish dev policy apply --plan %s --execute before continuing", receipt.Plan)
}
func (s scope) readPolicyReceipt(name string, pl PolicyPlan) (*policyReceipt, error) {
	data, err := fsutil.ReadFile(s.p.Root, name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var r policyReceipt
	if err = fsutil.DecodeRecord(data, &r); err != nil {
		return nil, err
	}
	if r.Version != 1 || r.Plan != pl.Digest || r.Before != pl.BindingSeal || !fsutil.SHA256(r.After) || r.Executor.Composer == "" || r.Executor.Go == "" {
		return nil, errors.New("policy migration receipt differs from selected plan")
	}
	return &r, nil
}
func (s scope) clearPendingPolicy() error {
	if _, err := fsutil.Resolve(s.p.Root, s.pendingPolicy()); err != nil {
		return err
	}
	root, err := os.OpenRoot(s.p.Root)
	if err != nil {
		return err
	}
	defer root.Close()
	return root.Remove(s.pendingPolicy())
}
