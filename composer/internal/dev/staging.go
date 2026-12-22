package dev

import (
	"context"
	"encoding/json"
	"errors"
	"path"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

var ErrTargetChanged = errors.New("development target identity changed")

type sentVersion struct {
	Run     string `json:"run_id"`
	Intent  string `json:"intent_sha256,omitempty"`
	Content string `json:"content"`
	Before  string `json:"before,omitempty"`
}

func (b binding) checksum() string {
	b.Seal = ""
	data, _ := json.Marshal(b)
	return fsutil.Hash(data)
}
func (s scope) saveBinding(b binding) error {
	b.Seal = b.checksum()
	data, err := json.Marshal(b)
	if err != nil {
		return err
	}
	return fsutil.AtomicWrite(s.p.Root, path.Join(s.dir, "binding.json"), data, 0600)
}
func (s scope) saveBase(ctx context.Context, b *binding, base theme.Tree) error {
	b.Base = theme.RawDigest(base)
	if err := s.saveTree(ctx, s.ref(b.Target.ID, "base", b.Base), base); err != nil {
		return err
	}
	return s.saveBinding(*b)
}
func contentID(files theme.Tree, k string) string {
	f, ok := files[k]
	if !ok {
		return "absent"
	}
	digest, err := theme.FileSemanticDigest(k, f.Bytes)
	if err != nil {
		return theme.FileDigest(f.Bytes)
	}
	return digest
}

// Only a successfully staged managed value may later be recognized as ours.
// Older in-flight versions remain identifiable until they are acknowledged.
func (s scope) recordSent(target runstate.Target, run, k string, files, observed theme.Tree) error {
	b, err := s.binding()
	if err != nil {
		return err
	}
	if b.Target != target {
		return ErrTargetChanged
	}
	versions := b.Sent[k]
	// When nothing is in flight, mirroring the last readback into the runtime
	// needs no acknowledgement. An intervening staged value can still arrive.
	if len(versions) == 0 && equal(files, observed, k) {
		return nil
	}
	if b.Sent == nil {
		b.Sent = map[string][]sentVersion{}
	}

	v := sentVersion{Run: run, Content: contentID(files, k)}
	if len(versions) > 0 && versions[len(versions)-1] == v {
		return nil
	}
	b.Sent[k] = append(versions, v)
	return s.saveBinding(b)
}

func explicitUpload(queue []sentVersion) bool {
	return slices.ContainsFunc(queue, func(v sentVersion) bool { return v.Before != "" })
}

// Compare actual independent readback to the ordered, target-bound staging
// witnesses. Native renderer writes can arrive in sequence. An explicit
// transport conflict keeps its witnesses for independent recovery.
func acknowledge(b *binding, base, remote theme.Tree) bool {
	changed := false
	for k, versions := range b.Sent {
		observed := contentID(remote, k)
		first := slices.IndexFunc(versions, func(v sentVersion) bool { return v.Content == observed })
		// Explicit writes settle in send order. A third value or a later
		// queued value cannot rule out a delayed earlier write.
		explicit := explicitUpload(versions)
		if explicit && first != 0 {
			continue
		}
		unchanged := equal(base, remote, k)
		// A repeated observation can settle a legacy equal-valued prefix, but
		// cannot show that any intervening, different content has arrived.
		if unchanged && (first != 0 || explicit) {
			continue
		}
		changed = true
		if first >= 0 {
			if !unchanged {
				choose(base, remote, k)
			}
			// Multiple runs can stage one content transition. Settle the
			// earliest matching group, keeping any later return to this value.
			end := first + 1
			for end < len(versions) && versions[first].Before == "" && versions[end].Before == "" && versions[end].Content == observed {
				end++
			}
			if end < len(versions) {
				b.Sent[k] = versions[end:]
				continue
			}
		}
		delete(b.Sent, k)
	}
	return changed
}
