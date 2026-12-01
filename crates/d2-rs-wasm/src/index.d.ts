// SPDX-License-Identifier: MPL-2.0

// Types for the browser and bundler entry point, src/index.js: an ES module
// with named exports and no default export. Node resolves the package to the
// CommonJS src/node.cjs instead, typed by src/node.d.cts.

export type InitInput = RequestInfo | URL | Response | WebAssembly.Module | BufferSource;

export interface Runtime {
  default(input?: InitInput | Promise<InitInput>): Promise<void>;
  layout_graph_json(graphJson: string, optionsJson: string): string;
  layout_graph_json_with_cancellation(graphJson: string, optionsJson: string, token: WasmCancellationToken): string;
  layout_d2_json(inputJson: string, optionsJson: string): string;
  layout_d2_json_with_cancellation(inputJson: string, optionsJson: string, token: WasmCancellationToken): string;
  route_edges_d2_json(inputJson: string, optionsJson: string): string;
  route_edges_d2_json_with_cancellation(inputJson: string, optionsJson: string, token: WasmCancellationToken): string;
  compile_d2_source(source: string, optionsJson: string): string;
  compile_d2_target_json(source: string, optionsJson: string): string;
  compile_d2_public_target_json(source: string, optionsJson: string): string;
  compile_d2_public_request_json?(requestJson: string): string;
  validate_d2_public_request_json(requestJson: string): string;
  prepare_d2_public_compile_request_json(requestJson: string): string;
  prepare_d2_public_svg_request_json(requestJson: string): string;
  render_d2_public_source_svg?(source: string, optionsJson: string): string | undefined;
  render_d2_public_request_svg?(requestJson: string): string | undefined;
  parse_d2_source(source: string, optionsJson: string): string;
  format_d2_source(source: string, optionsJson: string): string;
  layout_d2_source(source: string, optionsJson: string): string;
  layout_d2_source_with_cancellation(source: string, optionsJson: string, token: WasmCancellationToken): string;
  render_d2_source(source: string, optionsJson: string): string;
  render_markdown_html(source: string): string;
  complete_d2_source(source: string, optionsJson: string): string;
  board_at_position_json(source: string, optionsJson: string): string;
  reference_ranges_json(source: string, key: string): string;
  reference_ranges_files_json(requestJson: string): string;
  apply_source_edits_json(requestJson: string): string;
  create_root_field_json(requestJson: string): string;
  set_root_field_json(requestJson: string): string;
  delete_root_field_json(requestJson: string): string;
  rename_root_field_json(requestJson: string): string;
  reconnect_edge_json(requestJson: string): string;
  move_object_json(requestJson: string): string;
  encode(script?: string | null): string;
  decode(encoded?: string | null): string;
  version(): string;
  js_version(): string;
  getParentID(id?: string | null): string;
  getCompletions(source?: string | null, line?: number | null, column?: number | null): string;
  getBoardAtPosition(source?: string | null, line?: number | null, column?: number | null): string;
  getRefRanges(filesJson?: string | null, path?: string | null, key?: string | null, boardPathJson?: string | null): string;
  getObjOrder(source?: string | null): string;
  getELKGraph(requestJson?: string | null): string;
}

export class WasmCancellationToken {
  constructor();
  cancel(): void;
  expire(): void;
  is_cancelled(): boolean;
}

export function init(input?: InitInput | Promise<InitInput>): Promise<Runtime>;
export const load: typeof init;
export function raw(): Promise<Runtime>;

