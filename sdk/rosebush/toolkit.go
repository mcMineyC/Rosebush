package rosebush

import "slices"

// Node is one part of a view. The functions below make them, and its methods add what is optional:
//
//	rosebush.Tile("water", "Water", "Tap to start").Icon("mdi:watering-can").Grow()
//
// A nil Node among the children of another is left out.
type Node map[string]any

// If is the node, or nil if there is no reason for it.
func If(reason bool, node Node) Node {
	if reason {
		return node
	}
	return nil
}

// With sets any field by its name in docs/apps.md.
func (node Node) With(name string, value any) Node {
	node[name] = value
	return node
}

func (node Node) ID(id string) Node           { return node.With("id", id) }
func (node Node) Icon(name string) Node       { return node.With("icon", name) }
func (node Node) Detail(text string) Node     { return node.With("detail", text) }
func (node Node) Style(style string) Node     { return node.With("style", style) }
func (node Node) Color(role string) Node      { return node.With("color", role) }
func (node Node) Align(align string) Node     { return node.With("align", align) }
func (node Node) Gap(gap float64) Node        { return node.With("gap", gap) }
func (node Node) Width(width float64) Node    { return node.With("width", width) }
func (node Node) Height(height float64) Node  { return node.With("height", height) }
func (node Node) Disabled(disabled bool) Node { return node.With("disabled", disabled) }

// Range sets the ends of a slider, which are 0 and 100 otherwise.
func (node Node) Range(min, max float64) Node { return node.With("min", min).With("max", max) }

// Grow has it take its share of the space that is left over.
func (node Node) Grow() Node { return node.With("grow", 1) }

func parent(kind string, children []Node) Node {
	children = slices.DeleteFunc(slices.Clone(children), func(child Node) bool { return child == nil })
	node := Node{"type": kind}
	if len(children) > 0 {
		node["children"] = children
	}
	return node
}

func Column(children ...Node) Node { return parent("column", children) }
func Row(children ...Node) Node    { return parent("row", children) }
func Card(children ...Node) Node   { return parent("card", children) }

func Grid(columns int, children ...Node) Node {
	return parent("grid", children).With("columns", columns)
}

func Spacer() Node  { return Node{"type": "spacer"} }
func Divider() Node { return Node{"type": "divider"} }

// Text has the style "body". The others are display, headline, title and label.
func Text(text string) Node { return Node{"type": "text", "text": text} }

// Title is a Text of that style.
func Title(text string) Node { return Text(text).Style("title") }

// Label is a Text of that style.
func Label(text string) Node { return Text(text).Style("label") }

func Icon(name string) Node { return Node{"type": "icon", "icon": name} }
func Image(src string) Node { return Node{"type": "image", "src": src} }

// QRCode is for the camera of a phone. White, square, and best at least 200 wide.
func QRCode(text string) Node { return Node{"type": "qr-code", "text": text} }

// Controls are all that a video can have.
var Controls = []string{"play", "seek", "time", "sound", "full-screen"}

// Video plays a file from Data, the app's own folder or Files, or an address. The controls say what people can do. Without any,
// there is only the picture. More for With: playing, muted, position, repeat, live.
func Video(id, src string, controls ...string) Node {
	return Node{"type": "video", "id": id, "src": src, "controls": list(controls)}
}

// Button has the style "filled". The others are tonal, outlined and text.
func Button(id, text string) Node { return Node{"type": "button", "id": id, "text": text} }

func IconButton(id, icon string) Node { return Node{"type": "icon-button", "id": id, "icon": icon} }

func Switch(id, text string, on bool) Node {
	return Node{"type": "switch", "id": id, "text": text, "on": on}
}

func Slider(id string, value float64) Node { return Node{"type": "slider", "id": id, "value": value} }

func TextField(id, label, value string) Node {
	return Node{"type": "text-field", "id": id, "detail": label, "text": value}
}

func Choice(id string, options []string, chosen string) Node {
	return Node{"type": "choice", "id": id, "options": list(options), "text": chosen}
}

func Tile(id, text, detail string) Node {
	return Node{"type": "tile", "id": id, "text": text, "detail": detail}
}

func LevelTile(id, text string, value float64) Node {
	return Node{"type": "level-tile", "id": id, "text": text, "value": value, "on": true}
}

func ListItem(id, text, detail string) Node {
	return Node{"type": "list-item", "id": id, "text": text, "detail": detail}
}

// Progress is from 0 to 100.
func Progress(value float64) Node { return Node{"type": "progress", "value": value} }

// Busy shows that something goes on. Its style can be "circle".
func Busy() Node { return Node{"type": "progress"} }
