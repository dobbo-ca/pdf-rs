// The operations of the second half of the parity harness (docs/design.md section 12, WP 27):
// images, validate, rvo, formexport, formfill, propsadd, props, write, writeopt, and the
// input-independent build, fontinstall, fontsubset, fontmetrics and fontembed ops.
// examples/oracle.rs has the same operations, file names and formats.
package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/hex"
	"fmt"
	"io"
	"maps"
	"math"
	"os"
	"reflect"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"

	"github.com/dobbo-ca/pdf-go/pkg/api"
	"github.com/dobbo-ca/pdf-go/pkg/font"
	"github.com/dobbo-ca/pdf-go/pkg/pdfcpu"
	pdffont "github.com/dobbo-ca/pdf-go/pkg/pdfcpu/font"
	"github.com/dobbo-ca/pdf-go/pkg/pdfcpu/form"
	"github.com/dobbo-ca/pdf-go/pkg/pdfcpu/model"
	"github.com/dobbo-ca/pdf-go/pkg/pdfcpu/types"
)

// maxImages bounds the images op.
const maxImages = 64

// propsAdd is what the propsadd op adds (design section 12).
var propsAdd = map[string]string{"Title": "parity", "Key": "Wert ü"}

// parityRand is the patched pdfcpu.RandReader: byte i of every request is i mod 256, as
// WriteEnv::parity() on the Rust side.
type parityRand struct{}

func (parityRand) Read(p []byte) (int, error) {
	for i := range p {
		p[i] = byte(i % 256)
	}
	return len(p), nil
}

// result puts the result of f as the section `<op> <ext>`, or its error as `<op> err`.
func result(out, name, c, op, ext string, f func() ([]byte, error)) {
	b, err := protect(f)
	if err != nil {
		putErr(out, name, c, op, err)
		return
	}
	put(out, name, c, op, ext, b)
}

// moreOps runs the operations that start from the bytes of the input, under one configuration.
// Each starts its own read, so none sees the state another left behind.
func moreOps(out, name string, data []byte, c cfg) {
	result(out, name, c.name, "validate", "ok", func() ([]byte, error) {
		err := api.Validate(context.Background(), bytes.NewReader(data), newConf(c.lim), nil)
		return []byte("ok\n"), err
	})
	result(out, name, c.name, "rvo", "dump", func() ([]byte, error) {
		ctx, err := rvo(data, newConf(c.lim))
		if err != nil {
			return nil, err
		}
		return dumpRvo(ctx), nil
	})
	result(out, name, c.name, "rav", "dump", func() ([]byte, error) {
		ctx, err := api.ReadAndValidate(context.Background(), bytes.NewReader(data), newConf(c.lim))
		if err != nil {
			return nil, err
		}
		return dumpRead(ctx), nil
	})
	result(out, name, c.name, "formexport", "dump", func() ([]byte, error) {
		conf := newConf(c.lim)
		conf.Cmd = model.FILLFORMFIELDS
		ctx, err := rvo(data, conf)
		if err != nil {
			return nil, err
		}
		return dumpFormExport(ctx)
	})
	if formFillSide != nil {
		result(out, name, c.name, "formfill", "dump", func() ([]byte, error) {
			conf := newConf(c.lim)
			conf.Cmd = model.FILLFORMFIELDS
			return opFormFill(data, withFontStore(conf), formFillSide)
		})
	}
	result(out, name, c.name, "propsadd", "dump", func() ([]byte, error) {
		conf := newConf(c.lim)
		conf.Cmd = model.ADDPROPERTIES
		ctx, err := rvo(data, conf)
		if err != nil {
			return nil, err
		}
		if err := pdfcpu.PropertiesAdd(context.Background(), ctx, propsAdd); err != nil {
			return nil, err
		}
		return dumpRead(ctx), nil
	})
	result(out, name, c.name, "props", "out", func() ([]byte, error) {
		m, err := api.Properties(context.Background(), bytes.NewReader(data), newConf(c.lim))
		if err != nil {
			return nil, err
		}
		return propsText(m), nil
	})
	opWrite(out, name, data, c, "write", func() (*model.Context, error) {
		return api.ReadContext(context.Background(), bytes.NewReader(data), newConf(c.lim))
	})
	opWrite(out, name, data, c, "writeopt", func() (*model.Context, error) {
		return rvo(data, newConf(c.lim))
	})
	opImages(out, name, data, c)
}

// rvo is api.ReadValidateAndOptimize (pkg/api/api.go:304).
func rvo(data []byte, conf *model.Configuration) (*model.Context, error) {
	return api.ReadValidateAndOptimize(context.Background(), bytes.NewReader(data), conf, nil)
}

