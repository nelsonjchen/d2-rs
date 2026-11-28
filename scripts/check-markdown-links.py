#!/usr/bin/env python3
"""Goldmark oracle fixture generator (recipe `goldmark-link`, tools/fixtures/goldmark-markdown.toml).

Builds tools/markdown-link-oracle/main.go against the pinned Goldmark module, captures
its results for the requests below and writes them to the staged recipe
output. Run through `uv run --no-project python scripts/regen-fixtures.py
--only goldmark-link`; `cargo test -p d2-rs-text --features oracle-fixtures`
performs the native comparison (docs/FIXTURES.md).
"""
import json
import subprocess
from references import ROOT
from fixture_recipe import write_request_fixture
from goldmark_oracle import build, prepare_module

harness = ROOT / 'tools/markdown-link-oracle/main.go'
module, trace_dep = prepare_module('markdown-link-oracle', harness, copy_goldmark=True)
assert trace_dep is not None
dep = trace_dep
binary = build(module, overlay={
    str(dep / 'parser/oracle_links.go'): str(harness.with_name('oracle_links.go.txt')),
    str(dep / 'extension/oracle_table.go'): str(harness.with_name('oracle_table.go.txt')),
})
from itertools import product
requests=[]
inputs=[b'',b' ',b'\t\n',b'url',b'url tail',b'url)',b')',b'()',b'(a(b)c)',b'(unclosed',b'<url>',b'<>',b'<a b>',b'<a\nb>',b'<unclosed',b'<a\\>b>',b'"title"',b"'title'",b'(title)',b'""',b'"a\n b"',b'"a\n\n b"',b'(a(b)c)',b'"a\\"b"',b'"${x}"',b'"`code`"',b'\n  <url>',b'  "title"', '😀(é)'.encode(),b'\xff',b'url\r\n',b'"a\r\nb"']
for byte in range(256):
    inputs += [b'<a\\'+bytes([byte])+b'b>',b'"a\\'+bytes([byte])+b'b"',b'a'+bytes([byte])+b'b']
for data,kind,padding,force in product(inputs,['destination','title'],[0,2],[False,True]):
    whole=[{'Start':0,'Stop':len(data),'Padding':padding,'ForceNewline':force}] if data else []
    lines=[];offset=0
    # Split only on LF, matching the upstream reader's source segmentation.
    chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:lines.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':force})
        offset+=n
    for segments in [whole,lines]:requests.append({'Source':data.hex(),'Kind':kind,'Segments':segments})

reference_inputs = [b'', b'[x]: url', b'[x]: <>', b'[x]: url "title"', b'[x]: url\n"title"', b'[x]: url\n"unclosed', b'[x]: url "unclosed', b'[x]: url\n"title" trailing', b'[x]: url "title" trailing', b'[x]: url\nnext', b'[ ]: url', b'[]: url', b'[a[b]]: url', b'[x] url', b'[x]:', b'[x]:\n', b'[x]: url\n\n', b'[a\nb]: <url>', b'[x]: url ""']
for byte in range(256):
    reference_inputs += [b'[a'+bytes([byte])+b'b]: url "title"', b'[x]: a'+bytes([byte])+b'b', b'[x]: url "a'+bytes([byte])+b'b"']
for data,padding,force in product(reference_inputs,[0,2],[False,True]):
    lines=[];offset=0
    chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:lines.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':force})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':'reference','Segments':lines})

# Exercise the original paragraph transformer on the helper corpus and on
# consecutive definitions, blank lines, title fallbacks and intervening text.
extract_inputs = reference_inputs + [
    a + b'\n' + b for a,b in product(
        [b'[a]: one', b'[a]: one "title"', b'[a]: one\n"unclosed', b'\n[a]: one', b'[a]: one\n"title" trailing'],
        [b'[b]: two', b'[a]: duplicate', b'paragraph', b'\n[b]: two', b'[b]: two\nnext'])
]
for data in extract_inputs:
    lines=[];offset=0
    chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:lines.append({'Start':offset,'Stop':offset+n,'Padding':0,'ForceNewline':False})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':'extract','Segments':lines})

