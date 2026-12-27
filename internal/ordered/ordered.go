// Package ordered reads JSON objects whose order matters.
package ordered

import (
	"bytes"
	"encoding/json"
	"errors"
)

// Entry is one field of an object.
type Entry[T any] struct {
	Key   string
	Value T
}

// Map has the fields in the order in which they were written.
type Map[T any] []Entry[T]

func (entries *Map[T]) UnmarshalJSON(data []byte) error {
	*entries = nil
	reader := json.NewDecoder(bytes.NewReader(data))
	start, err := reader.Token()
	if err != nil || start == nil {
		return err
	}
	if start != json.Delim('{') {
		return errors.New("this has to be an object")
	}
	for reader.More() {
		key, err := reader.Token()
		if err != nil {
			return err
		}
		entry := Entry[T]{Key: key.(string)}
		if err := reader.Decode(&entry.Value); err != nil {
			return err
		}
		*entries = append(*entries, entry)
	}
	return nil
}

// Get returns the value for a key, and whether there is one.
func (entries Map[T]) Get(key string) (T, bool) {
	for _, entry := range entries {
		if entry.Key == key {
			return entry.Value, true
		}
	}
	var none T
	return none, false
}