// dumpFormExport is `ok <bool>` and one line per exported field of the first form, in the order of
// the Go structs: the kind, then the fields hex encoded (pages comma joined, lists in brackets).
// The options of a radio button group are sorted: Go takes the appearance states of a widget in map
// order. examples/oracle.rs prints the same lines.
func dumpFormExport(ctx *model.Context) ([]byte, error) {
	fg, ok, err := form.ExportForm(context.Background(), ctx.XRefTable, "")
	if err != nil {
		return nil, err
	}
	var b bytes.Buffer
	fmt.Fprintf(&b, "ok %t\n", ok)
	if len(fg.Forms) == 0 {
		return b.Bytes(), nil
	}
	pages := func(p []int) string {
		s := make([]string, len(p))
		for i, n := range p {
			s[i] = strconv.Itoa(n)
		}
		return strings.Join(s, ",")
	}
	list := func(l []string) string {
		s := make([]string, len(l))
		for i, v := range l {
			s[i] = hx([]byte(v))
		}
		return "[" + strings.Join(s, ",") + "]"
	}
	h := func(s string) string { return hx([]byte(s)) }
	f := fg.Forms[0]
	for _, t := range f.TextFields {
		fmt.Fprintf(&b, "text %s %s %s %s %s %s %d %t %t\n", pages(t.Pages), h(t.ID), h(t.Name), h(t.AltName), h(t.Default), h(t.Value), t.MaxLen, t.Multiline, t.Locked)
	}
	for _, t := range f.DateFields {
		fmt.Fprintf(&b, "date %s %s %s %s %s %s %s %t\n", pages(t.Pages), h(t.ID), h(t.Name), h(t.AltName), h(t.Format), h(t.Default), h(t.Value), t.Locked)
	}
	for _, t := range f.CheckBoxes {
		fmt.Fprintf(&b, "check %s %s %s %s %t %t %t\n", pages(t.Pages), h(t.ID), h(t.Name), h(t.AltName), t.Default, t.Value, t.Locked)
	}
	for _, t := range f.RadioButtonGroups {
		opts := append([]string(nil), t.Options...)
		sort.Strings(opts)
		fmt.Fprintf(&b, "radio %s %s %s %s %s %s %s %t\n", pages(t.Pages), h(t.ID), h(t.Name), h(t.AltName), list(opts), h(t.Default), h(t.Value), t.Locked)
	}
	for _, t := range f.ComboBoxes {
		fmt.Fprintf(&b, "combo %s %s %s %s %t %s %s %s %t\n", pages(t.Pages), h(t.ID), h(t.Name), h(t.AltName), t.Editable, list(t.Options), h(t.Default), h(t.Value), t.Locked)
	}
	for _, t := range f.ListBoxes {
		fmt.Fprintf(&b, "list %s %s %s %s %t %s %s %s %t\n", pages(t.Pages), h(t.ID), h(t.Name), h(t.AltName), t.Multi, list(t.Options), list(t.Defaults), list(t.Values), t.Locked)
	}
	return b.Bytes(), nil
}

// formFillSide is the `.fill` sidecar of the input that run is on, nil if it has none.
var formFillSide []byte

// fontStoreConf is a configuration whose user font store has the embedded Roboto, in a directory
// that run makes.
var fontStoreConf *model.Configuration

// The most fields and the deepest field tree that the formfill dump follows
// (examples/oracle.rs has the same constants).
const (
	maxDumpFields = 4096
	maxDumpDepth  = 32
)

// signed is the refusal of a caller: whether a dictionary at or below o has its own FT Sig (not
// an inherited one) and a V. Below depth 32 the walk answers no: the Fields array is at depth 0, a
// field of tree level L at 2L-1, its Kids array at 2L. tests/common/signed.rs is the same walk.
func signed(t *model.XRefTable, o types.Object, depth int) (bool, error) {
	if depth > 32 {
		return false, nil
	}
	o, err := t.Dereference(o)
	if err != nil {
		return false, err
	}
	switch o := o.(type) {
	case types.Array:
		for _, kid := range o {
			if ok, err := signed(t, kid, depth+1); ok || err != nil {
				return ok, err
			}
		}
	case types.Dict:
		if ft := o.NameEntry("FT"); ft != nil && *ft == "Sig" && o["V"] != nil {
			return true, nil
		}
		if kids, found := o.Find("Kids"); found {
			return signed(t, kids, depth+1)
		}
	}
	return false, nil
}

// opFormFill is the sequence of a caller on the form of the input, with the sidecar of the input
// (lines `kind<TAB>name<TAB>value`: `checkbox` (`true` or `false`), `radio` (the option), `text`,
// `date`, `combo` (the option; the lock is toggled, as only that makes or removes the appearance
// of a combo box) and `list` (the options, tab separated)): the form is read with FILLFORMFIELDS
// and exported, the values of the fields are set from the sidecar by field name, then
// RemoveSignature, the removal of Perms and XFA with the form as the direct AcroForm, FillForm,
// ValidateContext and WriteContext, and the dump is of a read of the output. `refused` is a
// signed form (signed) or a document without fields.
func opFormFill(data []byte, conf *model.Configuration, side []byte) ([]byte, error) {
	ctx, err := rvo(data, conf)
	if err != nil {
		return nil, err
	}
	if ctx.Form != nil {
		if fields, found := ctx.Form.Find("Fields"); found {
			yes, err := signed(ctx.XRefTable, fields, 0)
			if err != nil {
				return nil, err
			}
			if yes {
				return []byte("refused\n"), nil
			}
		}
	}
	fg, ok, err := form.ExportForm(context.Background(), ctx.XRefTable, "")
	if err != nil {
		return nil, err
	}
	if !ok || len(fg.Forms) == 0 {
		return []byte("refused\n"), nil
	}
	f := fg.Forms[0]
	for _, line := range strings.Split(string(side), "\n") {
		p := strings.SplitN(line, "\t", 3)
		if len(p) != 3 {
			continue
		}
		switch p[0] {
		case "checkbox":
			for _, cb := range f.CheckBoxes {
				if cb.Name == p[1] {
					cb.Value = p[2] == "true"
				}
			}
		case "radio":
			for _, rb := range f.RadioButtonGroups {
				if rb.Name == p[1] {
					rb.Value = p[2]
				}
			}
		case "text":
			for _, tf := range f.TextFields {
				if tf.Name == p[1] {
					tf.Value = p[2]
				}
			}
		case "date":
			for _, df := range f.DateFields {
				if df.Name == p[1] {
					df.Value = p[2]
				}
			}
		case "combo":
			for _, cb := range f.ComboBoxes {
				if cb.Name == p[1] {
					cb.Value, cb.Locked = p[2], !cb.Locked
				}
			}
		case "list":
			for _, lb := range f.ListBoxes {
				if lb.Name == p[1] {
					lb.Values = strings.Split(p[2], "\t")
				}
			}
		}
	}

	ctx.RemoveSignature()
	delete(ctx.RootDict, "Perms")
	if ctx.Form != nil {
		delete(ctx.Form, "XFA")
		ctx.RootDict["AcroForm"] = ctx.Form
	}
	if _, _, err := form.FillForm(context.Background(), ctx, form.FillDetails(&f, nil), nil, form.JSON); err != nil {
		return nil, err
	}
	if err := api.ValidateContext(context.Background(), ctx); err != nil {
		return nil, err
	}
	bb, err := writeCtx(ctx)
	if err != nil {
		return nil, err
	}
	ctx2, err := rvo(bb, conf)
	if err != nil {
		return nil, err
	}
	return dumpFormFill(ctx2)
}

