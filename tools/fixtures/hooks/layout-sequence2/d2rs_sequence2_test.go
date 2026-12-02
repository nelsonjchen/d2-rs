package sequencediagram_test

import (
	"context"
	"encoding/json"
	"os"
	"strconv"
	"strings"
	"testing"
	"testing/fstest"

	"github.com/d2lang/d2/d2compiler"
	"github.com/d2lang/d2/d2graph"
	"github.com/d2lang/d2/d2layouts/d2sequence"
	sequencediagram "github.com/d2lang/d2/d2layouts/d2sequence2"
	"github.com/d2lang/d2/lib/textmeasure"
)

type sequence2Seed struct {
	Name   string
	Source string
	Files  map[string]string
}

func TestD2RSCaptureSequence2(t *testing.T) {
	out := os.Getenv("D2RS_RECIPE_OUTPUT")
	if out == "" {
		t.Skip("run via scripts/regen-fixtures.py")
	}
	input, err := os.ReadFile(os.Getenv("D2RS_RECIPE_INPUT"))
	if err != nil {
		t.Fatal(err)
	}
	var seeds []sequence2Seed
	if err := json.Unmarshal(input, &seeds); err != nil {
		t.Fatal(err)
	}
	ruler, err := textmeasure.NewRuler()
	if err != nil {
		t.Fatal(err)
	}
	cases := make([]map[string]any, 0, len(seeds))
	for _, seed := range seeds {
		t.Run(seed.Name, func(t *testing.T) {
			fs := make(fstest.MapFS, len(seed.Files))
			for path, source := range seed.Files {
				fs[path] = &fstest.MapFile{Data: []byte(source)}
			}
			g, _, err := d2compiler.Compile("index.d2", strings.NewReader(seed.Source), &d2compiler.CompileOptions{FS: fs})
			if err != nil {
				t.Fatal(err)
			}
			if err := g.SetDimensions(nil, ruler, nil, nil); err != nil {
				t.Fatal(err)
			}
			root := g.Root
			record := map[string]any{
				"name": seed.Name, "objects": sequence2Objects(g.Objects), "edges": sequence2Edges(g.Edges),
				"children": sequence2ChildIDs(root),
				"root": map[string]any{
					"label": root.Label.Value, "lw": root.LabelDimensions.Width, "lh": root.LabelDimensions.Height,
					"mirrored": root.Sequence != nil && root.Sequence.Mirrored,
					"hgap":     sequence2Scalar(root.HorizontalGap), "vgap": sequence2Scalar(root.VerticalGap), "ggap": sequence2Scalar(root.GridGap),
				},
			}
			if err := sequencediagram.Layout(context.Background(), g); err != nil {
				t.Fatal(err)
			}
			record["after_root"] = map[string]any{"w": root.Width, "h": root.Height, "near": root.LabelPosition}
			record["after_objects"] = sequence2Objects(g.Objects)
			record["after_edges"] = sequence2Edges(g.Edges)
			cases = append(cases, record)
		})
	}
	if t.Failed() || len(cases) != len(seeds) || len(cases) == 0 {
		t.Fatal("incomplete sequence diagram capture")
	}
	data, err := json.Marshal(cases)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(out, data, 0o644); err != nil {
		t.Fatal(err)
	}
}

func sequence2Scalar(s *d2graph.Scalar) any {
	if s == nil {
		return nil
	}
	return s.Value
}

func sequence2AbsID(o *d2graph.Object) string {
	if o == nil {
		return ""
	}
	return o.AbsID()
}

func sequence2ChildIDs(o *d2graph.Object) []string {
	children := make([]string, 0, len(o.ChildrenArray))
	for _, child := range o.ChildrenArray {
		children = append(children, child.AbsID())
	}
	return children
}

