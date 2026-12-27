// Pack makes the zip file of an app.
//
//	go run ./tools/pack [-platforms linux-aarch64,...] examples/apps/plant dist/
//
// If the folder has a Go program, it is built for every platform that the manifest names, at the place that the manifest names.
// Other files go into the zip as they are, except the sources in Go. The same app always makes the same zip.
package main

import (
	"archive/zip"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"log"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"time"
)

type manifest struct {
	ID      string
	Version string
	Daemons []struct{ Run map[string][]string }
}

// What Go calls the platforms of a manifest.
var platforms = map[string][2]string{
	"linux-aarch64": {"linux", "arm64"}, "linux-x86_64": {"linux", "amd64"}, "macos-aarch64": {"darwin", "arm64"}, "macos-x86_64": {"darwin", "amd64"},
}

func main() {
	log.SetFlags(0)
	only := flag.String("platforms", "", "build only for these, such as linux-aarch64, with commas between them")
	flag.Usage = func() {
		fmt.Fprintln(os.Stderr, "Usage: pack [-platforms linux-aarch64,...] <folder of the app> <folder for the zip>")
		flag.PrintDefaults()
	}
	flag.Parse()
	if flag.NArg() != 2 {
		flag.Usage()
		os.Exit(2)
	}
	var wanted []string
	if *only != "" {
		wanted = strings.Split(*only, ",")
	}
	result, err := pack(flag.Arg(0), flag.Arg(1), wanted)
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}

func pack(folder, target string, wanted []string) (string, error) {
	contents, err := os.ReadFile(filepath.Join(folder, "manifest.json"))
	if err != nil {
		return "", err
	}
	var about manifest
	if err := json.Unmarshal(contents, &about); err != nil {
		return "", fmt.Errorf("manifest.json: %w", err)
	}
	built, err := os.MkdirTemp("", "rosebush-pack-")
	if err != nil {
		return "", err
	}
	defer os.RemoveAll(built)
	programs, err := build(folder, built, about, wanted)
	if err != nil {
		return "", err
	}
	if err := os.MkdirAll(target, 0o755); err != nil {
		return "", err
	}
	result := filepath.Join(target, about.ID+"-"+about.Version+".zip")
	// Under another name first, so that Rosebush never finds half a file.
	file, err := os.Create(result + ".part")
	if err != nil {
		return "", err
	}
	writer := zip.NewWriter(file)
	err = addFolder(writer, folder)
	for _, program := range programs {
		if err == nil {
			err = add(writer, filepath.Join(built, program), program, 0o755)
		}
	}
	if err = errors.Join(err, writer.Close(), file.Close()); err != nil {
		os.Remove(result + ".part")
		return "", err
	}
	return result, os.Rename(result+".part", result)
}

// build returns the names of the programs.
func build(folder, target string, about manifest, wanted []string) ([]string, error) {
	sources, err := filepath.Glob(filepath.Join(folder, "*.go"))
	if err != nil || len(sources) == 0 {
		return nil, err
	}
	target, err = filepath.Abs(target)
	if err != nil {
		return nil, err
	}
	var programs []string
	for _, daemon := range about.Daemons {
		for platform, command := range daemon.Run {
			system, known := platforms[platform]
			if !known {
				return nil, fmt.Errorf("manifest.json: a program in Go has to name its platforms, and %q is none", platform)
			}
			if len(command) == 0 || slices.Contains(programs, command[0]) || len(wanted) > 0 && !slices.Contains(wanted, platform) {
				continue
			}
			if !filepath.IsLocal(command[0]) {
				return nil, fmt.Errorf("manifest.json: %q leads out of the app's folder", command[0])
			}
			compile := exec.Command("go", "build", "-trimpath", "-buildvcs=false", "-ldflags=-s -w", "-o", filepath.Join(target, command[0]), ".")
			compile.Dir, compile.Stdout, compile.Stderr = folder, os.Stderr, os.Stderr
			// Without C, the program needs no libraries of the system.
			compile.Env = append(os.Environ(), "CGO_ENABLED=0", "GOOS="+system[0], "GOARCH="+system[1])
			if err := compile.Run(); err != nil {
				return nil, fmt.Errorf("could not build for %s: %w", platform, err)
			}
			programs = append(programs, command[0])
		}
	}
	if len(programs) == 0 {
		return nil, errors.New("there is no program for any of these platforms")
	}
	slices.Sort(programs)
	return programs, nil
}

func addFolder(writer *zip.Writer, folder string) error {
	return filepath.WalkDir(folder, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || path == folder {
			return err
		}
		if strings.HasPrefix(entry.Name(), ".") {
			if entry.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		if entry.IsDir() || filepath.Ext(path) == ".go" || entry.Name() == "go.mod" || entry.Name() == "go.sum" {
			return nil
		}
		about, err := entry.Info()
		if err != nil {
			return err
		}
		name, err := filepath.Rel(folder, path)
		if err != nil {
			return err
		}
		mode := fs.FileMode(0o644)
		if about.Mode()&0o111 != 0 {
			mode = 0o755
		}
		return add(writer, path, filepath.ToSlash(name), mode)
	})
}

func add(writer *zip.Writer, path, name string, mode fs.FileMode) error {
	file, err := os.Open(path)
	if err != nil {
		return err
	}
	defer file.Close()
	// Without the time of the file.
	about := &zip.FileHeader{Name: name, Method: zip.Deflate, Modified: time.Date(1980, 1, 1, 0, 0, 0, 0, time.UTC)}
	about.SetMode(mode)
	target, err := writer.CreateHeader(about)
	if err != nil {
		return err
	}
	_, err = io.Copy(target, file)
	return err
}
