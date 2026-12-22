// Package pathpolicy defines the shared portable remote-ownership glob rules.
package pathpolicy

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"regexp"
	"sort"
	"strings"
	"unicode/utf8"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
)

type Policy struct {
	patterns    []string
	expressions []*regexp.Regexp
}

func New(patterns []string) (Policy, error) {
	p := Policy{patterns: []string{}, expressions: []*regexp.Regexp{}}
	seen := map[string]string{}
	for _, pattern := range patterns {
		if !validPath(pattern, true) {
			return Policy{}, fmt.Errorf("invalid remote-owned pattern %q", pattern)
		}
		folded := safepath.PathKey(pattern)
		if prior, exists := seen[folded]; exists {
			if prior != pattern {
				return Policy{}, fmt.Errorf("case-ambiguous remote-owned patterns %q and %q", prior, pattern)
			}
			continue
		}
		seen[folded] = pattern
		p.patterns = append(p.patterns, pattern)
	}
	sort.Strings(p.patterns)
	for _, pattern := range p.patterns {
		characters := []rune(safepath.PathKey(pattern))
		var expression strings.Builder
		expression.WriteByte('^')
		for index := 0; index < len(characters); index++ {
			switch characters[index] {
			case '*':
				if index+1 < len(characters) && characters[index+1] == '*' {
					index++
					if index+1 < len(characters) && characters[index+1] == '/' {
						expression.WriteString("(?:[^/]+/)*")
						index++
					} else {
						expression.WriteString(".*")
					}
				} else {
					expression.WriteString("[^/]*")
				}
			case '?':
				expression.WriteString("[^/]")
			default:
				expression.WriteString(regexp.QuoteMeta(string(characters[index])))
			}
		}
		expression.WriteByte('$')
		compiled, err := regexp.Compile(expression.String())
		if err != nil {
			return Policy{}, err
		}
		p.expressions = append(p.expressions, compiled)
	}
	return p, nil
}

func (p Policy) Match(themePath string) bool {
	if !validPath(themePath, false) {
		return false
	}
	key := safepath.PathKey(themePath)
	for _, expression := range p.expressions {
		if expression.MatchString(key) {
			return true
		}
	}
	return false
}

func (p Policy) Patterns() []string { return append([]string{}, p.patterns...) }
func (p Policy) SHA256() string {
	body, _ := json.Marshal(p.Patterns())
	digest := sha256.Sum256(body)
	return hex.EncodeToString(digest[:])
}

func validPath(value string, pattern bool) bool {
	if value == "" || !utf8.ValidString(value) || strings.TrimSpace(value) != value || strings.ContainsAny(value, "\\\x00\r\n") {
		return false
	}
	if len(value) > 1 && value[1] == ':' {
		return false
	}
	// Glob metacharacter restrictions belong to the pattern grammar. A concrete
	// filename may contain those literal characters and still needs protection.
	if pattern && strings.ContainsAny(value, ":[]{}") {
		return false
	}
	for _, segment := range strings.Split(value, "/") {
		if !safepath.IsPathSegment(segment) {
			return false
		}
		if pattern && strings.Contains(segment, "**") && segment != "**" {
			return false
		}
	}
	return true
}