export function layoutGraphJson(graphJson: string, optionsJson?: string): Promise<string>;
export function layoutGraphJsonWithCancellation(graphJson: string, optionsJson: string, token: WasmCancellationToken): Promise<string>;
export function layoutD2Json(inputJson: string, optionsJson?: string): Promise<string>;
export function layoutD2JsonWithCancellation(inputJson: string, optionsJson: string, token: WasmCancellationToken): Promise<string>;
export function routeEdgesD2Json(inputJson: string, optionsJson?: string): Promise<string>;
export function routeEdgesD2JsonWithCancellation(inputJson: string, optionsJson: string, token: WasmCancellationToken): Promise<string>;
export function compileD2Source(source: string, optionsJson?: string): Promise<string>;
export function compileD2TargetJson(source: string, optionsJson?: string): Promise<string>;
export function parseD2Source(source: string, optionsJson?: string): Promise<string>;
export function formatD2Source(source: string, optionsJson?: string): Promise<string>;
export function layoutD2Source(source: string, optionsJson?: string): Promise<string>;
export function layoutD2SourceWithCancellation(source: string, optionsJson: string, token: WasmCancellationToken): Promise<string>;
export function renderD2Source(source: string, optionsJson?: string): Promise<string>;
export function renderMarkdownHtml(source: string): Promise<string>;
export function completeD2Source(source: string, optionsJson?: string): Promise<string>;
export function boardAtPositionJson(source: string, optionsJson?: string): Promise<string>;
export function referenceRangesJson(source: string, key: string): Promise<string>;
export function referenceRangesFilesJson(requestJson: string): Promise<string>;
export function applySourceEditsJson(requestJson: string): Promise<string>;
export function createRootFieldJson(requestJson: string): Promise<string>;
export function setRootFieldJson(requestJson: string): Promise<string>;
export function deleteRootFieldJson(requestJson: string): Promise<string>;
export function renameRootFieldJson(requestJson: string): Promise<string>;
export function reconnectEdgeJson(requestJson: string): Promise<string>;
export function moveObjectJson(requestJson: string): Promise<string>;
export function encode(script?: string | null): Promise<string>;
export function decode(encoded?: string | null): Promise<string>;
export function version(): Promise<string>;
export function jsVersion(): Promise<string>;
export function getParentID(id?: string | null): Promise<string>;
export function getCompletions(source?: string | null, line?: number | null, column?: number | null): Promise<string>;
export function getBoardAtPosition(source?: string | null, line?: number | null, column?: number | null): Promise<string>;
export function getRefRanges(filesJson?: string | null, path?: string | null, key?: string | null, boardPathJson?: string | null): Promise<string>;
export function getObjOrder(source?: string | null): Promise<string>;
export function getELKGraph(requestJson?: string | null): Promise<string>;

export const layout_graph_json: typeof layoutGraphJson;
export const layout_graph_json_with_cancellation: typeof layoutGraphJsonWithCancellation;
export const layout_d2_json: typeof layoutD2Json;
export const layout_d2_json_with_cancellation: typeof layoutD2JsonWithCancellation;
export const route_edges_d2_json: typeof routeEdgesD2Json;
export const route_edges_d2_json_with_cancellation: typeof routeEdgesD2JsonWithCancellation;
export const compile_d2_source: typeof compileD2Source;
export const compile_d2_target_json: typeof compileD2TargetJson;
export const parse_d2_source: typeof parseD2Source;
export const format_d2_source: typeof formatD2Source;
export const layout_d2_source: typeof layoutD2Source;
export const layout_d2_source_with_cancellation: typeof layoutD2SourceWithCancellation;
export const render_d2_source: typeof renderD2Source;
export const render_markdown_html: typeof renderMarkdownHtml;
export const complete_d2_source: typeof completeD2Source;
export const board_at_position_json: typeof boardAtPositionJson;
export const reference_ranges_json: typeof referenceRangesJson;
export const reference_ranges_files_json: typeof referenceRangesFilesJson;
export const apply_source_edits_json: typeof applySourceEditsJson;
export const create_root_field_json: typeof createRootFieldJson;
export const set_root_field_json: typeof setRootFieldJson;
export const delete_root_field_json: typeof deleteRootFieldJson;
export const rename_root_field_json: typeof renameRootFieldJson;
export const reconnect_edge_json: typeof reconnectEdgeJson;
export const move_object_json: typeof moveObjectJson;
export const js_version: typeof jsVersion;

/** Replace color codes for a theme. Null leaves that code unchanged. */
export interface ThemeOverrides {
  n1?: string | null;
  n2?: string | null;
  n3?: string | null;
  n4?: string | null;
  n5?: string | null;
  n6?: string | null;
  n7?: string | null;
  b1?: string | null;
  b2?: string | null;
  b3?: string | null;
  b4?: string | null;
  b5?: string | null;
  b6?: string | null;
  aa2?: string | null;
  aa4?: string | null;
  aa5?: string | null;
  ab4?: string | null;
  ab5?: string | null;
}

