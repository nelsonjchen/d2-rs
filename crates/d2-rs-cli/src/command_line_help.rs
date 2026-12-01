// SPDX-License-Identifier: MPL-2.0
// Template from pinned d2cli/help.go.
r###"{program} {version}
Usage:
  {program} [--watch=false] [--theme=0] file.d2 [file.svg | file.png | file.pdf | file.pptx | file.gif | file.mp4 | file.webm | file.txt]
  {program} layout [name]
  {program} fmt [--check] [--diff] file.d2|file.md|- ...
  {program} play [--theme=0] [--sketch] file.d2
  {program} validate [--warn rule] [--max-warnings count] [--json] file.d2|-
  {program} storyboard file.d2 [board.png]
  {program} lint --motion file.d2
  {program} lsp
  {program} mcp [--root dir]

{program} compiles and renders file.d2 to file.svg | file.png | file.pdf | file.pptx | file.gif | file.mp4 | file.webm | file.txt
It defaults to file.svg if an output path is not provided.

Use - to have d2 read from stdin or write to stdout.

Video exports require FFmpeg 5.1 or newer on PATH with libx264 for MP4 or libvpx-vp9 for WebM.
PNG exports support up to 32768 pixels per dimension, subject to rendering resource limits.

See man d2 for more detailed docs.

Flags:
{flags}

Subcommands:
  {program} layout - Lists available layout engine options with short help
  {program} layout [name] - Display long help for a particular layout engine, including its configuration options
  {program} themes - Lists available themes
  {program} fmt file.d2|file.md|- ... - Format D2 files, D2 code fences in Markdown, or D2 from stdin
	{program} play file.d2 - Opens the file in playground, an online web viewer (https://play.d2lang.com)
  {program} validate file.d2|- - Checks source errors and warnings. Use --warn for optional warnings, --max-warnings 0 to fail on warnings, or --json for JSON output.
  {program} storyboard - Render playback frames with board names and timestamps to a single PNG
  {program} lint --motion - Report motion and readability findings with source locations
  {program} lsp - Run a Language Server Protocol server on stdin and stdout for editors
  {program} mcp - Run a Model Context Protocol server on stdin and stdout for AI clients

See more docs and the source code at https://github.com/d2lang/d2.
Hosted icons at https://icons.d2lang.com.
Playground runner at https://play.d2lang.com.
"###
