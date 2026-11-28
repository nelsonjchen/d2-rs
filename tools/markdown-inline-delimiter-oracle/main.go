// SPDX-License-Identifier: MPL-2.0
package main

import (
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"reflect"

	"github.com/yuin/goldmark/v2/ast"
	"github.com/yuin/goldmark/v2/extension"
	"github.com/yuin/goldmark/v2/parser"
	"github.com/yuin/goldmark/v2/text"
)

type call struct {
	Kind    string
	Advance int
}
type request struct {
	Source   string
	Segments []text.Segment
	Calls    []call
}

func evaluate(q request) any {
	source, err := hex.DecodeString(q.Source)
	if err != nil {
		panic(err)
	}
	reader := text.NewBlockReader(source, q.Segments, text.NewDecoder())
	// The bare context exercises the inline entry points without the full
	// parser's delimiter fast path.
	pc := parser.NewContext()
	root := ast.NewParagraph()
	nodes := []ast.Node{root}
	ids := map[ast.Node]int{root: 0}
	id := func(n ast.Node) any {
		if n == nil || reflect.ValueOf(n).IsNil() {
			return nil
		}
		v, ok := ids[n]
		if !ok {
			panic("unregistered node")
		}
		return v
	}
	snapshots := make([]any, 0)
	snapshot := func(returned ast.Node) {
		lineBytes, _ := reader.PeekLine()
		var lineValue any
		if lineBytes != nil {
			lineValue = hex.EncodeToString(lineBytes)
		}
		line, pos := reader.Position()
		rows := make([]any, 0, len(nodes))
		for _, n := range nodes {
			var data any = map[string]any{"kind": "Container"}
			if d, ok := n.(*parser.Delimiter); ok {
				data = map[string]any{
					"kind": "Delimiter", "index": d.Value.Index(),
					"can_open": d.CanOpen, "can_close": d.CanClose,
					"length": d.Length, "original_length": d.OriginalLength, "char": d.Char,
					"previous_delimiter": id(d.PreviousDelimiter), "next_delimiter": id(d.NextDelimiter),
				}
			}
			rows = append(rows, map[string]any{"data": data, "parent": id(n.Parent()), "previous": id(n.PreviousSibling()), "next": id(n.NextSibling()), "first": id(n.FirstChild()), "last": id(n.LastChild()), "child_count": n.ChildCount()})
		}
		state := map[string]any{
			"nodes": rows, "first_delimiter": id(pc.FirstDelimiter()), "last_delimiter": id(pc.LastDelimiter()),
			"returned": nil, "line": line, "position": pos, "text": lineValue, "source": hex.EncodeToString(source),
		}
		switch node := returned.(type) {
		case nil:
		case *parser.Delimiter:
			state["returned"] = id(node)
		case interface{ TextLength() int }:
			// Goldmark's inline dispatcher advances this many bytes and
			// merges the run into text. The parser call itself does neither.
			state["consume_text"] = node.TextLength()
		default:
			panic(fmt.Sprintf("unexpected inline parser result %T", returned))
		}
		snapshots = append(snapshots, state)
	}
	snapshot(nil)
	emphasis := parser.NewEmphasisParser()
	strike := extension.OracleStrikethroughInlineParser()
	for _, c := range q.Calls {
		reader.Advance(c.Advance)
		p := emphasis
		switch c.Kind {
		case "emphasis":
		case "strike":
			p = strike
		default:
			panic("unknown inline parser: " + c.Kind)
		}
		n := p.Parse(root, reader, pc)
		if d, ok := n.(*parser.Delimiter); ok {
			ids[d] = len(nodes)
			nodes = append(nodes, d)
			root.AppendChild(d)
		}
		snapshot(n)
	}
	return snapshots
}
func main() {
	var requests []request
	if err := json.NewDecoder(os.Stdin).Decode(&requests); err != nil {
		panic(err)
	}
	results := make([]any, 0, len(requests))
	for _, q := range requests {
		results = append(results, evaluate(q))
	}
	if err := json.NewEncoder(os.Stdout).Encode(results); err != nil {
		panic(err)
	}
}
