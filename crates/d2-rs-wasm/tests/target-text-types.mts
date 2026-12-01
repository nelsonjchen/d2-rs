// SPDX-License-Identifier: MPL-2.0
// Published D2.js diagram declarations from d2js/js/index.d.ts at v0.10.1.
import type {
  Text,
  Class,
  ClassField,
  SQLTable,
  SQLColumn,
  CompileResponse,
  D2,
  Shape,
  Connection,
  IconURL,
  Config,
  Annotation,
} from "../src/index.js";
declare const text: Text;
declare const klass: Class;
declare const table: SQLTable;
declare const column: SQLColumn;
const labels: string[] = [text.label, text.fontFamily, text.language, text.color, column.name.label, column.type.label];
const measurements: number[] = [text.fontSize, text.labelWidth, text.labelHeight, column.name.fontSize, column.type.labelWidth, column.name.labelHeight];
const flags: boolean[] = [text.bold, text.italic, text.underline, column.name.underline, column.type.italic];
const optionalFill: string | undefined = text.labelFill;
const columns: SQLColumn[] | null = table.columns;
const fields: string[] = (klass.fields ?? []).map(field => field.name + field.type + field.visibility);
const methods: string[] = (klass.methods ?? []).map(method => method.name + method.return + method.visibility);
// @ts-expect-error Source text fontSize is numeric.
const wrongTextSize: string = column.name.fontSize;
// @ts-expect-error Source text underline is boolean.
const wrongUnderline: string = column.type.underline;
void [labels, measurements, flags, optionalFill, columns, fields, methods, wrongTextSize, wrongUnderline];

// Go compile responses publish resolved defaults and nullable pointer fields.
declare const compiled: CompileResponse;
declare const d2: D2;
const resolvedPad: number = compiled.renderOptions.pad;
const resolvedTheme: number = compiled.renderOptions.themeID;
const nullableDarkTheme: number | null = compiled.renderOptions.darkThemeID;
const optionalColor: string | null | undefined = compiled.renderOptions.themeOverrides?.n1;
const svg: Promise<string> = d2.render(compiled.diagram, compiled.renderOptions);
// @ts-expect-error A nullable source pointer cannot be used as a definite ID.
const definiteDarkTheme: number = compiled.renderOptions.darkThemeID;
// @ts-expect-error Compile-only layout is absent from returned render options.
const returnedLayout = compiled.renderOptions.layout;
void [resolvedPad, resolvedTheme, nullableDarkTheme, optionalColor, svg, definiteDarkTheme, returnedLayout];

// Public Graph legends use compiled object/edge records, not target Shapes.
const graphLegendLabel: string | undefined = compiled.graph.legend?.label;
const graphLegendIDs: string[] = (compiled.graph.legend?.objects ?? []).map(object => object.id);
const graphLegendRoutes = (compiled.graph.legend?.edges ?? []).map(edge => edge.route);
const graphData: unknown = compiled.graph.data?.["items"];
// @ts-expect-error A compiled legend object has box metadata, not target pos.
const graphLegendTargetPosition = compiled.graph.legend?.objects?.[0]?.pos;
void [graphLegendLabel, graphLegendIDs, graphLegendRoutes, graphData, graphLegendTargetPosition];

// Names the target JSON already writes, plus optional v0.10.1 fields other lanes emit.
declare const shape: Shape;
declare const connection: Connection;
declare const field: ClassField;
const mono: string | undefined = compiled.diagram.monoFontFamily;
const engine: string | null | undefined = compiled.diagram.config?.layoutEngine;
const configData: Config["data"] = compiled.diagram.config?.data;
const canvasWidth: number | undefined = compiled.diagram.canvas?.width;
const legendLabel: string | undefined = compiled.diagram.legend?.label;
const icon: IconURL | null | undefined = shape.icon;
const iconHost: string | undefined = shape.icon?.Host;
const iconRadius: number | undefined = shape.iconBorderRadius;
const tooltipSide: string | undefined = shape.tooltipPosition;
const imageFit: Shape["imageFit"] = shape.imageFit;
const note: Annotation | undefined = shape.annotation;
const primaryKey: number[] | undefined = shape.primaryKey;
const tip: Connection["motionTip"] = connection.motionTip;
const sequenceNumber: number | undefined = connection.sequenceNumber;
const sequenceRole: Connection["sequenceRole"] = connection.sequenceRole;
const arrow: Connection["srcArrow"] = connection.srcArrow;
const fieldUnderline: boolean | undefined = field.underline;
const partialLayout: boolean | undefined = compiled.graph.isPartialLayout;
// @ts-expect-error Class field underline is omitted when unset.
const requiredFieldUnderline: boolean = field.underline;
// @ts-expect-error An icon is a url.URL object, not a bare string.
const iconString: string = shape.icon;
void [
  mono,
  engine,
  configData,
  canvasWidth,
  legendLabel,
  icon,
  iconHost,
  iconRadius,
  tooltipSide,
  imageFit,
  note,
  primaryKey,
  tip,
  sequenceNumber,
  sequenceRole,
  arrow,
  fieldUnderline,
  partialLayout,
  requiredFieldUnderline,
  iconString,
];
