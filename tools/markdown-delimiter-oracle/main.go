// SPDX-License-Identifier: MPL-2.0
package main

import (
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"

	"github.com/yuin/goldmark/v2/ast"
	"github.com/yuin/goldmark/v2/parser"
	"github.com/yuin/goldmark/v2/text"
	"github.com/yuin/goldmark/v2/util"
)

type processor struct{ Allowed string }

func (p processor) IsDelimiter(b byte) bool {
	for i := range len(p.Allowed) {
		if p.Allowed[i] == b {
			return true
		}
	}
	return false
}
func (p processor) CanOpenCloser(a, b *parser.Delimiter) bool { return a.Char == b.Char }
func (p processor) OnMatch(n int) ast.Node {
	if n == 1 {
		return ast.NewEmphasis()
	}
	return ast.NewStrong()
}

type request struct {
	Line    string
	Before  int32
	Minimum int
	Allowed string
}

// Keep the supplied preceding rune, including values that cannot appear in
// UTF-8, and let Goldmark's block reader handle the delimiter run itself.
type scanReader struct {
	text.Reader
	before rune
}

func (r scanReader) PrecedingCharacter() rune { return r.before }

type delimiterSpec struct {
	CanOpen        bool         `json:"can_open"`
	CanClose       bool         `json:"can_close"`
	Length         int          `json:"length"`
	OriginalLength int          `json:"original_length"`
	Char           byte         `json:"char"`
	Segment        text.Segment `json:"segment"`
}

func (s delimiterSpec) make() *parser.Delimiter {
	d := parser.NewDelimiter(s.CanOpen, s.CanClose, s.Length, s.Char, processor{"*_"})
	d.OriginalLength = s.OriginalLength
	d.Value = text.NewSingleLineValueFromSegment(s.Segment, text.IdentityDecoder)
	return d
}

func snapshot(d *parser.Delimiter) any {
	return map[string]any{
		"can_open": d.CanOpen, "can_close": d.CanClose, "length": d.Length,
		"original_length": d.OriginalLength, "char": d.Char, "index": d.Value.Index(),
	}
}

func consumption() {
	var requests []struct {
		Opener delimiterSpec
		Closer delimiterSpec
		Count  int
	}
	if err := json.NewDecoder(os.Stdin).Decode(&requests); err != nil {
		panic(err)
	}
	results := make([]any, 0, len(requests))
	for _, q := range requests {
		opener, closer := q.Opener.make(), q.Closer.make()
		before := opener.CalcConsumption(closer)
		opener.ConsumeCharacters(q.Count)
		closer.ConsumeCharacters(q.Count)
		results = append(results, map[string]any{"before": before, "after": opener.CalcConsumption(closer), "opener": snapshot(opener), "closer": snapshot(closer)})
	}
	if err := json.NewEncoder(os.Stdout).Encode(results); err != nil {
		panic(err)
	}
}
func main() {
	if len(os.Args) > 1 && os.Args[1] == "consume" {
		consumption()
		return
	}
	if len(os.Args) > 1 && os.Args[1] == "ranges" {
		ranges := make([][3]int, 0)
		start, previous := 0, 0
		for i := 0; i <= 0x110000; i++ {
			flags := 0
			if i < 0x110000 {
				if util.IsPunctRune(rune(i)) {
					flags |= 1
				}
				if util.IsSpaceRune(rune(i)) {
					flags |= 2
				}
			}
			if flags != previous {
				if previous != 0 {
					ranges = append(ranges, [3]int{start, i - 1, previous})
				}
				start = i
				previous = flags
			}
		}
		if err := json.NewEncoder(os.Stdout).Encode(ranges); err != nil {
			panic(err)
		}
		return
	}
	var requests []request
	if err := json.NewDecoder(os.Stdin).Decode(&requests); err != nil {
		panic(err)
	}
	results := make([]any, 0, len(requests))
	for _, q := range requests {
		line, err := hex.DecodeString(q.Line)
		if err != nil {
			panic(err)
		}
		block := text.NewBlockReader(line, []text.Segment{text.NewSegment(0, len(line))}, text.IdentityDecoder)
		reader := scanReader{Reader: block, before: rune(q.Before)}
		// A bare context exercises delimiter classification without enabling
		// the full parser's simple-emphasis fast path.
		switch node := parser.ParseDelimiter(reader, q.Minimum, processor{q.Allowed}, parser.NewContext()).(type) {
		case nil:
			results = append(results, nil)
		case *parser.Delimiter:
			results = append(results, snapshot(node))
		case interface{ TextLength() int }:
			results = append(results, map[string]int{"consume_text": node.TextLength()})
		default:
			panic(fmt.Sprintf("unexpected delimiter parser result %T", node))
		}
	}
	if err := json.NewEncoder(os.Stdout).Encode(results); err != nil {
		panic(err)
	}
}