func sequence2Objects(objects []*d2graph.Object) []map[string]any {
	result := make([]map[string]any, 0, len(objects))
	for _, o := range objects {
		refs := make([]map[string]string, 0, len(o.References))
		for _, ref := range o.References {
			refs = append(refs, map[string]string{"scope": sequence2AbsID(ref.ScopeObj)})
		}
		record := map[string]any{
			"abs": o.AbsID(), "id": o.ID, "id_val": o.IDVal, "parent": sequence2AbsID(o.Parent),
			"shape": o.Shape.Value, "label": o.Label.Value, "lw": o.LabelDimensions.Width, "lh": o.LabelDimensions.Height,
			"children": sequence2ChildIDs(o), "order": o.SequenceOrder, "decl": o.SequenceDeclarationIndex, "refs": refs,
			"vgap": sequence2Scalar(o.VerticalGap), "hgap": sequence2Scalar(o.HorizontalGap),
			"w_attr": sequence2Scalar(o.WidthAttr), "h_attr": sequence2Scalar(o.HeightAttr),
			"near": o.LabelPosition, "icon": o.Icon != nil, "icon_near": o.IconPosition,
			"branched": o.Sequence != nil && o.Sequence.Branched, "z": o.ZIndex,
			"is_3d": sequence2Scalar(o.Style.ThreeDee) == "true", "multiple": sequence2Scalar(o.Style.Multiple) == "true",
			"stroke": sequence2Scalar(o.Style.Stroke), "stroke_dash": sequence2Scalar(o.Style.StrokeDash),
		}
		if o.Box != nil {
			record["w"], record["h"] = o.Width, o.Height
			if o.TopLeft != nil {
				record["x"], record["y"] = o.TopLeft.X, o.TopLeft.Y
			}
		}
		result = append(result, record)
	}
	return result
}

func sequence2Edges(edges []*d2graph.Edge) []map[string]any {
	result := make([]map[string]any, 0, len(edges))
	for _, e := range edges {
		refs := make([]map[string]string, 0, len(e.References))
		for _, ref := range e.References {
			refs = append(refs, map[string]string{"scope": sequence2AbsID(ref.ScopeObj)})
		}
		route := make([][2]float64, 0, len(e.Route))
		for _, p := range e.Route {
			route = append(route, [2]float64{p.X, p.Y})
		}
		record := map[string]any{
			"src": e.Src.AbsID(), "dst": e.Dst.AbsID(), "life": d2sequence.IsLifelineEnd(e.Dst), "index": e.Index,
			"src_arrow": e.SrcArrow, "dst_arrow": e.DstArrow, "order": e.SequenceOrder,
			"decl": e.SequenceDeclarationIndex, "num": e.SequenceNumber, "refs": refs,
			"vgap": sequence2Scalar(e.VerticalGap), "label": e.Label.Value, "lw": e.LabelDimensions.Width, "lh": e.LabelDimensions.Height,
			"near": sequence2Scalar(e.Attributes.LabelPosition), "pos": e.LabelPosition, "pct": e.LabelPercentage,
			"stroke": sequence2Scalar(e.Style.Stroke), "stroke_dash": sequence2Scalar(e.Style.StrokeDash),
			"stroke_width": sequence2Scalar(e.Style.StrokeWidth), "z": e.ZIndex, "route": route,
		}
		sequence2Arrowhead(record, "src", e.SrcArrowhead)
		sequence2Arrowhead(record, "dst", e.DstArrowhead)
		result = append(result, record)
	}
	return result
}

func sequence2Arrowhead(record map[string]any, side string, a *d2graph.Attributes) {
	if a == nil {
		return
	}
	record[side+"_arrow_shape"] = a.Shape.Value
	record[side+"_label"] = a.Label.Value
	record[side+"_lw"], record[side+"_lh"] = a.LabelDimensions.Width, a.LabelDimensions.Height
	if a.Style.Filled != nil {
		if filled, err := strconv.ParseBool(a.Style.Filled.Value); err == nil {
			record[side+"_filled"] = filled
		}
	}
}