export interface RenderOptions {
  sketch?: boolean | null;
  themeID?: number | null;
  darkThemeID?: number | null;
  center?: boolean | null;
  pad?: number | null;
  scale?: number | null;
  forceAppendix?: boolean | null;
  target?: string | null;
  animateInterval?: number | null;
  animateProgress?: boolean | null;
  animateProgressColor?: string | null;
  salt?: string | null;
  noXMLTag?: boolean | null;
  ascii?: boolean | null;
  asciiMode?: string | null;
  themeOverrides?: ThemeOverrides | null;
  darkThemeOverrides?: ThemeOverrides | null;
  assetData?: Record<string, string> | null;
}

export interface CompileOptions extends RenderOptions {
  layout?: "dagre" | "elk" | "tala";
  animateDuration?: number | null;
  /** Custom font bytes as a base64 string, byte array, or Uint8Array. */
  fontRegular?: string | number[] | Uint8Array;
  fontItalic?: string | number[] | Uint8Array;
  fontBold?: string | number[] | Uint8Array;
  fontSemibold?: string | number[] | Uint8Array;
}

export interface CompileRequest {
  fs: Record<string, string>;
  inputPath?: string;
  options?: CompileOptions;
}

export interface ValidationOptions {
  /** Explicit layout engine for engine-specific source checks. */
  layout?: CompileOptions["layout"];
  /** Additional warnings to report alongside the defaults. */
  warn?: ("unmatched-glob" | "overwritten-style")[];
}

export interface ValidationRequest {
  fs: Record<string, string>;
  inputPath?: string;
  options?: ValidationOptions;
}

/** Source positions are one-based. Columns count UTF-16 code units. */
export interface ValidationDiagnostic {
  severity: "error" | "warning";
  code?: string;
  file?: string;
  line?: number;
  column?: number;
  end_line?: number;
  end_column?: number;
  message: string;
}

export interface ValidationReport {
  format_version: string;
  valid: boolean;
  error_count: number;
  warning_count: number;
  diagnostics: ValidationDiagnostic[];
}

/** Indexed source/target metadata returned by the Rust compile boundary. */
export interface CompiledGraphNode {
  index: number;
  id: string;
  parent: number | null;
  label?: string | null;
  node: Record<string, unknown>;
  style: Record<string, unknown>;
}

export interface CompiledGraphReference {
  /** Object references carry a KeyPath; edge references omit it. */
  key?: Record<string, unknown>;
  key_path_index?: number;
  map_key_edge_index: number;
}

export interface CompiledGraphEdge {
  /** Equivalent-connection number in the source graph. */
  index: number;
  srcTableColumnIndex?: number;
  dstTableColumnIndex?: number;
  labelPosition?: string;
  labelPercentage?: number;
  isCurve: boolean;
  route?: Point[];
  src_arrow: boolean;
  dst_arrow: boolean;
  srcArrowhead?: Record<string, unknown>;
  dstArrowhead?: Record<string, unknown>;
  attributes: Record<string, unknown>;
  references?: CompiledGraphReference[];
  zIndex: number;
  /** Non-enumerable native diagnostics, present for authored edges. */
  source_index?: number;
  abs_id?: string;
  source?: number;
  target?: number;
  src?: string;
  dst?: string;
  arrows?: Record<string, unknown>;
  arrowheads?: Record<string, unknown>;
  label?: Record<string, unknown> | null;
  style?: Record<string, unknown>;
  link?: string | null;
  tooltip?: string | null;
  icon?: string | null;
  icon_position?: string | null;
  table_columns?: Record<string, number | null>;
  is_curve?: boolean;
}

export interface CompiledGraphObject {
  class?: Class;
  sql_table?: SQLTable;
  id: string;
  id_val: string;
  box?: {
    TopLeft: Point | null;
    Width: number;
    Height: number;
  };
  labelPosition?: string | null;
  iconPosition?: string | null;
  attributes: Record<string, unknown>;
  zIndex: number;
  parent?: string | null;
  references?: CompiledGraphReference[];
  target?: CompiledGraphNode;
}

/** Compiled legend records before layout, distinct from target Legend shapes. */
export interface CompiledGraphLegend {
  label?: string;
  objects?: CompiledGraphObject[];
  edges?: CompiledGraphEdge[];
}