import re
fold_source=(dep/'util/unicode_case_folding.gen.go').read_text()
fold_keys=[int(v.strip(),0) for v in re.search(r'var _unicodeCaseFoldingFrom = .*?\{(.*?)\}',fold_source).group(1).split(',') if v.strip()]
normal_inputs=[b'', b'  a \t b\r\n', b'A\vB\fC', 'Straße Σςσ İ K ﬃ'.encode()]
for key in fold_keys:
    normal_inputs += [chr(key).encode(), b' \tA'+chr(key).encode()+b'\r\n B ']
for b in range(256):
    normal_inputs += [bytes([b]), b' A'+bytes([b])+b'B ', b'\xf0'+bytes([b])+b'\x80A']
for data in normal_inputs:
    requests.append({'Source':data.hex(),'Kind':'normalize','Segments':[]})

registry_inputs=[b'',b'A\na\nA',b' a \na\nA',b'\na\n', 'Straße\nSTRASSE\nstraße'.encode(), 'Σ\nς\nσ'.encode()]
for byte in range(256):
    registry_inputs.append(b' A'+bytes([byte])+b'B \na'+bytes([byte])+b'b\nmissing')
for key in fold_keys:
    label=chr(key).encode()
    registry_inputs.append(label+b'\n'+label+b'\nA')
for data in registry_inputs:
    requests.append({'Source':data.hex(),'Kind':'registry','Segments':[]})

from itertools import permutations
for n in range(1,7):
    segments=[{'Start':i*7,'Stop':i*7+1+i%2,'Padding':0,'ForceNewline':False} for i in range(n)]
    for order in permutations(range(n)):
        requests.append({'Source':bytes(order).hex(),'Kind':'labels','Segments':segments})

for n in range(6):
    for ops in product(range(5),repeat=n):
        requests.append({'Source':bytes(ops).hex(),'Kind':'bottoms','Segments':[]})

opening_inputs=[b'',b'[',b'![',b'!',b'![a[b',b'[a\n![b',b'!![a',b'[x]']
for n in range(5):
    opening_inputs += [bytes(v) for v in product(b'[!ab',repeat=n)]
for data in opening_inputs:
    for padding in [0,2]:
        lines=[];offset=0
        chunks=data.split(b'\n')
        for i,chunk in enumerate(chunks):
            n=len(chunk)+(i<len(chunks)-1)
            if n:lines.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':False})
            offset+=n
        requests.append({'Source':data.hex(),'Kind':'openclose','Segments':lines})

parse_inputs=[b'',b'[x]',b'[x]()',b'[x](url)',b'![x](url)',b'[x][a]',b'[x][]',b'[x][missing]',b'[x](bad',b'[x][',b'[[x](u)](v)',b'[![x](u)](v)',b'![a [x](u)](v)',b'[x](u "t")',b'[x](u \'t\')',b'[x](u (t))',b'[x](u "bad)',b'[x](<>)',b'[x](u\n"title")', 'Straße [Straße]'.encode(), b'['+b'a'*1000+b'](u)']
for label,dest,tail in product([b'x',b'a',b'no',b'![x]',b'[x]',b''],[b'',b'u',b'<a b>',b'(a)',b'u "t"',b'u "bad'],[b'',b' tail',b'[a]']):
    parse_inputs.append(b'['+label+b']('+dest+b')'+tail)
for n in range(5):
    parse_inputs += [bytes(v) for v in product(b'[!]',repeat=n)]

for mark,label,dest in product([b'*',b'**',b'_',b'__'],[b'x',b'[a]',b'![a](v)'],[b'(u)',b'[a]',b'']):
    parse_inputs += [mark+b'['+mark+label+mark+b']'+dest+mark, b'['+mark+label+mark+b']'+dest, mark+b'['+label+b']'+dest+mark]

tick=bytes([96])
for content,opener,closer in product([b'[x]',b'[x](u)',b'*a*',b'![x](u)',b' a ',b' ',b'a\nb',b'a'+tick+b'b',b''],[tick,tick*2,tick*3],[b'',tick,tick*2,tick*3]):
    code=opener+content+closer
    parse_inputs += [code,b'['+code+b'](u)',b'*'+code+b'*']

