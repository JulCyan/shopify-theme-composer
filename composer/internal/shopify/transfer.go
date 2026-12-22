package shopify

import "github.com/JulCyan/shopify-theme-composer/composer/internal/theme"

// TransferTree represents the paths and bytes observable through Shopify.
// Shopify does not transport Unix modes. Use this projection on both sides of
// remote comparisons; local builds, Git objects and transactions keep their modes.
func TransferTree(tree theme.Tree) theme.Tree {
	if tree == nil {
		return nil
	}
	files := make(theme.Tree, len(tree))
	for path, file := range tree {
		file.Mode = 0644
		files[path] = file
	}
	return files
}