export interface CompiledGraph {
  legend?: CompiledGraphLegend;
  /** Marks a layout input whose surrounding objects or edges were removed for a nested layout. */
  isPartialLayout?: boolean;
  data?: Record<string, unknown>;
  /** Authored native edge diagnostics, excluding generated sequence lifelines. */
  native_edges?: CompiledGraphEdge[];
  nodes: CompiledGraphNode[];
  edges: CompiledGraphEdge[] | null;
  objects: CompiledGraphObject[] | null;
  ast?: Record<string, unknown>;
  boards?: Array<{ path: string; graph: CompiledGraph }>;
  layout: Record<string, unknown>;
  config?: Record<string, unknown> | null;
  direction?: string;
  root_sequence_diagram?: boolean;
  name: string;
  isFolderOnly: boolean;
  root: CompiledGraphObject;
  layers?: CompiledGraph[];
  scenarios?: CompiledGraph[];
  steps?: CompiledGraph[];
}

/** Complete Go CompileResponse render options, after source configuration/defaults. */
export interface CompiledRenderOptions {
  pad: number;
  sketch: boolean;
  center: boolean;
  themeID: number;
  darkThemeID: number | null;
  themeOverrides: ThemeOverrides | null;
  darkThemeOverrides: ThemeOverrides | null;
  scale: number | null;
  forceAppendix: boolean | null;
  target: string | null;
  animateInterval: number | null;
  animateProgress: boolean | null;
  /** Omitted when unset. A nonempty request color wins over source config. */
  animateProgressColor?: string | null;
  salt: string | null;
  noXMLTag: boolean | null;
  ascii: boolean | null;
  asciiMode: string | null;
}

export interface CompileResponse {
  fs: Record<string, string>;
  inputPath: string;
  diagram: Diagram;
  graph: CompiledGraph;
  renderOptions: CompiledRenderOptions;
}

export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

export interface Config
  extends Pick<
      RenderOptions,
      | "animateProgress"
      | "animateProgressColor"
      | "animateInterval"
      | "scale"
      | "forceAppendix"
      | "sketch"
      | "themeID"
      | "darkThemeID"
      | "pad"
      | "center"
      | "themeOverrides"
      | "darkThemeOverrides"
    >,
    Pick<CompileOptions, "animateDuration"> {
  /** Layout engine configured in source (`vars.d2-config.layout-engine`). */
  layoutEngine?: string | null;
  /** User-defined configuration data embedded from `vars.d2-config.data`. */
  data?: Record<string, JsonValue>;
}

export interface Diagram {
  fontFamily?: any; // d2fonts.FontFamily in the original SDK
  monoFontFamily?: string;
  name: string;
  isFolderOnly: boolean;
  shapes: Shape[];
  connections: Connection[];
  root: Shape;
  config?: Config;
  layers?: Array<Diagram | undefined>;
  scenarios?: Array<Diagram | undefined>;
  steps?: Array<Diagram | undefined>;
  /** Samples of this board's incoming transition. */
  tweenFrames?: Diagram[];
  /** Exclusive millisecond end offsets for nonuniform samples. Omitted for uniform timing. */
  tweenFrameEndsMS?: number[];
  gridMotion?: boolean;
  layoutContinuity?: boolean;
  tweenDurationMS?: number;
  /** A box the board's bounds always include. Shared by the boards of an annotated animation. */
  canvas?: { x: number; y: number; width: number; height: number };
  description?: string;
  legend?: Legend;
  customFonts?: Partial<Record<"regular" | "italic" | "bold" | "semibold", string>>;
}

export interface Legend {
  label?: string;
  shapes?: Shape[];
  connections?: Connection[];
}

export interface Point {
  x: number;
  y: number;
}

export type ImageFit = "contain" | "cover" | "fill" | "none" | "scale-down";

export type ImagePosition =
  | "top-left"
  | "top-center"
  | "top-right"
  | "center-left"
  | "center"
  | "center-center"
  | "center-right"
  | "bottom-left"
  | "bottom-center"
  | "bottom-right";

