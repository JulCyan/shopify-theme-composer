package theme

import (
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"hash"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
)

func FileDigest(data []byte) string {
	return fsutil.Hash(data)
}

func RawDigest(tree Tree) string {
	digest, _ := treeDigest(tree, false)
	return digest
}

func SemanticDigest(tree Tree) (string, error) {
	return treeDigest(tree, true)
}

// FileSemanticDigest hashes canonical JSON when name has a .json extension.
func FileSemanticDigest(name string, data []byte) (string, error) {
	if isJSON(name) {
		value, err := canonicalJSON(data)
		if err != nil {
			return "", err
		}
		data = value
	}
	return FileDigest(data), nil
}

func treeDigest(tree Tree, semantic bool) (string, error) {
	files := make([]overlay.FrozenFile, 0, len(tree))
	for _, name := range Paths(tree) {
		file := tree[name]
		data := file.Bytes
		if semantic && isJSON(name) {
			var err error
			data, err = canonicalJSON(data)
			if err != nil {
				return "", fmt.Errorf("digest %q: %w", name, err)
			}
		}
		files = append(files, overlay.FrozenFile{Path: name, Bytes: data, Mode: overlay.GitFileModeFromFileMode(file.Mode)})
	}
	return overlay.HashThemeFiles(files)
}

func canonicalJSON(data []byte) ([]byte, error) {
	value, err := ParseJSONC(data)
	if err != nil {
		return nil, err
	}
	return json.Marshal(value)
}

type digester struct{ hash.Hash }

func newDigester() digester {
	return digester{sha256.New()}
}

func (d digester) addNumber(number uint64) {
	var data [8]byte
	binary.BigEndian.PutUint64(data[:], number)
	_, _ = d.Write(data[:])
}

func (d digester) addString(value string) {
	d.addBytes([]byte(value))
}

func (d digester) addBytes(value []byte) {
	d.addNumber(uint64(len(value)))
	_, _ = d.Write(value)
}

func (d digester) sum() string {
	return hex.EncodeToString(d.Sum(nil))
}
