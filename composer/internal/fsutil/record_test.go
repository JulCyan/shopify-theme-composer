package fsutil

import (
	"encoding/json"
	"testing"
)

func TestDecodeRecordStrictRoundTrip(t *testing.T) {
	type record struct {
		Name string          `json:"name"`
		Body json.RawMessage `json:"body"`
	}
	for _, tt := range []struct {
		name, input string
		ok          bool
	}{
		{"canonical", `{"name":"a","body":{"n":1}}`, true},
		{"different whitespace and field order", `{ "body": { "n": 1 }, "name": "a" }`, true},
		{"raw duplicate", `{"name":"a","body":{"n":1,"n":2}}`, false},
		{"top-level duplicate", `{"name":"a","name":"a","body":{}}`, false},
		{"unknown", `{"name":"a","body":{},"extra":1}`, false},
		{"missing", `{"body":{}}`, false},
		{"wrong case", `{"Name":"a","body":{}}`, false},
		{"wrong type", `{"name":1,"body":{}}`, false},
		{"trailing document", `{"name":"a","body":{}}{}`, false},
		{"invalid UTF-8", "{\"name\":\"\xff\",\"body\":{}}", false},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var v record
			if err := DecodeRecord([]byte(tt.input), &v); (err == nil) != tt.ok {
				t.Fatalf("DecodeRecord() error = %v, want success %t", err, tt.ok)
			}
		})
	}
}
