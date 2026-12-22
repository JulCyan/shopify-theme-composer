package fsutil

import (
	"bytes"
	"encoding/json"
	"errors"
	"reflect"
)

// DecodeRecord checks duplicate keys, exact schema field spellings and unknown fields.
func DecodeRecord(data []byte, v any) error {
	value, err := DecodeJSON(data)
	if err != nil {
		return err
	}
	d := json.NewDecoder(bytes.NewReader(data))
	d.DisallowUnknownFields()
	if err := d.Decode(v); err != nil {
		return err
	}
	b, err := json.Marshal(v)
	if err != nil {
		return err
	}
	// Identical bytes already passed the strict parser above, including any
	// nested RawMessage. Reordered or formatted records still need comparison.
	if bytes.Equal(data, b) {
		return nil
	}
	canonical, err := DecodeJSON(b)
	if err != nil {
		return err
	}
	if !reflect.DeepEqual(value, canonical) {
		return errors.New("unexpected or missing fields in persisted data")
	}
	return nil
}