auto_inputs=[b'',b'a@b',b'a@b.c',b'a@-b',b'a@b-',b'a@b..c',b'mailto:a@b',b'http:x',b'a:x',b'ab:',b'foo+.-:bar',b'http:a b',b'a@b:foo']
for byte in range(256):
    auto_inputs += [bytes([byte])+b'a:x', b'ab:'+bytes([byte])+b'x',b'a'+bytes([byte])+b'@b',b'a@b'+bytes([byte])+b'c']
for n in [0,1,2,31,32,33,34,61,62,63,64,65]:
    auto_inputs += [b'a'*n+b':x',b'a@'+b'b'*n,b'a@b'+b'-'*n+b'c',b'a@'+b'b'*n+b'.c',b'a@b'+b'-'*n]
for data in auto_inputs:
    requests.append({'Source':data.hex(),'Kind':'autoindex','Segments':[]})
    parse_inputs.append(b'<'+data+b'>')
for data in [b'<a@b>',b'<http:x>',b'<a@b->']:
    parse_inputs += [b'['+data+b'](u)',b'*'+data+b'*',bytes([96])+data+bytes([96])]

for opener,closer in [(b'<!--',b'-->'),(b'<?',b'?>'),(b'<!DOCTYPE ',b'>'),(b'<![CDATA[',b']]>')]:
    for body,end in product([b'',b'x',b'[x](u)',b'*a*',b'a\nb',b'--',b'$'+b'{x}',b'\xff'],[closer,b'',closer+b'tail']):
        data=opener+body+end
        parse_inputs += [data,b'['+data+b'](u)',b'*'+data+b'*']
parse_inputs += [b'<!-->',b'<!--->',b'<!--a--b-->',b'<!lower>',b'<!A>',b'<![CDATA[x]>']
for data in parse_inputs:
    segments=[];offset=0;chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:segments.append({'Start':offset,'Stop':offset+n,'Padding':0,'ForceNewline':False})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':'parse','Segments':segments})

raw_inputs=[b'',b'<!-->',b'<!--->',b'<!--',b'<?',b'<!A',b'<!lower>',b'<![CDATA[',b'<!--a\nb-->',b'<?a\nb?>']
for byte in range(256):
    for opener,closer in [(b'<!--',b'-->'),(b'<?',b'?>'),(b'<!A ',b'>'),(b'<![CDATA[',b']]>')]:
        raw_inputs += [opener+b'a'+bytes([byte])+b'b'+closer,opener+bytes([byte])]
for data,padding,force in product(raw_inputs,[0,2],[False,True]):
    segments=[];offset=0;chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:segments.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':force})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':'rawdelimited','Segments':segments})

tag_inputs=[b'',b'<a>',b'</a>',b'<a/>',b'<a b=c>',b'<a b="c">',b"<a b='c'>",b'<a\r>',b'<a\r\n>',b'<a b>',b'<a b=>',b'<1>',b'<a-b>',b'<a:b>',b'<a b=c/>tail']
for byte in range(256):
    tag_inputs += [b'<'+bytes([byte])+b'a>',b'<a'+bytes([byte])+b'>',b'<a '+bytes([byte])+b'=x>',b'<a b='+bytes([byte])+b'>',b'<a b="x'+bytes([byte])+b'y">']
for name,space,attribute,ending in product([b'a',b'A-b',b'1a'],[b' ',b'\r',b'\r\n',b'\n\n',b'\t'],[b'b',b'b=c',b'b = "x y"',b"b='x\ny'",b'b =',b'b=c d=e',b':_=x'],[b'>',b'/>',b' >',b'\r>',b'']):
    tag_inputs.append(b'<'+name+space+attribute+ending)
for data,kind in product(tag_inputs,['tagopen','tagclose']):
    if kind=='tagclose' and data.startswith(b'<') and not data.startswith(b'</'):data=b'</'+data[1:]
    requests.append({'Source':data.hex(),'Kind':kind,'Segments':[]})

reader_tags=tag_inputs[:15]+[b'<a>tail',b'</a>tail',b'<a x="hi\nthere">tail',b'<a x="unterminated',b'<a x="'+bytes.fromhex('efbfbd')+b'">',b'not a tag']
reader_tags += [b'<a x="'+bytes([v])+b'">tail' for v in range(256)]
reader_tags += [b'</'+v[1:] for v in reader_tags if v.startswith(b'<') and not v.startswith(b'</')]
for data,closing,padding,force in product(reader_tags,[False,True],[0,2],[False,True]):
    segments=[];offset=0;chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:segments.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':force})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':'tagreadclose' if closing else 'tagreadopen','Segments':segments})