/** JSON representation of an icon URL in compiled diagrams and graphs. */
export interface IconURL {
  Scheme?: string;
  Opaque?: string;
  User?: Record<string, never> | null;
  Host?: string;
  Path?: string;
  RawPath?: string;
  OmitHost?: boolean;
  ForceQuery?: boolean;
  RawQuery?: string;
  Fragment?: string;
  RawFragment?: string;
}

export type AnnotationShape =
  | "circle"
  | "box"
  | "underline"
  | "brace"
  | "cross"
  | "trace"
  | "highlight"
  | "arrow"
  | "lasso";

export interface Annotation {
  /** Markdown. */
  label?: string;
  labelWidth?: number;
  labelHeight?: number;
  /** Absent on a board's caption. */
  shape?: AnnotationShape;
  position?: "top-center" | "center-left" | "center-right" | "bottom-center";
  stroke?: string;
  /** Color of the text alone. Absent, the text is written in the pen. */
  fontColor?: string;
  /** IDs of the other shapes a lasso holds. */
  members?: string[];
  /** IDs of the shapes a caption names, in reading order. */
  cues?: string[];
  /** Top center of a caption that an animation has pinned. */
  anchor?: { x: number; y: number };
  /** The visible part of the mark on a sampled frame, as fractions of its length. */
  drawn?: [number, number];
}

export type Arrowhead =
  | "none"
  | "arrow"
  | "unfilled-triangle"
  | "triangle"
  | "diamond"
  | "filled-diamond"
  | "circle"
  | "filled-circle"
  | "cross"
  | "box"
  | "filled-box"
  | "line"
  | "cf-one"
  | "cf-many"
  | "cf-one-required"
  | "cf-many-required";

export interface MotionClip extends Point {
  width: number;
  height: number;
}

/** Sampled strikethrough progress of a Markdown label in a step transition. */
export interface MarkdownStrike {
  from: string;
  progress: number;
  plainRanges?: [number, number][];
}

export interface ShapeBase {
  /** Timeline role for an opt-in sequence diagram. */
  sequenceRole?:
    | "container"
    | "actor"
    | "group"
    | "branch"
    | "span"
    | "note"
    | "event"
    | "repeat";
  /** Add to pos for a continuous translation. A zero offset marks a whole-unit sample. */
  motionOffset?: { x: number; y: number };
  motionClip?: MotionClip;
  motionLabelTopLeft?: Point;
  /** Authored body bounds for an anchored label during a node entrance. */
  motionLabelBox?: MotionClip;
  /** Authored table height while appended rows drop into place. */
  rowReveal?: { fullHeight: number };
  /** Length fraction of a rectangular container outline in an incoming step sample. */
  outlineProgress?: number;
  motionScale?: number;
  id: string;
  classes?: string[];
  type: string;
  pos: Point;
  width: number;
  height: number;
  opacity: number;
  strokeDash: number;
  strokeWidth: number;
  /** Add to strokeWidth for the visible width of a sampled frame. */
  strokeWidthOffset?: number;
  borderRadius: number;
  fill: string;
  fillPattern?: string;
  sketchFillTransition?: { from: string; to: string; progress: number };
  stroke: string;
  animated: boolean;
  shadow: boolean;
  "3d": boolean;
  multiple: boolean;
  "double-border": boolean;
  tooltip: string;
  link: string;
  prettyLink?: string;
  icon?: IconURL | null;
  iconBorderRadius?: number;
  iconPosition: string;
  imageFit?: ImageFit;
  imagePosition?: ImagePosition;
  labelPosition?: string;
  tooltipPosition?: string;
  /** A mark and note drawn over the shape for this board. On a diagram's root, its caption. */
  annotation?: Annotation;
  /** The previous board's annotation while a sampled frame erases it. */
  leavingAnnotation?: Annotation;
  zIndex: number;
  level: number;
  blend: boolean;
  label: string;
  fontSize: number;
  fontFamily: string;
  color: string;
  labelWidth: number;
  labelHeight: number;
  language?: string;
  italic?: boolean;
  bold?: boolean;
  underline?: boolean;
  underlineProgress?: number;
  markdownStrike?: MarkdownStrike;
  contentAspectRatio?: number;
  primaryAccentColor?: string;
  secondaryAccentColor?: string;
  neutralAccentColor?: string;
}

export interface ClassField {
  name: string;
  type: string;
  visibility: string;
  underline?: boolean;
}