// inheritedKeys are the entries of a field that its kids inherit and the formfill dump shows.
var inheritedKeys = [5]string{"FT", "Ff", "V", "DV", "Opt"}

// entryHex is the hex of the PDFString of the entry key of d, `nil` if there is none.
func entryHex(d types.Dict, key string) string {
	v, found := d.Find(key)
	if !found {
		return "nil"
	}
	if v == nil {
		return hx([]byte("null"))
	}
	return hx([]byte(v.PDFString()))
}

// collectFields appends the lines `field ...` of the terminal fields at and below o: the hex of
// the name (the Ts joined by dots), then the inherited FT, Ff, V, DV and Opt. A kid is a field if
// it has a T or Kids; the others are widgets of this field.
func collectFields(t *model.XRefTable, o types.Object, prefix string, inh [5]string, depth int, seen map[int]bool, lines *[]string) error {
	if len(*lines) >= maxDumpFields {
		return nil
	}
	if ir, ok := o.(types.IndirectRef); ok {
		n := ir.ObjectNumber.Value()
		if seen[n] {
			return nil
		}
		seen[n] = true
	}
	d, err := t.DereferenceDict(o)
	if err != nil {
		return err
	}
	if d == nil {
		return nil
	}

	name := prefix
	if s := d.StringEntry("T"); s != nil && *s != "" {
		if name != "" {
			name += "."
		}
		name += *s
	}
	next := inh
	for i, key := range inheritedKeys {
		if _, found := d.Find(key); found {
			next[i] = entryHex(d, key)
		}
	}

	var kids []types.Object
	for _, k := range d.ArrayEntry("Kids") {
		kd, err := t.DereferenceDict(k)
		if err != nil {
			return err
		}
		if kd == nil {
			continue
		}
		_, hasT := kd.Find("T")
		_, hasKids := kd.Find("Kids")
		if hasT || hasKids {
			kids = append(kids, k)
		}
	}
	if len(kids) == 0 || depth >= maxDumpDepth {
		*lines = append(*lines, fmt.Sprintf("field %s %s %s %s %s %s", hx([]byte(name)), next[0], next[1], next[2], next[3], next[4]))
		return nil
	}
	for _, k := range kids {
		if err := collectFields(t, k, name, next, depth+1, seen, lines); err != nil {
			return err
		}
	}
	return nil
}

// withFontStore is conf with the user font store of fontStoreConf, so that a fill has Roboto, as
// pdf-rs embeds it: the exported fields of conf replace the ones of a copy of fontStoreConf.
func withFontStore(conf *model.Configuration) *model.Configuration {
	c := *fontStoreConf
	src, dst := reflect.ValueOf(conf).Elem(), reflect.ValueOf(&c).Elem()
	for i := range src.NumField() {
		if src.Type().Field(i).IsExported() {
			dst.Field(i).Set(src.Field(i))
		}
	}
	return &c
}

// subStream is the stream of the entry key of d, decoded, nil if there is none.
func subStream(t *model.XRefTable, d types.Dict, key string) (*types.StreamDict, error) {
	o, found := d.Find(key)
	if !found || o == nil {
		return nil, nil
	}
	sd, _, err := t.DereferenceStreamDict(o)
	if err != nil || sd == nil {
		return nil, err
	}
	if err := sd.Decode(); err != nil {
		return nil, err
	}
	return sd, nil
}

// fixedPrefix is b with the random prefix of every Roboto subset replaced.
func fixedPrefix(b []byte) []byte {
	return subsetPrefix.ReplaceAll(b, []byte("ABCDEF+Roboto"))
}

// apDump is what a widget shows: ` ap <BBox> <content>` of its normal appearance stream and, per
// font of the stream's resources in name order, ` font <name> <Subtype> <BaseFont>`, for a Type0
// font followed by its ToUnicode, W, CIDSet, FontFile2 and Length1, the random subset prefix
// replaced. Length1 is the length of the font file: pdf-go keeps the old value when it updates an
// embedded font; pdf-rs writes the right one. A widget whose normal appearance is not a stream
// has nothing.
func apDump(t *model.XRefTable, widget types.Dict) (string, error) {
	ap, err := t.DereferenceDict(widget["AP"])
	if err != nil || ap == nil {
		return "", err
	}
	o, err := t.Dereference(ap["N"])
	if err != nil {
		return "", err
	}
	sd, ok := o.(types.StreamDict)
	if !ok {
		return "", nil
	}
	if err := sd.Decode(); err != nil {
		return "", err
	}
	var b strings.Builder
	fmt.Fprintf(&b, " ap %s %s", entryHex(sd.Dict, "BBox"), hs(sd.Content))
	resources, err := t.DereferenceDict(sd.Dict["Resources"])
	if err != nil {
		return "", err
	}
	fonts, err := t.DereferenceDict(resources["Font"])
	if err != nil {
		return "", err
	}
	for _, name := range slices.Sorted(maps.Keys(fonts)) {
		fnt, err := t.DereferenceDict(fonts[name])
		if err != nil {
			return "", err
		}
		if fnt == nil {
			continue
		}
		var subtype, base string
		if s := fnt.NameEntry("Subtype"); s != nil {
			subtype = *s
		}
		if s := fnt.NameEntry("BaseFont"); s != nil {
			base = *s
		}
		fmt.Fprintf(&b, " font %s %s %s", hx([]byte(name)), hx([]byte(subtype)), hx(fixedPrefix([]byte(base))))
		if subtype != "Type0" {
			continue
		}
		cmap, err := subStream(t, fnt, "ToUnicode")
		if err != nil {
			return "", err
		}
		if cmap != nil {
			fmt.Fprintf(&b, " tounicode %s", hs(fixedPrefix(cmap.Content)))
		}
		descendants, err := t.DereferenceArray(fnt["DescendantFonts"])
		if err != nil {
			return "", err
		}
		var cid types.Dict
		if len(descendants) > 0 {
			if cid, err = t.DereferenceDict(descendants[0]); err != nil {
				return "", err
			}
		}
		if w, found := cid.Find("W"); found {
			o, err := t.Dereference(w)
			if err != nil {
				return "", err
			}
			if o != nil {
				fmt.Fprintf(&b, " w %s", hs([]byte(o.PDFString())))
			}
		}
		fd, err := t.DereferenceDict(cid["FontDescriptor"])
		if err != nil {
			return "", err
		}
		cidSet, err := subStream(t, fd, "CIDSet")
		if err != nil {
			return "", err
		}
		if cidSet != nil {
			fmt.Fprintf(&b, " cidset %s", hs(cidSet.Content))
		}
		file, err := subStream(t, fd, "FontFile2")
		if err != nil {
			return "", err
		}
		if file != nil {
			fmt.Fprintf(&b, " fontfile %s %d", hs(file.Content), len(file.Content))
		}
	}
	return b.String(), nil
}

