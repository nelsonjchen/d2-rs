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

type operation struct {
	Kind    string
	N       int
	Padding int
	Segment text.Index
	Opener  byte
	Closer  byte
}
type request struct {
	Source     string
	Block      bool
	Segments   []text.Segment
	PeekLine   bool
	Operations []operation
}

func valueSnapshot(v text.Value, source []byte) any {
	return map[string]any{
		"indices": v.Indices(),
		"bytes":   hex.EncodeToString(v.Bytes(source)),
		"decoded": hex.EncodeToString([]byte(v.Value(source))),
		"owned":   v.IsOwned(),
	}
}

func inlineNode(n ast.Node, source []byte) any {
	switch node := n.(type) {
	case *ast.Text:
		return map[string]any{"kind": "Text", "value": valueSnapshot(node.Value, source)}
	case *ast.CodeSpan:
		return map[string]any{"kind": "CodeSpan", "value": valueSnapshot(node.Value, source)}
	default:
		panic("unexpected inline node")
	}
}

func evaluate(q request) (result any) {
	defer func() {
		if recover() != nil {
			result = map[string]any{"panic": true}
		}
	}()
	source, err := hex.DecodeString(q.Source)
	if err != nil {
		panic(err)
	}
	decoder := text.NewDecoder()
	var r text.Reader = text.NewReader(source, decoder)
	if q.Block {
		r = text.NewBlockReader(source, q.Segments, decoder)
	}
	rows := make([]any, 0)
	savedLine, savedPos := r.Position()
	snapshot := func(value any) {
		var lineValue any
		if q.PeekLine {
			line, _ := r.PeekLine()
			if line != nil {
				lineValue = hex.EncodeToString(line)
			}
		}
		line, pos := r.Position()
		rows = append(rows, map[string]any{"source": hex.EncodeToString(r.Source()), "value": value, "line": line, "position": pos, "peek": r.Peek(), "text": lineValue, "offset": r.LineOffset(), "preceding": r.PrecedingCharacter()})
	}
	snapshot(nil)
	for _, op := range q.Operations {
		var value any
		switch op.Kind {
		case "code-span":
			value = inlineNode(parser.NewCodeSpanParser().Parse(ast.NewParagraph(), r, parser.NewContext()), source)
		case "closure":
			closure, ok := parser.OracleFindClosure(r, op.Opener, op.Closer)
			value = map[string]any{"value": valueSnapshot(closure, source), "ok": ok}
		case "value":
			value = valueSnapshot(r.ValueBetween(op.Segment.Start, op.Segment.Stop), source)
		case "advance":
			r.Advance(op.N)
		case "padding":
			r.SetPadding(op.Padding)
		case "advance-padding":
			r.AdvanceAndSetPadding(op.N, op.Padding)
		case "line":
			r.AdvanceLine()
		case "eol":
			r.AdvanceToEOL()
		case "reset":
			r.ResetPosition()
		case "save":
			savedLine, savedPos = r.Position()
		case "restore":
			r.SetPosition(savedLine, savedPos)
		case "rune":
			rn, size, err := r.ReadRune()
			value = map[string]any{"rune": rn, "size": size, "eof": err != nil}
		case "spaces":
			seg, n, ok := r.SkipSpaces()
			value = map[string]any{"segment": seg, "n": n, "ok": ok}
		case "blank":
			seg, n, ok := r.SkipBlankLines()
			value = map[string]any{"segment": seg, "n": n, "ok": ok}
		default:
			panic("unknown operation")
		}
		snapshot(value)
	}
	return rows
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