export interface ClassMethod {
  name: string;
  return: string;
  visibility: string;
  underline?: boolean;
}

export interface Class {
  fields: ClassField[] | null;
  methods: ClassMethod[] | null;
}

export interface SQLTable {
  columns: SQLColumn[] | null;
  /** Zero-based column indices in composite primary key order. */
  primaryKey?: number[];
  primaryKeyLabelWidth?: number;
}

export interface Text {
  label: string;
  fontSize: number;
  fontFamily: string;
  language: string;
  color: string;
  /** Selects an authored color over the syntax theme for code labels. */
  codeFontColor?: boolean;
  italic: boolean;
  bold: boolean;
  underline: boolean;
  underlineProgress?: number;
  markdownStrike?: MarkdownStrike;
  labelWidth: number;
  labelHeight: number;
  labelFill?: string;
}

export interface SQLColumn {
  name: Text;
  type: Text;
  constraint: string[] | null;
  reference: string;
}

export interface Shape extends ShapeBase {
  fields?: ClassField[];
  methods?: ClassMethod[];
  columns?: SQLColumn[];
  /** Zero-based column indices in composite primary key order. */
  primaryKey?: number[];
  primaryKeyLabelWidth?: number;
}

export interface Connection extends Text {
  /** Ordinal of a numbered sequence message, starting at 1. */
  sequenceNumber?: number;
  /** Width reserved for the ordinal beside a rich label, in pixels. */
  sequenceNumberWidth?: number;
  sequenceRole?: "message" | "lifeline" | "divider";
  motionClip?: MotionClip;
  motionLabel?: Point & { opacity: number };
  /** Free end of a partially drawn polyline connection. */
  motionTip?: "source" | "destination";
  motionDashOffset?: number;
  id: string;
  classes?: string[];
  src: string;
  srcArrow: Arrowhead;
  srcLabel?: Text;
  dst: string;
  dstArrow: Arrowhead;
  dstLabel?: Text;
  opacity: number;
  strokeDash: number;
  strokeWidth: number;
  /** Add to strokeWidth for the visible width of a sampled frame. */
  strokeWidthOffset?: number;
  stroke: string;
  fill?: string;
  borderRadius?: number;
  labelPosition: string;
  labelPercentage: number;
  link: string;
  prettyLink?: string;
  route: Point[];
  isCurve?: boolean;
  animated: boolean;
  tooltip: string;
  icon?: IconURL | null;
  iconShape?: "circle" | "square" | "triangle" | "diamond";
  iconBorderRadius?: number;
  iconAnimation?: {
    /** Predecessor in the previous step when parallel connections are renumbered. */
    previousID?: string;
  } & (
    | {
        /** Departures per second. Zero stops departures. An empty object loops one icon at the default speed. */
        rate?: number;
        durationMs?: never;
      }
    | {
        /** One icon repeatedly crosses the connection in this many milliseconds. */
        durationMs: number;
        rate?: never;
      }
  );
  iconPosition?: string;
  /** A mark and note drawn over the connection for this board. */
  annotation?: Annotation;
  /** The previous board's annotation while a sampled frame erases it. */
  leavingAnnotation?: Annotation;
  zIndex: number;
}

export interface TextLabel {
  label: string;
  fontSize: number;
  fontFamily: string;
  color: string;
  italic?: boolean;
  bold?: boolean;
  underline?: boolean;
  labelWidth: number;
  labelHeight: number;
}

export class D2 {
  constructor(options?: { workerURL?: string | URL });
  readonly ready: Promise<void>;
  compile(input: string | CompileRequest, options?: CompileOptions): Promise<CompileResponse>;
  /** Formats one D2 source file without resolving imports or running layout. */
  format(source: string): Promise<string>;
  /** Validates source and imports without layout or rendering. Columns are UTF-16. */
  validate(input: string | ValidationRequest, options?: ValidationOptions): Promise<ValidationReport>;
  renderSVG(input: string | CompileRequest, options?: CompileOptions): Promise<string>;
  render(diagram: Diagram, options?: RenderOptions): Promise<string>;
  encode(script: string): Promise<string>;
  decode(encoded: string): Promise<string>;
  version(): Promise<string>;
  jsVersion(): Promise<string>;
  dispose(): Promise<void>;
}