raw_tag_inputs=tag_inputs+[b'</'+v[1:] for v in tag_inputs if v.startswith(b'<') and not v.startswith(b'</')]
for data,padding,force in product(raw_tag_inputs,[0,2],[False,True]):
    segments=[];offset=0;chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:segments.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':force})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':'rawtag','Segments':segments})

inline_inputs=[b'',b'a',b'a\n',b'a \n',b'a  \n',b'a\\\n',b'a\\\r\n',b'a  \r\n',b'a\\\\\n',b'\n',b'\r\n',b'\\*x*',b'\\[x]',b'~~x~~',b'[~~x~~](u)',b'**a**',b'<a x="y">z</a>',bytes([96])+b'a'+bytes([96]),b'a\n\nb']
inline_inputs += parse_inputs[:60]
for first,ending,second in product([b'a',b'*a*',b'[x]',bytes([96])+b'a'+bytes([96]),b'<a@b>',b'\\'],[b'\n',b' \n',b'  \n',b'\\\n',b'\\\\\n',b'\r\n',b'  \r\n'],[b'b',b'*b*',b'[a]',b'',b'~~b~~']):
    inline_inputs.append(first+ending+second)
for data,kind,padding,force in product(inline_inputs,['inline','inlineescaped','inlinestrike','inlineraw'],[0,2],[False,True]):
    segments=[];offset=0;chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:segments.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':force})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':kind,'Segments':segments})

paragraph_inputs=[b'',b'a',b' a ',b' a\n b ',b'a\n\nb',b' \t\r\n',b'\v',b'\f',b'[x]: u\ntext',b'  a  \n  b  ',b'a\r\nb\r\n']
for byte in range(256):
    paragraph_inputs += [b' '+bytes([byte])+b' \n next ',bytes([byte])]
for data,kind,padding,force in product(paragraph_inputs,['paragraph','paragraphclear'],[0,2],[False,True]):
    segments=[];offset=0;chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:segments.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':force})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':kind,'Segments':segments})

reference_paragraph_inputs=[b'',b'[x]: u',b'[x]: u\n[x]',b'[x]: u\n[x]: v\n[x]',b' [x]: <u> "t"\n [x][]',b'[x]: u\n"bad\n[x]',b'[x]: u\n"title" trailing\n[x]',b'[x]: u\n[a]: v\n[x][a]',b'normal [x]', '[Straße]: u\n[STRASSE]'.encode()]
for label,destination,tail in product([b'x',b'X',b' x ',b'a'],[b'u',b'<>',b'u "title"',b'u (title)',b'u "bad'],[b'',b'\n[x]',b'\n[x]: duplicate\n[x]',b'\ntext [x](v)',b'\n![x]']):
    reference_paragraph_inputs.append(b'['+label+b']: '+destination+tail)
for data,kind,padding,force in product(reference_paragraph_inputs,['refparagraph','refparagraphmutate'],[0,2],[False,True]):
    segments=[];offset=0;chunks=data.split(b'\n')
    for i,chunk in enumerate(chunks):
        n=len(chunk)+(i<len(chunks)-1)
        if n:segments.append({'Start':offset,'Stop':offset+n,'Padding':padding,'ForceNewline':force})
        offset+=n
    requests.append({'Source':data.hex(),'Kind':kind,'Segments':segments})

table_inputs=[b'',b'-',b'---',b'---\n',b'|---|',b':--|--:|:--:',b'  --- | ---',b'    --- | ---',b'||',b'a|b|c',b'| a | b |',b' a \n',b'a\\|b|c',bytes([96])+b'a\\|b'+bytes([96])+b'|c',b'a|',b'|a',b'|',b'a||b']
for byte in range(256):
    table_inputs += [b'--'+bytes([byte])+b'--|:--:',b'a'+bytes([byte])+b'|b']
