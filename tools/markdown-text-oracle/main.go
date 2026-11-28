// SPDX-License-Identifier: MPL-2.0
package main

import (
	"encoding/hex"
	"encoding/json"
	"os"

	"github.com/yuin/goldmark/v2/ast"
	"github.com/yuin/goldmark/v2/parser"
	"github.com/yuin/goldmark/v2/text"
)

type node struct {
	Kind    string
	Segment text.Segment
	Owned   bool
	Soft    bool
	Hard    bool
}

type request struct {
	Source   string
	Children []node
	Segment  text.Segment
}

func makeNode(n node, source []byte, decoder text.Decoder) ast.Node {
	switch n.Kind {
	case "Text":
		value := text.NewSingleLineValueFromSegment(n.Segment, decoder)
		if n.Owned {
			value = text.NewSingleLineValueFromString(string(source[n.Segment.Start:n.Segment.Stop]), decoder)
		}
		t := ast.NewText(value)
		t.SetSoftLineBreak(n.Soft)
		t.SetHardLineBreak(n.Hard)
		return t
	case "CodeSpan":
		return ast.NewCodeSpan(text.MultiLineValue{})
	default:
		panic("unknown node kind")
	}
}

func evaluate(q request) any {
	source, err := hex.DecodeString(q.Source)
	if err != nil {
		panic(err)
	}
	decoder := text.NewDecoder()
	parent := ast.NewParagraph()
	for _, n := range q.Children {
		parent.AppendChild(makeNode(n, source, decoder))
	}
	last := parent.LastChild()
	parser.OracleAppendText(parent, q.Segment, decoder)
	children := make([]any, 0, parent.ChildCount())
	for n := parent.FirstChild(); n != nil; n = n.NextSibling() {
		item := map[string]any{"kind": n.Kind().String()}
		if t, ok := n.(*ast.Text); ok {
			item["index"] = t.Value.Index()
			item["raw_hex"] = hex.EncodeToString(t.Value.Bytes(source))
			item["decoded_hex"] = hex.EncodeToString([]byte(t.Value.Value(source)))
			item["owned"] = t.Value.IsOwned()
			item["soft_line_break"] = t.SoftLineBreak()
			item["hard_line_break"] = t.HardLineBreak()
		}
		children = append(children, item)
	}
	return map[string]any{"reused_last": last == parent.LastChild(), "children": children}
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
