// Package starter owns the immutable resources for offline initialization.
package starter

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"embed"
	"errors"
	"fmt"
	"io/fs"
	"sync"
)

//go:embed folio.zip
var archive []byte

//go:embed docs/*.md LICENSE
var documents embed.FS

func Documents() fs.FS { return documents }

const FolioSHA256 = "c068db12752cc477b56a7fd184fb66c41105d0444742c5100e277ecfa64a9f44"

var Folio = sync.OnceValues(func() (fs.FS, error) {
	if fmt.Sprintf("%x", sha256.Sum256(archive)) != FolioSHA256 {
		return nil, errors.New("bundled Folio checksum mismatch")
	}
	z, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		return nil, err
	}
	seen := make(map[string]bool)
	var total uint64
	for _, entry := range z.File {
		if !fs.ValidPath(entry.Name) || !entry.Mode().IsRegular() || entry.UncompressedSize64 > 8<<20 || seen[entry.Name] {
			return nil, fmt.Errorf("invalid starter entry %q", entry.Name)
		}
		total += entry.UncompressedSize64
		if total > 32<<20 {
			return nil, errors.New("starter size limit exceeded")
		}
		seen[entry.Name] = true
	}
	return z, nil
})