for data,padding,force in product(table_inputs,[0,2],[False,True]):
    segment={'Start':0,'Stop':len(data),'Padding':padding,'ForceNewline':force}
    requests.append({'Source':data.hex(),'Kind':'tabledelimiter','Segments':[segment]})
    for kind,alignments in product(['tablerow','tablerowheader'],[None,[],[1],[1,2,3]]):
        requests.append({'Source':data.hex(),'Kind':kind,'Segments':[segment],'Alignments':alignments})
for prefix,header,delimiter,body in product([b'',b'intro\n'],[b'a|b\n',b'a|b|c\n',b'|a|b|\n',bytes([96])+b'a\\|b'+bytes([96])+b'|c\n'],[b'-|-\n',b':-|-:\n',b'---\n',b'bad\n-|-\n'],[b'',b'c|d\n',b'c\n',b'c|d|e\n']):
    data=prefix+header+delimiter+body
    for padding,force in product([0,2],[False,True]):
        segments=[];offset=0
        for line in data.splitlines(keepends=True):
            segments.append({'Start':offset,'Stop':offset+len(line),'Padding':padding,'ForceNewline':force});offset+=len(line)
        requests.append({'Source':data.hex(),'Kind':'tableparagraph','Segments':segments})
for cell,other,body in product([b'a',bytes([96])+b'a\\|b'+bytes([96]),bytes([96])+b'a\\|b\\|c'+bytes([96]),b'a\\|b',bytes([96])+b'\\|'+bytes([96]),bytes([96])+b'unclosed\\|b'],[b'd',b'd\\|e'],[b'',b'f|g\n']):
    data=cell+b'|'+other+b'\n-|-\n'+body
    for padding,force in product([0,2],[False,True]):
        segments=[];offset=0
        for line in data.splitlines(keepends=True):
            segments.append({'Start':offset,'Stop':offset+len(line),'Padding':padding,'ForceNewline':force});offset+=len(line)
        requests.append({'Source':data.hex(),'Kind':'tableinline','Segments':segments})
block_inputs=[b'',b'>',b'>\n',b'>\ttext\n',b' > text',b'    >x',b'---',b'* * *',b'___\n',b'-_*',b'\t---']
for byte in range(256):block_inputs += [b'>'+bytes([byte])+b'x\n',b'-'+bytes([byte])+b'--\n']
for data,padding,offset,kind in product(block_inputs,[0,1,3],[0,1,2],['blockquote','thematic']):
    source=b'x'*offset+data
    requests.append({'Source':source.hex(),'Kind':kind,'Segments':[{'Start':offset,'Stop':len(source),'Padding':padding,'ForceNewline':False}]})
code_inputs=[b'',b'x',b'    x',b'\tx',b'   \tx',b'    \tx',b'    x\n\n    y\n\nplain',b'    x\n  \n\ty',b'    x\n    ']
for byte in range(256):code_inputs += [b'    '+bytes([byte])+b'\n',b'    x\n'+bytes([byte])+b'   y\n']
for data,padding,offset in product(code_inputs,[0,1,3],[0,1,2]):
    source=b'x'*offset+data;segments=[];start=offset
    for line in data.splitlines(keepends=True):
        segments.append({'Start':start,'Stop':start+len(line),'Padding':padding,'ForceNewline':False});start+=len(line)
    if not segments:segments=[{'Start':offset,'Stop':offset,'Padding':padding,'ForceNewline':False}]
    requests.append({'Source':source.hex(),'Kind':'codeblock','Segments':segments})
for mark,indent,info,body in product([bytes([96])*3,b'~~~',b'~~'],[b'',b' ',b'   ',b'\t'],[b'',b' rust',b' x'+bytes([96])+b'y'],[b'body\n',b'\tbody\n',b'  body\n',b'\n',b'    \n']):
    data=indent+mark+info+b'\n'+body+mark+b'\n'
    for padding in [0,1,3]:
        segments=[];offset=0
        for line in data.splitlines(keepends=True):
            segments.append({'Start':offset,'Stop':offset+len(line),'Padding':padding,'ForceNewline':False});offset+=len(line)
        requests.append({'Source':data.hex(),'Kind':'fenceblock','Segments':segments})