// dumpFormFill is the dump of the filled form, read back: a line per terminal field
// (collectFields), a line per widget of the first maxPages pages (`widget <page> <Rect> <AS>` and
// apDump), and the state of the catalog (`acroform`): whether AcroForm is a direct dictionary,
// and whether Perms and Extensions of the catalog and XFA, SigFlags and NeedAppearances of the
// form are present. The lines of the fields and of the widgets are sorted. examples/oracle.rs
// prints the same lines.
func dumpFormFill(ctx *model.Context) ([]byte, error) {
	t := ctx.XRefTable
	var top types.Array
	if t.Form != nil {
		top = t.Form.ArrayEntry("Fields")
	}
	seen := map[int]bool{}
	var fields []string
	for _, o := range top {
		inh := [5]string{"nil", "nil", "nil", "nil", "nil"}
		if err := collectFields(t, o, "", inh, 0, seen, &fields); err != nil {
			return nil, err
		}
	}
	sort.Strings(fields)

	var widgets []string
	for i := 1; i <= t.PageCount && i <= maxPages; i++ {
		d, _, _, err := t.PageDict(context.Background(), i, false)
		if err != nil {
			return nil, err
		}
		o, found := d.Find("Annots")
		if !found {
			continue
		}
		annots, err := t.DereferenceArray(o)
		if err != nil {
			return nil, err
		}
		for _, a := range annots {
			ad, err := t.DereferenceDict(a)
			if err != nil {
				return nil, err
			}
			if ad == nil {
				continue
			}
			if s := ad.NameEntry("Subtype"); s == nil || *s != "Widget" {
				continue
			}
			shown, err := apDump(t, ad)
			if err != nil {
				return nil, err
			}
			widgets = append(widgets, fmt.Sprintf("widget %05d %s %s%s", i, entryHex(ad, "Rect"), entryHex(ad, "AS"), shown))
		}
	}
	sort.Strings(widgets)

	root := ctx.RootDict
	af, _ := root.Find("AcroForm")
	_, direct := af.(types.Dict)
	var acro types.Dict
	if af != nil {
		var err error
		if acro, err = t.DereferenceDict(af); err != nil {
			return nil, err
		}
	}
	has := func(d types.Dict, key string) bool {
		_, found := d.Find(key)
		return found
	}

	var b bytes.Buffer
	for _, l := range fields {
		b.WriteString(l + "\n")
	}
	for _, l := range widgets {
		b.WriteString(l + "\n")
	}
	fmt.Fprintf(&b, "acroform direct=%t perms=%t xfa=%t sigflags=%t needappearances=%t extensions=%t\n",
		direct, has(root, "Perms"), has(acro, "XFA"), has(acro, "SigFlags"), has(acro, "NeedAppearances"), has(root, "Extensions"))
	return b.Bytes(), nil
}

// dumpRvo is the read dump of an optimized context, the keys of the name tree cache, and whether
// the form dictionary is set.
func dumpRvo(ctx *model.Context) []byte {
	var b bytes.Buffer
	b.Write(dumpRead(ctx))
	t := ctx.XRefTable
	names := make([]string, 0, len(t.Names))
	for k := range t.Names {
		names = append(names, k)
	}
	sort.Strings(names)
	fmt.Fprintf(&b, "names %s\n", strings.Join(names, ","))
	fmt.Fprintf(&b, "form %t\n", t.Form != nil)
	return b.Bytes()
}

// propsText is the sorted `k=v` lines of the properties, with backslash, newline and carriage
// return escaped.
func propsText(m map[string]string) []byte {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	esc := strings.NewReplacer("\\", "\\\\", "\n", "\\n", "\r", "\\r")
	var b bytes.Buffer
	for _, k := range keys {
		b.WriteString(esc.Replace(k) + "=" + esc.Replace(m[k]) + "\n")
	}
	return b.Bytes()
}

