// SPDX-License-Identifier: MPL-2.0
package main

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"strings"

	"github.com/yuin/goldmark/v2/ast"
	"github.com/yuin/goldmark/v2/extension"
	"github.com/yuin/goldmark/v2/parser"
	"github.com/yuin/goldmark/v2/text"
	"github.com/yuin/goldmark/v2/util"
)

type request struct {
	Source     string
	Segments   []text.Segment
	Kind       string
	Alignments []int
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
	if q.Kind == "setextlife" || q.Kind == "setextempty" || q.Kind == "setextnext" || q.Kind == "setextnextempty" {
		return parser.OracleSetextLifecycle(source, q.Segments, q.Kind)
	}
	if q.Kind == "atx" {
		return parser.OracleATX(source, q.Segments[0])
	}
	if q.Kind == "setextbar" {
		return parser.OracleSetext(source)
	}
	if q.Kind == "listitem" {
		return parser.OracleListItem(source)
	}
	if q.Kind == "fenceblock" {
		return parser.OracleCodeBlock(source, q.Segments, true)
	}
	if q.Kind == "codeblock" {
		return parser.OracleCodeBlock(source, q.Segments, false)
	}
	if q.Kind == "blockquote" || q.Kind == "thematic" {
		return parser.OracleSimpleBlock(source, q.Segments[0], q.Kind)
	}
	if q.Kind == "htmlblock" {
		return parser.OracleHTMLBlock(source, q.Segments)
	}
	if q.Kind == "tableparagraph" || q.Kind == "tableinline" {
		return extension.OracleTableParagraph(source, q.Segments, q.Kind == "tableinline")
	}
	if strings.HasPrefix(q.Kind, "table") {
		return extension.OracleTable(source, q.Segments[0], q.Alignments, q.Kind)
	}
	if q.Kind == "refparagraph" || q.Kind == "refparagraphmutate" {
		return parser.OracleReferenceParagraph(source, q.Segments, q.Kind == "refparagraphmutate")
	}
	if strings.HasPrefix(q.Kind, "inline") {
		var extra parser.Extension
		if q.Kind == "inlinestrike" {
			extra = extension.NewStrikethroughParser()
		}
		return parser.OracleInlineBlock(source, q.Segments, q.Kind == "inlineescaped", q.Kind == "inlineraw", extra)
	}
	if q.Kind == "tagreadopen" || q.Kind == "tagreadclose" {
		return parser.OracleTagMatch(source, q.Segments, q.Kind == "tagreadclose")
	}
	if q.Kind == "tagopen" || q.Kind == "tagclose" {
		return parser.OracleTagPrefix(source, q.Kind == "tagclose")
	}
	if q.Kind == "autoindex" {
		return []int{parser.ScanEmail(source), parser.ScanURL(source)}
	}
	if q.Kind == "parse" {
		return parser.OracleParseLinks(source, q.Segments)
	}
	if q.Kind == "openclose" {
		return parser.OracleLinkOpenClose(source, q.Segments)
	}
	if q.Kind == "bottoms" {
		return parser.OracleLinkBottoms(source)
	}
	if q.Kind == "labels" {
		return parser.OracleLabelStates(q.Segments, source)
	}
	if q.Kind == "registry" {
		pc := parser.NewContext()
		labels := bytes.Split(source, []byte{10})
		refs := []parser.LinkDefinition{}
		keys := [][]byte{}
		for i, label := range labels {
			refs = append(refs, parser.NewLinkDefinition(label, []byte(fmt.Sprint(i)), nil))
			keys = append(keys, append([]byte(nil), label...), []byte(util.ToLinkReference(label)))
		}
		snapshot := func() any {
			values := []any{}
			for _, key := range keys {
				ref, ok := pc.LinkDefinition(string(key))
				if !ok {
					values = append(values, nil)
					continue
				}
				id := -1
				for i, v := range refs {
					if v == ref {
						id = i
						break
					}
				}
				values = append(values, map[string]any{"id": id, "label": hex.EncodeToString(ref.Label()), "destination": hex.EncodeToString(ref.Destination())})
			}
			return values
		}
		rounds := []any{}
		for _, ref := range refs {
			pc.AddLinkDefinition(ref)
			rounds = append(rounds, snapshot())
		}
		for _, label := range labels {
			if len(label) > 0 {
				label[0] ^= 32
			}
		}
		rounds = append(rounds, snapshot())
		return rounds
	}
	if q.Kind == "normalize" {
		return hex.EncodeToString([]byte(util.ToLinkReference(source)))
	}
	decoder := text.NewDecoder()
	r := text.NewBlockReader(source, q.Segments, decoder)
	if q.Kind == "paragraph" || q.Kind == "paragraphclear" {
		p := parser.NewParagraphParser()
		pc := parser.NewContext()
		root := ast.NewDocument()
		node, state := p.Open(root, r, pc)
		if node != nil {
			root.AppendChild(node)
		}
		snap := func(state parser.State) any {
			var lines any
			attached := false
			posValue := -1
			if node != nil {
				lines = append([]text.Segment{}, node.(ast.BlockNode).Source()...)
				attached = node.Parent() != nil
				posValue = node.Pos()
			}
			line, pos := r.Position()
			return map[string]any{"state": int(state), "lines": lines, "attached": attached, "node_pos": posValue, "count": root.ChildCount(), "line": line, "position": pos, "source": hex.EncodeToString(source)}
		}
		rounds := []any{snap(state)}
		if node != nil {
			for {
				r.AdvanceLine()
				state = p.Continue(node, r, pc)
				rounds = append(rounds, snap(state))
				if state&parser.Close != 0 {
					break
				}
			}
			if q.Kind == "paragraphclear" {
				node.(ast.BlockNode).SetSource(nil)
			}
			p.Close(node, r, pc)
			rounds = append(rounds, snap(0))
		}
		return rounds
	}

	if q.Kind == "rawdelimited" || q.Kind == "rawtag" {
		n := parser.NewRawHTMLParser().Parse(ast.NewParagraph(), r, parser.NewContext())
		var value any
		if n != nil {
			v := n.(*ast.RawHTML)
			value = parser.OracleValue(v.Value, source)
		}
		line, pos := r.Position()
		return map[string]any{"value": value, "line": line, "position": pos, "source": hex.EncodeToString(source)}
	}
	if q.Kind == "extract" {
		root := ast.NewDocument()
		paragraph := ast.NewParagraph()
		paragraph.SetSource(q.Segments)
		paragraph.SetBlankPreviousLines(true)
		root.AppendChild(paragraph)
		parser.LinkReferenceParagraphTransformer.Transform(paragraph, text.NewReader(source, decoder), parser.NewContext())
		refs := []any{}
		for n := root.FirstChild(); n != nil; n = n.NextSibling() {
			if ref, ok := n.(*ast.LinkReferenceDefinition); ok {
				item := referenceFields(ref, source)
				item["pos"] = ref.Pos()
				item["blank"] = ref.HasBlankPreviousLines()
				refs = append(refs, item)
			}
		}
		remaining := append([]text.Segment{}, paragraph.Source()...)
		return map[string]any{"references": refs, "remaining": remaining, "removed": paragraph.Parent() == nil, "source": hex.EncodeToString(source)}
	}
	if q.Kind == "reference" {
		ref, start, end := parser.OracleReference(r)
		var data any
		if ref != nil {
			data = referenceFields(ref, source)
		}
		line, pos := r.Position()
		return map[string]any{"reference": data, "start": start, "end": end, "line": line, "position": pos, "source": hex.EncodeToString(source), "peek": r.Peek()}
	}
	value, ok := parser.OracleLinkValue(r, q.Kind == "title")
	line, pos := r.Position()
	var data any
	if ok {
		data = parser.OracleValue(value, source)
	}
	return map[string]any{"value": data, "ok": ok, "line": line, "position": pos, "source": hex.EncodeToString(source), "peek": r.Peek()}
}

func referenceFields(ref *ast.LinkReferenceDefinition, source []byte) map[string]any {
	return map[string]any{
		"label":       parser.OracleValue(ref.Label, source),
		"destination": parser.OracleValue(ref.Destination, source),
		"title":       parser.OracleValue(ref.Title, source),
	}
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
