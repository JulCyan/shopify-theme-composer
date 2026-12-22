package theme

import (
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
)

// ParseJSONC accepts strict JSON and Shopify's recognized generated header.
// Parsing and normalization share the governed JSON boundary used by backflow.
func ParseJSONC(input []byte) (any, error) {
	data, err := shopifyjson.SourceBytes(input)
	if err != nil {
		return nil, err
	}
	return fsutil.DecodeJSON(data)
}
