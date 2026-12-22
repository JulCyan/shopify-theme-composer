package backfill

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io/fs"
	"path"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type snapshotFile struct {
	theme.File
	Content []byte `json:"content"`
}

type snapshot struct {
	Version int                     `json:"version"`
	Scope   string                  `json:"scope"`
	Store   string                  `json:"store"`
	Domain  string                  `json:"domain"`
	Ref     string                  `json:"ref"`
	Files   map[string]snapshotFile `json:"files"`
	Digest  string                  `json:"digest"`
	Seal    string                  `json:"seal"`
}

func stateDir(alias string) string { return path.Join(project.StateDir, "backfill", alias) }

func snapshotPath(alias, domain, ref string) string {
	return path.Join(stateDir(alias), "snapshots", fsutil.Hash([]byte(domain+"\x00"+ref))+".json")
}

func SaveSnapshot(ctx context.Context, p project.Project, store, ref string, tree theme.Tree) error {
	p, alias, sel, err := selectProject(p, store)
	if err != nil {
		return err
	}
	if strings.TrimSpace(ref) == "" || tree == nil {
		return errors.New("snapshot needs an explicit reference and file tree")
	}
	if err := theme.ValidateTree(tree); err != nil {
		return err
	}
	s := snapshot{Version: 1, Scope: scope(p), Store: alias, Domain: sel.Domain, Ref: ref, Files: make(map[string]snapshotFile, len(tree)), Digest: theme.RawDigest(tree)}
	for name, file := range tree {
		s.Files[name] = snapshotFile{File: file, Content: file.Bytes}
	}
	data, err := json.Marshal(s)
	if err != nil {
		return err
	}
	s.Seal = fsutil.Hash(data)
	data, err = json.Marshal(s)
	if err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	name := snapshotPath(alias, sel.Domain, ref)
	if err := fsutil.MkdirAll(p.Root, path.Dir(name), 0700); err != nil {
		return err
	}
	if err := fsutil.AtomicCreate(p.Root, name, data, 0600); !errors.Is(err, fs.ErrExist) {
		return err
	}
	old, err := fsutil.ReadFile(p.Root, name)
	if err != nil {
		return err
	}
	if !bytes.Equal(old, data) {
		return errors.New("snapshot reference already has different content")
	}
	return nil
}

func LoadSnapshot(ctx context.Context, p project.Project, store, ref string) (theme.Tree, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	p, alias, sel, err := selectProject(p, store)
	if err != nil {
		return nil, err
	}
	data, err := fsutil.ReadFile(p.Root, snapshotPath(alias, sel.Domain, ref))
	if err != nil {
		return nil, err
	}
	var s snapshot
	if err := decode(data, &s); err != nil {
		return nil, err
	}
	if s.Version != 1 || s.Scope != scope(p) || s.Store != alias || s.Domain != sel.Domain || s.Ref != ref || s.Files == nil {
		return nil, errors.New("snapshot does not match schema or requested scope")
	}
	seal := s.Seal
	s.Seal = ""
	payload, err := json.Marshal(s)
	if err != nil {
		return nil, err
	}
	if fsutil.Hash(payload) != seal {
		return nil, errors.New("snapshot payload checksum differs")
	}
	tree := make(theme.Tree, len(s.Files))
	for name, f := range s.Files {
		f.File.Bytes = f.Content
		tree[name] = f.File
	}
	if err := theme.ValidateTree(tree); err != nil {
		return nil, err
	}
	if theme.RawDigest(tree) != s.Digest {
		return nil, errors.New("snapshot tree digest differs")
	}
	return tree, nil
}

func decode(data []byte, v any) error { return fsutil.DecodeRecord(data, v) }

func DecodePlan(data []byte) (BackfillPlan, error) {
	var plan BackfillPlan
	if err := decode(data, &plan); err != nil {
		return BackfillPlan{}, err
	}
	if err := plan.verify(); err != nil {
		return BackfillPlan{}, err
	}
	return plan, nil
}

func (p BackfillPlan) verify() error {
	if p.Entries == nil || p.Schema != currentSchema && !(p.Version == 1 && p.Schema == 0) {
		return errors.New("unsupported or incomplete backfill plan")
	}
	if p.Schema == currentSchema && (p.Version != 0 || p.Theme == nil || p.Theme.Key == "" || p.Theme.Root == "" ||
		p.StoreAfter != "" || !fsutil.SHA256(p.Config) || !fsutil.SHA256(p.ArtifactAfter) || !fsutil.SHA256(p.SourceAfter) ||
		!fsutil.SHA256(p.Governance) || !fsutil.SHA256(p.Rules) ||
		(p.Origin.Kind == ConnectorHistory) != (p.History != nil)) {
		return errors.New("unsupported or incomplete backfill plan")
	}
	digest, err := p.checksum()
	if err != nil {
		return err
	}
	if digest != p.Digest {
		return errors.New("backfill plan payload checksum differs")
	}
	return nil
}
