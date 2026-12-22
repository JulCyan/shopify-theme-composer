package project

import (
	"fmt"
	"os"
	"path/filepath"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

// View resolves a project from its config or nested theme root. Store
// paths and policies are derived from the same validated project model.
type View struct {
	Project Project
	Context themecontext.Context
	stores  map[string]StoreView
}

type StoreView struct {
	ID, ShopifyStore, OverlayPath string
	RemotePolicy                  pathpolicy.Policy
	Context                       themecontext.Context
}

func LoadView(root string) (View, error) {
	absolute, err := filepath.Abs(root)
	if err != nil {
		return View{}, err
	}
	for {
		info, statErr := os.Lstat(filepath.Join(absolute, ConfigName))
		if statErr == nil {
			if !info.Mode().IsRegular() {
				return View{}, fmt.Errorf("%s must be a regular file", ConfigName)
			}
			break
		}
		if !os.IsNotExist(statErr) {
			return View{}, statErr
		}
		parent := filepath.Dir(absolute)
		if parent == absolute {
			return View{}, fmt.Errorf("%s not found from %s", ConfigName, root)
		}
		absolute = parent
	}
	p, err := Load(absolute)
	if err != nil {
		return View{}, err
	}
	context, err := p.ThemeContext()
	if err != nil {
		return View{}, err
	}
	cfg := View{Project: p, Context: context, stores: make(map[string]StoreView, len(p.Config.Stores))}
	for id, s := range p.Config.Stores {
		policy, err := p.RemotePolicy(id)
		if err != nil {
			return View{}, err
		}
		cfg.stores[id] = StoreView{ID: id, ShopifyStore: s.Domain, OverlayPath: s.Data, RemotePolicy: policy, Context: context}
	}
	return cfg, nil
}

func (v View) Store(id string) (StoreView, bool) {
	s, ok := v.stores[id]
	return s, ok
}
