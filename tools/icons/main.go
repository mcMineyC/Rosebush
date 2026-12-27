// Icons draws the icons of Rosebush and of the apps in examples/apps, from the round, filled Material Symbols.
//
//	go run ./tools/icons
//
// Run it in the top folder. It needs macOS and a network connection. The results are in Git, so this is only for changing them.
package main

import (
	"errors"
	"fmt"
	"io"
	"log"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
)

const source = "https://fonts.gstatic.com/s/i/short-term/release/materialsymbolsrounded/%s/fill1/48px.svg"

// The colours are tones 90 and 30 of one colour each, the "fixed" pair of Material 3 that suits light and dark themes.
type icon struct{ name, container, content string }

var apps = map[string]icon{
	"alarm":     {"alarm", "#ffddb3", "#633f00"},
	"frigate":   {"videocam", "#d1e4ff", "#00497d"},
	"immich":    {"photo_library", "#ffd8e4", "#633b48"},
	"localsend": {"share", "#9ff2e5", "#005048"},
	"plant":     {"potted_plant", "#b7f397", "#205107"},
}
var rosebush = icon{"local_florist", "#eaddff", "#4f378b"}

const android = `<?xml version="1.0" encoding="utf-8"?>
<!-- Made by tools/icons from the Material Symbol "%s". -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="108dp" android:height="108dp" android:viewportWidth="108" android:viewportHeight="108">
    <group android:scaleX="0.05" android:scaleY="0.05" android:translateX="30" android:translateY="78">
        <path android:fillColor="%s" android:pathData="%s" />
    </group>
</vector>
`

var path = regexp.MustCompile(` d="([^"]+)"`)

func glyph(name string) (string, error) {
	answer, err := http.Get(fmt.Sprintf(source, name))
	if err != nil {
		return "", err
	}
	defer answer.Body.Close()
	contents, err := io.ReadAll(answer.Body)
	if err != nil {
		return "", err
	}
	found := path.FindSubmatch(contents)
	if answer.StatusCode != 200 || found == nil {
		return "", fmt.Errorf("there is no symbol %q: %s", name, answer.Status)
	}
	return string(found[1]), nil
}

// draw takes inset and corner as parts of the size. Without them the colour fills the square.
func draw(target string, icon icon, size int, inset, corner float64) error {
	shape, err := glyph(icon.name)
	if err != nil {
		return err
	}
	side := 1 - 2*inset
	scale := side * 0.58 / 960
	start := (1 - 960*scale) / 2
	svg := fmt.Sprintf(`<svg xmlns="http://www.w3.org/2000/svg" width="%d" height="%d" viewBox="0 0 1 1">`+
		`<rect x="%v" y="%v" width="%v" height="%v" rx="%v" fill="%s"/>`+
		`<path transform="translate(%v %v) scale(%v)" fill="%s" d="%s"/></svg>`,
		size, size, inset, inset, side, side, corner, icon.container, start, start+960*scale, scale, icon.content, shape)
	folder, err := os.MkdirTemp("", "icon-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(folder)
	file := filepath.Join(folder, "icon.svg")
	if err := os.WriteFile(file, []byte(svg), 0o600); err != nil {
		return err
	}
	return run("sips", "-s", "format", "png", file, "--out", target)
}

func run(name string, arguments ...string) error {
	if output, err := exec.Command(name, arguments...).CombinedOutput(); err != nil {
		return fmt.Errorf("%s: %w\n%s", name, err, output)
	}
	return nil
}

func drawAll() error {
	for app, icon := range apps {
		if err := draw("examples/apps/"+app+"/icon.png", icon, 256, 0, 0); err != nil {
			return err
		}
	}
	if err := draw("assets/app/rosebush.png", rosebush, 512, 0, 0.22); err != nil {
		return err
	}
	folder, err := os.MkdirTemp("", "rosebush-*.iconset")
	if err != nil {
		return err
	}
	defer os.RemoveAll(folder)
	for _, size := range []int{16, 32, 128, 256, 512} {
		// The margin and corners of Apple's template.
		once := draw(filepath.Join(folder, fmt.Sprintf("icon_%dx%d.png", size, size)), rosebush, size, 0.098, 0.18)
		twice := draw(filepath.Join(folder, fmt.Sprintf("icon_%dx%d@2x.png", size, size)), rosebush, 2*size, 0.098, 0.18)
		if err := errors.Join(once, twice); err != nil {
			return err
		}
	}
	if err := run("iconutil", "-c", "icns", folder, "-o", "assets/app/rosebush.icns"); err != nil {
		return err
	}
	shape, err := glyph(rosebush.name)
	if err != nil {
		return err
	}
	return os.WriteFile("android/res/drawable/rosebud.xml", fmt.Appendf(nil, android, rosebush.name, rosebush.content, shape), 0o644)
}

func main() {
	log.SetFlags(0)
	if err := drawAll(); err != nil {
		log.Fatal(err)
	}
}