// writeCtx is api.WriteContext (pkg/api/api.go:169) into memory.
func writeCtx(ctx *model.Context) ([]byte, error) {
	var buf bytes.Buffer
	if err := api.WriteContext(context.Background(), ctx, &buf); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

// opWrite is read (ReadContext for `write`, ReadValidateAndOptimize for `writeopt`) then WriteContext:
// the hs of the exact bytes (`<op>.out`) and the dump of a read of the output (`<op>.redump`,
// `err <class>` if that read fails).
func opWrite(out, name string, data []byte, c cfg, op string, read func() (*model.Context, error)) {
	bb, err := protect(func() ([]byte, error) {
		ctx, err := read()
		if err != nil {
			return nil, err
		}
		return writeCtx(ctx)
	})
	if err != nil {
		putErr(out, name, c.name, op, err)
		return
	}
	put(out, name, c.name, op, "out", []byte(hs(bb)+"\n"))
	ctx, err := readCtx(bb, newConf(c.lim))
	if err == nil {
		var dump []byte
		if dump, err = protect(func() ([]byte, error) { return dumpRead(ctx), nil }); err == nil {
			put(out, name, c.name, op, "redump", dump)
			return
		}
	}
	put(out, name, c.name, op, "redump", []byte("err "+classify(err)+"\n"))
}

// opImages is ColorSpaceComponents and ExtractImage on a copy of each image stream (up to
// maxImages, ascending), after a read of its own. `images.out` has a line per image and
// `i<obj>.<type>.out` the length and hash of each rendered file.
func opImages(out, name string, data []byte, c cfg) {
	ctx, err := readCtx(data, newConf(c.lim))
	if err != nil {
		putErr(out, name, c.name, "images", err)
		return
	}
	result(out, name, c.name, "images", "out", func() ([]byte, error) {
		var b bytes.Buffer
		t := ctx.XRefTable
		count := 0
		for _, n := range numbers(t) {
			e := t.Table[n]
			if e == nil {
				continue
			}
			sd0, ok := e.Object.(types.StreamDict)
			if !ok {
				continue
			}
			if st := sd0.Subtype(); st == nil || *st != "Image" {
				continue
			}
			if count == maxImages {
				break
			}
			count++
			sd := sd0.Clone().(types.StreamDict)
			sd.Content = nil
			// Clone makes a nil FilterPipeline empty, which img (extract.go) takes for a filter
			// it does not know; pdf-go's callers pass the table's own dict, so keep it nil.
			if sd0.FilterPipeline == nil {
				sd.FilterPipeline = nil
			}
			fmt.Fprintf(&b, "image %d comps ", n)
			if k, err := protect(func() (int, error) { return pdfcpu.ColorSpaceComponents(t, &sd) }); err != nil {
				fmt.Fprintf(&b, "err %s", classify(err))
			} else {
				fmt.Fprintf(&b, "%d", k)
			}
			type rendered struct {
				typ  string
				data []byte
			}
			img, err := protect(func() (*rendered, error) {
				im, err := pdfcpu.ExtractImage(context.Background(), ctx, &sd, false, "Im"+strconv.Itoa(n), n, false)
				if err != nil {
					return nil, err
				}
				if im == nil || im.Reader == nil || im.FileType == "" {
					return nil, nil
				}
				d, err := io.ReadAll(im)
				if err != nil {
					return nil, err
				}
				return &rendered{im.FileType, d}, nil
			})
			switch {
			case err != nil:
				fmt.Fprintf(&b, " extract err %s", classify(err))
			case img == nil:
				b.WriteString(" extract nil")
			default:
				h := hs(img.data)
				fmt.Fprintf(&b, " extract %s %s", img.typ, h)
				put(out, name, c.name, "i"+strconv.Itoa(n), img.typ+".out", []byte(h+"\n"))
			}
			fmt.Fprintf(&b, " cap %d\n", cap(sd.Content))
		}
		return b.Bytes(), nil
	})
}

// ---------------------------------------------------------------------------------------------
// build

// The inputs of the text helpers; the Rust oracle has the same lists.
var (
	buildDates   = []string{"D:20240315123045+02'00'", "D:20240315", "20240315123045Z", "D:2024", "D:20241301000000Z", "not a date", "D:20240229235959-08'00", "D:19991231235959.5Z", "2024-03-15 12:30", ""}
	buildLits    = []string{"abc", `a\(b\)c`, `\376\377\000H\000i`, `\357\273\277\303\244`, `\344\366`, `\376\377\000`}
	buildHexes   = []string{"48656C6C6F", "FEFF00480069", "EFBBBFC3A4", "4G", "", "4"}
	buildEscapes = []string{"plain", "Wert ü", "日本語", `a(b)c\`, "", "\xff"}
)

// hx is the hex text of b.
func hx(b []byte) string { return hex.EncodeToString(b) }

// build runs the entry points that byblos uses to make a document (CreateXRefTableWithRootDict,
// CreateContext, InsertObject, IndRefForNewObject, NewStreamDictForBuf, Catalog, Pages, the
// Dereference and FindTableEntry calls, VersionString, WriteContext) and the text helpers of
// types. It needs no input; it writes `_build.g.txt` with the sections build, write (the hs of the
// document's bytes) and text.
func build(out string) {
	const name, c = "_build", "g"
	result(out, name, c, "build", "out", func() ([]byte, error) {
		var b bytes.Buffer
		t, err := pdfcpu.CreateXRefTableWithRootDict()
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "create ver %s size %s root %s\n", t.VersionString(), ptrInt(t.Size), refStr(t.Root))

		pages := types.NewDict()
		pages.InsertName("Type", "Pages")
		pages.InsertInt("Count", 1)
		pages.Insert("Kids", types.Array{})
		pagesRef, err := t.IndRefForNewObject(pages)
		if err != nil {
			return nil, err
		}
		sd, err := t.NewStreamDictForBuf([]byte("0 0 m 100 100 l S\n"))
		if err != nil {
			return nil, err
		}
		if err := sd.Encode(); err != nil {
			return nil, err
		}
		contentRef, err := t.IndRefForNewObject(*sd)
		if err != nil {
			return nil, err
		}
		page := types.NewDict()
		page.InsertName("Type", "Page")
		page.Insert("Parent", *pagesRef)
		page.Insert("MediaBox", types.Array{types.Integer(0), types.Integer(0), types.Integer(100), types.Integer(100)})
		page.Insert("Resources", types.NewDict())
		page.Insert("Contents", *contentRef)
		pageRef, err := t.IndRefForNewObject(page)
		if err != nil {
			return nil, err
		}
		pages["Kids"] = types.Array{*pageRef}
		root, err := t.Catalog()
		if err != nil {
			return nil, err
		}
		root.Insert("Pages", *pagesRef)
		objNr, err := t.InsertObject(types.Integer(7))
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "inserted %d size %s\n", objNr, ptrInt(t.Size))

		rect := types.RectForDim(595.5, 842)
		fmt.Fprintf(&b, "rect %s\n", rectStr(rect))

		conf := newConf(model.DefaultResourceLimits())
		ctx := pdfcpu.CreateContext(t, conf)
		cat, err := t.Catalog()
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "catalog %s\n", cat.PDFString())
		pr, err := t.Pages()
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "pages %s\n", refStr(pr))
		for _, n := range []int{0, 1, 3, objNr, 99} {
			e, ok := t.FindTableEntry(n, 0)
			fmt.Fprintf(&b, "entry %d found %t", n, ok)
			if ok {
				fmt.Fprintf(&b, " gen %s free %t refcount %d", ptrInt(e.Generation), e.Free, e.RefCount)
			}
			b.WriteByte('\n')
		}
		_, ok := t.FindTableEntryForIndRef(pageRef)
		fmt.Fprintf(&b, "entry page found %t\n", ok)
		mb, err := t.DereferenceArray(page["MediaBox"])
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "mediabox %s\n", mb.PDFString())
		o, err := t.Dereference(*pageRef)
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "page %s\n", o.PDFString())
		d, err := t.DereferenceDict(*pagesRef)
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "pagesdict %s\n", d.PDFString())
		csd, _, err := t.DereferenceStreamDict(*contentRef)
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "content %s raw %s length %s\n", csd.PDFString(), hs(csd.Raw), ptrInt(csd.IntEntry("Length")))

		bb, err := writeCtx(ctx)
		if err != nil {
			return nil, err
		}
		put(out, name, c, "write", "out", []byte(hs(bb)+"\n"))
		fmt.Fprintf(&b, "write %s\n", hs(bb))
		return b.Bytes(), nil
	})
	result(out, name, c, "text", "out", func() ([]byte, error) {
		var b bytes.Buffer
		for _, s := range buildDates {
			tm, ok := types.DateTime(s, true)
			if !ok {
				fmt.Fprintf(&b, "date %s bad\n", hx([]byte(s)))
				continue
			}
			fmt.Fprintf(&b, "date %s %s\n", hx([]byte(s)), types.DateString(tm))
		}
		for _, s := range buildLits {
			r, err := types.StringLiteralToString(types.StringLiteral(s))
			fmt.Fprintf(&b, "lit %s %s\n", hx([]byte(s)), textOrErr(r, err))
		}
		for _, s := range buildHexes {
			r, err := types.HexLiteralToString(types.HexLiteral(s))
			fmt.Fprintf(&b, "hex %s %s\n", hx([]byte(s)), textOrErr(r, err))
		}
		for _, s := range buildEscapes {
			r, err := types.EscapedUTF16String(s)
			if err != nil {
				fmt.Fprintf(&b, "escape %s err %s\n", hx([]byte(s)), classify(err))
				continue
			}
			fmt.Fprintf(&b, "escape %s ok %s\n", hx([]byte(s)), hx([]byte(*r)))
		}
		return b.Bytes(), nil
	})
	flush(out, name, c)
}

// textOrErr is `ok <hex>` or `err <class>`.
func textOrErr(s string, err error) string {
	if err != nil {
		return "err " + classify(err)
	}
	return "ok " + hx([]byte(s))
}

// ---------------------------------------------------------------------------------------------
// fontinstall

// fontInstall installs the embedded Roboto as pdf-go does (InitializeConfiguration on an empty
// directory) and dumps it, its subsets and the metrics. It needs no input; it writes `_font.g.txt`.
func fontInstall(out string) {
	const name, c = "_font", "g"
	root, err := os.MkdirTemp("", "oracle-font")
	if err != nil {
		fatalf("%v", err)
	}
	defer os.RemoveAll(root)
	var repo *font.Repository
	var fd font.TTFLight
	result(out, name, c, "fontinstall", "out", func() ([]byte, error) {
		conf, _, err := model.InitializeConfiguration(root)
		if err != nil {
			return nil, err
		}
		dir, ok := conf.UserFontStore()
		if !ok {
			return nil, fmt.Errorf("fontinstall: no user font store")
		}
		repo = font.RepositoryForDir(dir)
		fd, ok, err = repo.UserFont(context.Background(), "Roboto-Regular")
		if err != nil {
			return nil, err
		}
		if !ok {
			return nil, fmt.Errorf("fontinstall: Roboto did not install")
		}
		bb, err := repo.Read(context.Background(), "Roboto-Regular")
		if err != nil {
			return nil, err
		}
		return fontDump(fd, bb), nil
	})
	if repo != nil {
		result(out, name, c, "fontsubset", "out", func() ([]byte, error) {
			return fontSubsets(repo, fd)
		})
	}
	result(out, name, c, "fontmetrics", "out", func() ([]byte, error) {
		return fontMetrics(root)
	})
	result(out, name, c, "fontembed", "out", func() ([]byte, error) {
		return fontEmbed(root)
	})
	flush(out, name, c)
}

// fontEmbed makes a Type 0 Roboto font in a blank document, fills it with text and updates it
// twice (the second time the used glyphs of the first come from the ToUnicode CMap), dumping
// every object after each step. The subset prefix, which is random, is replaced.
func fontEmbed(root string) ([]byte, error) {
	const name = "Roboto-Regular"
	ctx := context.Background()
	conf, _, err := model.InitializeConfiguration(root)
	if err != nil {
		return nil, err
	}
	x, err := pdfcpu.CreateXRefTableWithRootDict()
	if err != nil {
		return nil, err
	}
	x.Conf = conf
	ir, err := pdffont.EnsureFontDict(ctx, x, name, "", "", false, nil)
	if err != nil {
		return nil, err
	}
	var b bytes.Buffer
	dumpObjects(&b, x, "created")
	fonts := map[string]types.IndirectRef{name: *ir}
	for i, texts := range [][]string{{"Hello World", "Sch\u00f6ne Gr\u00fc\u00dfe \u2013 \u20ac 5"}, {"\u00c0\u00c9\u00f1\u011e abc"}} {
		delete(x.UsedGIDs, name)
		for _, s := range texts {
			out, err := model.PrepBytes(ctx, x, s, name, true, false, false)
			if err != nil {
				return nil, err
			}
			fmt.Fprintf(&b, "prep .%s\n", hx([]byte(out)))
		}
		if err := pdffont.UpdateUserfonts(ctx, x, fonts); err != nil {
			return nil, err
		}
		dumpObjects(&b, x, fmt.Sprintf("update %d", i+1))
	}
	return b.Bytes(), nil
}

var subsetPrefix = regexp.MustCompile(`[A-Z]{6}\+Roboto`)

// withLength1 is o with a stream's Length1 set to the length of its content. pdf-go keeps the
// old value when it updates an embedded font; pdf-rs writes the right one. Only this key is
// changed.
func withLength1(o types.Object) types.Object {
	sd, ok := o.(types.StreamDict)
	if !ok {
		return o
	}
	if _, found := sd.Dict["Length1"]; !found {
		return o
	}
	d := maps.Clone(sd.Dict)
	d["Length1"] = types.Integer(len(sd.Content))
	sd.Dict = d
	return sd
}

// dumpObjects is every object in use: its PDFString, and for a stream the length and hash of
// its raw bytes and its content in hex, or for a font file its hash and table directory.
func dumpObjects(b *bytes.Buffer, x *model.XRefTable, step string) {
	fmt.Fprintf(b, "step %s\n", step)
	for _, nr := range slices.Sorted(maps.Keys(x.Table)) {
		e := x.Table[nr]
		if e.Free || e.Object == nil {
			continue
		}
		s := subsetPrefix.ReplaceAllString(withLength1(e.Object).PDFString(), "ABCDEF+Roboto")
		fmt.Fprintf(b, "obj %d %s\n", nr, s)
		sd, ok := e.Object.(types.StreamDict)
		if !ok {
			continue
		}
		fmt.Fprintf(b, "raw %s\n", hs(sd.Raw))
		bb := sd.Content
		if !bytes.HasPrefix(bb, []byte{0, 1, 0, 0}) {
			fmt.Fprintf(b, "content %s\n", hx(bb))
			continue
		}
		fmt.Fprintf(b, "file %s\n", hs(bb))
		for i := range int(binary.BigEndian.Uint16(bb[4:])) {
			t := bb[12+16*i:]
			fmt.Fprintf(b, "table %s %08x %d\n", t[:4], binary.BigEndian.Uint32(t[4:]), binary.BigEndian.Uint32(t[12:]))
		}
	}
}

// metricsTexts are the strings of the fontmetrics op (examples/oracle.rs has the same ones).
var metricsTexts = []string{
	"",
	"Hello World",
	"AVAWA (a\\b) .,;:!?\r",
	"Sch\u00f6ne Gr\u00fc\u00dfe \u2013 \u20ac 5",
	"天地玄黄，宇宙洪荒。（日月）「盈昃」",
	"  Indent\tline trailing ",
	"one\\ntwo\n\nthree",
	"Lorem ipsum dolor sit amet, consectetur adipiscing elit.",
}

func rectBits(r *types.Rectangle) string {
	return fmt.Sprintf("%016x %016x %016x %016x", math.Float64bits(r.LL.X), math.Float64bits(r.LL.Y), math.Float64bits(r.UR.X), math.Float64bits(r.UR.Y))
}

// fontMetrics is the core and Roboto metrics, the word wrapping and PrepBytes on fixed strings,
// and the glyphs PrepBytes recorded. Floats are their IEEE bits, strings are hex.
func fontMetrics(root string) ([]byte, error) {
	ctx := context.Background()
	conf, _, err := model.InitializeConfiguration(root)
	if err != nil {
		return nil, err
	}
	x := &model.XRefTable{Conf: conf}
	repo := x.FontRepository()
	var b bytes.Buffer
	for _, name := range []string{"Helvetica", "Times-Roman", "Courier", "Roboto-Regular"} {
		fmt.Fprintf(&b, "font %s\n", name)
		bb, err := repo.BoundingBox(ctx, name)
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "bbox %s\n", rectBits(bb))
		for _, s := range metricsTexts {
			fmt.Fprintf(&b, "text %s\n", hx([]byte(s)))
			fmt.Fprintf(&b, "dec %s\n", hx([]byte(model.DecodeUTF8ToByte(s))))
			width, err := repo.TextWidth(ctx, s, name, 10.5)
			if err != nil {
				return nil, err
			}
			fmt.Fprintf(&b, "width %016x\n", math.Float64bits(width))
			box, err := repo.TextBoundingBox(ctx, s, name, 10.5)
			if err != nil {
				return nil, err
			}
			fmt.Fprintf(&b, "box %s\n", rectBits(box))
			// The size of an empty text is an infinity converted to an integer.
			if s != "" {
				size, err := repo.Size(ctx, s, name, 100)
				if err != nil {
					return nil, err
				}
				fmt.Fprintf(&b, "size %d\n", size)
			}
			for _, maxWidth := range []float64{20, 60, 150} {
				lines, err := x.WordWrapFloat(ctx, s, name, 12.5, maxWidth)
				if err != nil {
					return nil, err
				}
				fmt.Fprintf(&b, "wrap %g %d", maxWidth, len(lines))
				for _, line := range lines {
					fmt.Fprintf(&b, " .%s", hx([]byte(line)))
				}
				b.WriteByte('\n')
			}
			for _, p := range [][2]bool{{false, false}, {false, true}, {true, false}, {true, true}} {
				out, err := model.PrepBytes(ctx, x, s, name, p[0], false, p[1])
				if err != nil {
					return nil, err
				}
				fmt.Fprintf(&b, "prep %t %t .%s\n", p[0], p[1], hx([]byte(out)))
			}
		}
	}
	for _, name := range slices.Sorted(maps.Keys(x.UsedGIDs)) {
		fmt.Fprintf(&b, "used %s", name)
		for _, gid := range slices.Sorted(maps.Keys(x.UsedGIDs[name])) {
			fmt.Fprintf(&b, " %d", gid)
		}
		b.WriteByte('\n')
	}
	return b.Bytes(), nil
}

// fontSubsets is, for each fixed glyph set, the length and hash of the subset font file, its
// table directory and its `loca` offsets.
func fontSubsets(repo *font.Repository, fd font.TTFLight) ([]byte, error) {
	gids := func(text string) map[uint16]bool {
		m := map[uint16]bool{}
		for _, r := range text {
			if gid, ok := fd.Chars[uint32(r)]; ok {
				m[gid] = true
			}
		}
		return m
	}
	notdefSpace := gids(" ")
	notdefSpace[0] = true
	sets := []struct {
		name string
		used map[uint16]bool
	}{
		{"empty", map[uint16]bool{}},
		{"space", notdefSpace},
		{"hello", gids("Hello")},
		{"accented", gids("\u00c0\u00c9\u00f1\u011e")},
	}
	var b bytes.Buffer
	for _, set := range sets {
		bb, err := repo.Subset(context.Background(), "Roboto-Regular", set.used)
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(&b, "set %s %s\n", set.name, hs(bb))
		var head, loca []byte
		for i := range int(binary.BigEndian.Uint16(bb[4:])) {
			e := bb[12+16*i:]
			at, n := binary.BigEndian.Uint32(e[8:]), binary.BigEndian.Uint32(e[12:])
			fmt.Fprintf(&b, "table %s %08x %d\n", e[:4], binary.BigEndian.Uint32(e[4:]), n)
			switch string(e[:4]) {
			case "head":
				head = bb[at : at+n]
			case "loca":
				loca = bb[at : at+n]
			}
		}
		b.WriteString("loca")
		if head[51] == 1 {
			for i := 0; i+4 <= len(loca); i += 4 {
				fmt.Fprintf(&b, " %d", binary.BigEndian.Uint32(loca[i:]))
			}
		} else {
			for i := 0; i+2 <= len(loca); i += 2 {
				fmt.Fprintf(&b, " %d", 2*uint32(binary.BigEndian.Uint16(loca[i:])))
			}
		}
		b.WriteByte('\n')
	}
	return b.Bytes(), nil
}

// fontDump is the metrics of the installed font, then the length and hash of its font file and
// the tag, checksum and length of each entry of its table directory. Floats are their IEEE bits.
func fontDump(fd font.TTFLight, bb []byte) []byte {
	var b bytes.Buffer
	fmt.Fprintf(&b, "name %s\nprotected %t\nunitsperem %d\n", fd.PostscriptName, fd.Protected, fd.UnitsPerEm)
	fmt.Fprintf(&b, "ascent %d\ndescent %d\ncapheight %d\n", fd.Ascent, fd.Descent, fd.CapHeight)
	fmt.Fprintf(&b, "firstchar %d\nlastchar %d\n", fd.FirstChar, fd.LastChar)
	u := fd.UnicodeRange
	fmt.Fprintf(&b, "unicoderange %d %d %d %d\n", u[0], u[1], u[2], u[3])
	fmt.Fprintf(&b, "bbox %016x %016x %016x %016x\n", math.Float64bits(fd.LLx), math.Float64bits(fd.LLy), math.Float64bits(fd.URx), math.Float64bits(fd.URy))
	fmt.Fprintf(&b, "italic %016x\n", math.Float64bits(fd.ItalicAngle))
	fmt.Fprintf(&b, "fixedpitch %t\nbold %t\n", fd.FixedPitch, fd.Bold)
	fmt.Fprintf(&b, "hormetrics %d\nglyphcount %d\n", fd.HorMetricsCount, fd.GlyphCount)
	fmt.Fprintf(&b, "widths %d", len(fd.GlyphWidths))
	for _, w := range fd.GlyphWidths {
		fmt.Fprintf(&b, " %d", w)
	}
	b.WriteByte('\n')
	fmt.Fprintf(&b, "chars %d\n", len(fd.Chars))
	for _, c := range slices.Sorted(maps.Keys(fd.Chars)) {
		fmt.Fprintf(&b, "c %x %d\n", c, fd.Chars[c])
	}
	fmt.Fprintf(&b, "tounicode %d\n", len(fd.ToUnicode))
	for _, g := range slices.Sorted(maps.Keys(fd.ToUnicode)) {
		fmt.Fprintf(&b, "u %d %x\n", g, fd.ToUnicode[g])
	}
	fmt.Fprintf(&b, "planes %d\n", len(fd.Planes))
	for _, p := range slices.Sorted(maps.Keys(fd.Planes)) {
		fmt.Fprintf(&b, "p %d %t\n", p, fd.Planes[p])
	}
	fmt.Fprintf(&b, "file %s\n", hs(bb))
	if len(bb) >= 12 {
		entries := bb[12:]
		for range binary.BigEndian.Uint16(bb[4:]) {
			if len(entries) < 16 {
				break
			}
			fmt.Fprintf(&b, "table %s %08x %d\n", entries[:4], binary.BigEndian.Uint32(entries[4:]), binary.BigEndian.Uint32(entries[12:]))
			entries = entries[16:]
		}
	}
	return b.Bytes()
}