for byte in range(256):
    for prefix in [b'',b' ',b'   ',b'    ',b'\t']:
        for data in [b'=='+bytes([byte]),b'--'+bytes([byte]),bytes([byte])+b'--',b'---\n']:
            requests.append({'Source':(prefix+data).hex(),'Kind':'setextbar','Segments':[]})
for count,tail,padding in product(range(1,9),[b'',b'\n',b' title',b' title ###',b' ### ',b'x',b'\ttext #',b'  a#',b'  a ## x'],[0,1,3]):
    data=b'#'*count+tail
    requests.append({'Source':data.hex(),'Kind':'atx','Segments':[{'Start':0,'Stop':len(data),'Padding':padding,'ForceNewline':False}]})
for byte,padding,offset in product(range(256),[0,1,3],[0,2]):
    for data in [b'#'+bytes([byte])+b'title',b'## title'+bytes([byte])+b'###',b'### '+bytes([byte])+b' #']:
        source=b'x'*offset+data
        requests.append({'Source':source.hex(),'Kind':'atx','Segments':[{'Start':offset,'Stop':len(source),'Padding':padding,'ForceNewline':False}]})
list_inputs=[b'',b'-',b'* x',b'+\t',b'1.',b'1. x',b'0) x',b'123456789. x',b'1234567890. x',b'    - x',b'\t- x',b'-\n',b'-  x\n',b'-\t x\n',b'1) x\n',b'1)    x\n']
for byte in range(256):
    list_inputs += [b'-'+bytes([byte]), b'1.'+bytes([byte]), b'  - '+bytes([byte])+b'\n']
for data in list_inputs:
    requests.append({'Source':data.hex(),'Kind':'listitem','Segments':[]})
html_inputs=[b'<!-- one\n two -->\n',b'<?pi\nmore ?>\n',b'<!DOCTYPE html>\n',b'<![CDATA[\nbody\n]]>\n',b'<script>\nbody\n</script>\n',b'<div>\nbody\n\n',b'<custom>\nbody\n\n',b'<x>\nbody\n',b'<x class>\n',b'<x class="v">\n',b'<x class=\'v\'>\n',b'<x class=v>\n',b'<x a=\"\">\n',b'<x a=\'\'>\n',b'<x a = v>\n',b'<x a=bad> trailing\n',b'<x a=`bad`>\n',b'<x a=>\n',b'<x a b>\n',b'<x/>\n',b'<x />   \n',b'</ x>\n',b'</x class>\n',b'<div\tclass>\n',b'<div\x00>\n',b'<scriptish>\n',b'<script /x>\n',b'<SCRIPT>\n',b'<SCRIPT>\n</ScRiPt>\n',b'<div> trailing\n',b'    <x>\n',b'   <x>\n',b'    <div>\n',b'<!A\x00>\n',b'<!a>\n']
for byte in range(256):
    html_inputs += [b'<x'+bytes([byte])+b'>\n', b'<div '+bytes([byte])+b'>\n', b'<!--'+bytes([byte])+b'-->\n']
for data,padding in product(html_inputs,[0,1,3]):
    segments=[];offset=0
    for line in data.splitlines(keepends=True):
        segments.append({'Start':offset,'Stop':offset+len(line),'Padding':padding,'ForceNewline':False});offset+=len(line)
    requests.append({'Source':data.hex(),'Kind':'htmlblock','Segments':segments})
for bar,padding,mode in product([b'---\n',b'===\n',b' - \n',b' ===',b'bad',b'    ---'],[0,1,3],['setextlife','setextempty','setextnext','setextnextempty']):
    data=b'title\n'+bar
    requests.append({'Source':data.hex(),'Kind':mode,'Segments':[{'Start':0,'Stop':6,'Padding':0,'ForceNewline':False},{'Start':6,'Stop':len(data),'Padding':padding,'ForceNewline':False}]})
requests=list({json.dumps(q,sort_keys=True):q for q in requests}.values())
results = json.loads(subprocess.run([str(binary)], input=json.dumps(requests).encode(), stdout=subprocess.PIPE, check=True).stdout)
assert len(results) == len(requests)
write_request_fixture('crates/d2-rs-text/tests/fixtures/link.json', requests, results)
print(f'{len(requests)} Goldmark link-value requests captured')
