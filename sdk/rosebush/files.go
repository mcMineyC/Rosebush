package rosebush

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
)

// Data is the folder for the app's own files. It survives updates.
var Data = folder("ROSEBUSH_DATA")

// Files is the folder that all apps share. The person can move it, so never save this path: keep only what comes after it.
var Files = folder("ROSEBUSH_FILES")

func folder(name string) string {
	if path := os.Getenv(name); path != "" {
		return path
	}
	return "."
}

// WriteFile replaces a file in one step, so that nobody ever finds half of it, not even after a power cut. Only this user can read it.
func WriteFile(path string, contents []byte) error {
	file, err := os.OpenFile(path+".part", os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	_, err = file.Write(contents)
	if err == nil {
		err = file.Sync()
	}
	if err = errors.Join(err, file.Close()); err != nil {
		return err
	}
	return os.Rename(path+".part", path)
}

// Save keeps a value as JSON in a file in Data.
func Save(name string, value any) error {
	contents, err := json.Marshal(value)
	if err != nil {
		return err
	}
	return WriteFile(filepath.Join(Data, name), contents)
}

// Load reads what Save has kept. Without the file, the value stays as it is.
func Load(name string, value any) error {
	contents, err := os.ReadFile(filepath.Join(Data, name))
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	return json.Unmarshal(contents, value)
}

// FreeName is this name, or one like "name (2).png" if there is such a file in the folder already.
func FreeName(folder, name string) string {
	end := filepath.Ext(name)
	start := strings.TrimSuffix(name, end)
	for count := 2; ; count++ {
		if _, err := os.Lstat(filepath.Join(folder, name)); err != nil {
			return name
		}
		name = fmt.Sprintf("%s (%d)%s", start, count, end)
	}
}

// Move also works from one disk to another.
func Move(from, to string) error {
	if os.Rename(from, to) == nil {
		return nil
	}
	if err := Copy(from, to); err != nil {
		return err
	}
	return os.Remove(from)
}

// Copy leaves nothing behind if it fails.
func Copy(from, to string) error {
	source, err := os.Open(from)
	if err != nil {
		return err
	}
	defer source.Close()
	target, err := os.OpenFile(to, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	_, err = io.Copy(target, source)
	if err = errors.Join(err, target.Close()); err != nil {
		os.Remove(to)
	}
	return err
}
