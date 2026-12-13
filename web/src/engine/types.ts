// TypeScript mirror of crates/cg-core/src/model.rs — keep in sync.

export type Color = [number, number, number, number];
export type Value = number | Color;

export type Easing = { type: 'linear' } | { type: 'hold' } | { type: 'easeIn' } | { type: 'easeOut' } | { type: 'easeInOut' } | { type: 'bezier'; x1: number; y1: number; x2: number; y2: number } | { type: 'back' } | { type: 'elastic' } | { type: 'bounce' };

export interface Keyframe {
  frame: number;
  value: Value;
  easing: Easing;
}

export const PROPS = ['x', 'y', 'width', 'height', 'anchorX', 'anchorY', 'rotation', 'scaleX', 'scaleY', 'opacity', 'fill', 'stroke', 'strokeWidth', 'cornerRadius', 'fontSize', 'letterSpacing', 'cropLeft', 'cropRight', 'cropTop', 'cropBottom', 'arcStart', 'arcEnd', 'innerRadius', 'shadowColor', 'shadowX', 'shadowY', 'shadowBlur', 'drawStart', 'drawEnd', 'cornerTl', 'cornerTr', 'cornerBr', 'cornerBl', 'fill2', 'skewX', 'skewY', 'rotateX', 'rotateY', 'perspective', 'depth'] as const;
export type Prop = (typeof PROPS)[number];

export const COLOR_PROPS: ReadonlySet<Prop> = new Set(['fill', 'stroke', 'shadowColor', 'fill2']);

export type TextAlign = 'left' | 'center' | 'right';
export type VerticalAlign = 'top' | 'middle' | 'bottom';
export type ImageFit = 'contain' | 'cover' | 'stretch';

/** Text styling shared by the text-based widgets. */
export type TextTransform = 'none' | 'upper' | 'lower' | 'capitalize';
export type TextDecoration = 'none' | 'underline' | 'lineThrough';

export interface FontStyle {
  fontFamily: string;
  fontWeight: number;
  align: TextAlign;
  verticalAlign: VerticalAlign;
  uppercase: boolean;
}

export type ClockMode = 'time' | 'countdown' | 'elapsed' | 'timer';

export type LayerKind =
  | { type: 'group'; clip?: boolean; /** A Lottie animation placed by the Lottie widget: its file ('' = not chosen yet). */ lottie?: string; /** A mask folder: one of its children is the mask (not drawn), the others are seen in its shape (or outside it). */ mask?: GroupMask }
  | ({ type: 'rect' } & import('../widgets/quad').Config)
  | ({ type: 'ellipse' } & import('../widgets/ellipse').Config)
  | (({
      type: 'text';
      text: string;
      /** Paragraph: lines wrap at the box width. */
      wrap?: boolean;
      transform?: TextTransform;
      decoration?: TextDecoration;
      /** In font sizes (default 1.2). */
      lineHeight?: number;
      /** When the text does not fit its box (default fit). */
      overflow?: TextOverflow;
      /** Fit: narrowest (fraction of the width), then smallest font size (fraction), default 0.8 and 0.6. */
      squeeze?: number;
      minSize?: number;
      /** The Operator warns under this (fraction, default 0.8). */
      warnBelow?: number;
    } & FontStyle) &
      import('../widgets/text').Config)
  | ({ type: 'image'; src: string; fit: ImageFit } & import('../widgets/image').Config)
  | (({ type: 'clock'; mode: ClockMode; format: string; timezone: string; target: string } & FontStyle) & import('../widgets/timer').Config)
  | (({ type: 'counter'; from: string; to: string; duration: number; decimals: number; prefix: string; suffix: string; grouping: boolean } & FontStyle) & import('../widgets/counter').Config)
  | ({ type: 'progress'; value: string; max: string; duration: number; track: string } & import('../widgets/progress').Config)
  | ({ type: 'rotator'; text: string; interval: number; fade: number } & FontStyle)
  | (({ type: 'typewriter'; text: string; speed: number; cursor: boolean } & FontStyle) & import('../widgets/typewriter').Config)
  | { type: 'slideshow'; images: string; interval: number; fade: number; fit: ImageFit }
  | ({ type: 'qrCode'; data: string; background: string } & import('../widgets/qrcode').Config)
  | ({ type: 'web' } & import('../widgets/web').Config)
  | ({ type: 'socialWall' } & import('../widgets/socialwall').Config)
  | ({ type: 'socialBadge' } & import('../widgets/socialbadge').Config)
  | ({ type: 'barChart'; text: string; percent: boolean; duration: number; track: string; textColor: string } & FontStyle)
  | ({ type: 'polygon' } & import('../widgets/polygon').Config)
  | ({ type: 'pen' } & import('../widgets/pen').Config)
  | ({ type: 'table' } & import('../widgets/table').Config)
  | ({ type: 'chart' } & import('../widgets/chart').Config)
  | ({ type: 'map' } & import('../widgets/map').Config)
  | ({ type: 'scoreboard' } & import('../widgets/scoreboard').Config);

export type LayerType = LayerKind['type'];

export type Layer = LayerKind & {
  id: string;
  name: string;
  parent?: string | null;
  visible: boolean;
  locked: boolean;
  /** Timed widgets wait for the operator to start them (on Continue, or on `startTrigger` when `startOn` is 'trigger'). */
  manualStart?: boolean;
  startOn?: 'continue' | 'trigger';
  startTrigger?: string;
  /** Scale X and Y change together. */
  scaleLock?: boolean;
  /** Width and height keep their ratio when resized (fields and stage handles). */
  lockRatio?: boolean;
  /** Drop shadow under the layer and its children (props shadowColor / shadowX / shadowY / shadowBlur); not for Texts (their own). */
  dropShadow?: boolean;
  /** How a new value of the data it shows (a source, a data set) shows on air, by data key (set at its port in the Data canvas); none = at once. */
  liveChanges?: Record<string, LiveChange>;
  /** When the layer is shown, in frames of the template's timeline (its bar in the timeline); none = all along. */
  span?: { from: number; to: number };
  /** A movement repeated while the layer is on air (Designer › Animations › Loop); runs on the layer's age, also once the template holds. */
  motion?: Motion;
  /** Fixed to the set: follows the project's camera (Project.tracking; or the Designer's preview camera); top-level layers only (a folder carries its layers). */
  anchor?: Track;
  /** Behind the people the project's camera sees (server outputs), fixed to the set or not; top-level layers only (older versions: `anchor.behind`); while they cannot be found, as the project says (ProjectCut.uncut). */
  behind?: boolean;
  /** A widget built with the Builder: this folder holds the elements generated from its definition (Project.widgets; engine/built.ts). */
  widget?: WidgetInstance;
  /** A copy made by a Repeater: drawn in full while the number in `data[key]` is above `index`, else at `off` of its opacity. */
  lit?: { key: string; index: number; off?: number };
  /** Builder: this folder is a Repeater — its content is drawn `count` times (the elements of a widget). */
  repeat?: Repeat;
  /** A folder whose content is drawn once per row of a list (engine/lists.ts, crates/cg-core/src/lists.rs). */
  list?: ListRepeat;
  /** A folder whose content goes by in its box (with `list`: the rows go by). Not `scroll`: a text's own. */
  roll?: Roll;
  /** Inside a list folder: shown for a row or not, colours from a column. */
  inList?: InList;
  /** Properties on the Designer's timeline (animatable); none = position, size, opacity. */
  timeline?: Prop[];
  props: Partial<Record<Prop, Value>>;
  tracks: Partial<Record<Prop, Keyframe[]>>;
  bindings: Partial<Record<Prop, string>>;
  /** Settings exposed to the Operator: dotted path in the layer → data field key. */
  settingBindings?: Record<string, string>;
  /** Per-format changes (9:16…), by format id. */
  overrides?: Record<string, LayerOverride>;
};

/** How a layer differs in one format; anything absent is inherited. */
export interface LayerOverride {
  props?: Partial<Record<Prop, Value>>;
  tracks?: Partial<Record<Prop, Keyframe[]>>;
  visible?: boolean;
}

/** Alternative layout of a project; the main one is width × height ("main"). */
export interface Format {
  id: string;
  name: string;
  width: number;
  height: number;
}

export const MAIN_FORMAT = 'main';

export type MarkerKind = 'pause' | 'out' | 'label';

export interface Marker {
  id: string;
  frame: number;
  name: string;
  /** `out`: the On air point, where the out animation starts (one per template). */
  kind: MarkerKind;
  /** How a pause resumes (default: the operator's Continue). */
  resume?: Resume;
}

/** The mask of a mask folder (mirror of model::GroupMask). */
export interface GroupMask {
  /** The child layer that is the mask. */
  layer: string;
  /** The others are seen outside its shape. */
  exclude?: boolean;
  /** Softened edge, px. */
  feather?: number;
  /** From its opacity (a gradient fades), not its shape. */
  alpha?: boolean;
}

export type Resume = { type: 'manual' } | { type: 'after'; seconds: number } | { type: 'trigger'; name: string } | { type: 'triggers' };
/** What an event node of the Triggers watches on air (the server). */
export type TriggerEvent =
  /** The Ticker or the Credits of before are done: never now (list folders), still read. */
  | { kind: 'scrollEnd'; layer: string; passes?: number }
  | { kind: 'timerZero'; layer: string }
  | { kind: 'timerAt'; layer: string; seconds: number }
  | { kind: 'videoEnd'; layer: string }
  | { kind: 'lastRow'; dataset: string }
  | { kind: 'dataChange'; key: string }
  | { kind: 'dataIs'; key: string; op: string; value: string }
  | { kind: 'graphic'; template: string; out?: boolean };

/** Marker model of templates made by this version (see Template.markerModel). */
export const MARKER_MODEL = 2;

export type FieldKind = 'text' | 'multiline' | 'number' | 'color' | 'image' | 'boolean' | 'table';

export interface Field {
  key: string;
  label: string;
  kind: FieldKind;
  default: string;
  /** Live value from a data source. */
  binding?: FieldBinding | null;
  /** Range of a number (slider). */
  min?: number;
  max?: number;
  /** Choices of an exposed setting (value, label): the Operator picks one. */
  options?: [string, string][];
}

/** A data source and a path in its value (`rows[{row}].name`, `items[*].title`…). */
export interface FieldBinding {
  source: string;
  path: string;
  /** Applied in order to the value read (mirror of model::DataFilter). */
  filters?: DataFilter[];
  /** Sorts a list of the source before the path reads it. */
  sort?: DataSort;
  /** Table pipeline (compiled from the Data canvas): the list read as rows, then the steps. */
  list?: string;
  steps?: DataStep[];
  /** How a new value of the source shows on air, set before it was the layers' (Layer.liveChange wins). */
  change?: ValueChange;
  /** Length of that change, in seconds (0.6 when unset). */
  changeSecs?: number;
}

/** How a value its data source changed shows on air (mirror of model::ValueChange). */
export type ValueChange = 'cut' | 'fade' | 'slide' | 'flip' | 'count' | 'outIn' | 'hold';
/** How a layer shows a new value of its data on air (mirror of model::LiveChange). */
export interface LiveChange {
  kind: ValueChange;
  /** Its length (0.6 s when unset). */
  secs?: number;
}
/** A value moving on air in the layers showing it (mirror of playout::Change). */
export interface ValueMove {
  key: string;
  kind: ValueChange;
  /** The layer moving (slide, flip); none: every layer showing the value. */
  layer?: string;
  from: string;
  frame: number;
  length: number;
}

/** A step of the table pipeline (mirror of model::DataStep). */
export type DataStep = { type: 'filter'; where: Condition[]; any?: boolean; from: number; count: number; columns: string[] } | { type: 'sort'; keys: SortKey[] } | { type: 'transform'; columns: string[]; ops: DataFilter[] };

export type CondOp = 'eq' | 'ne' | 'contains' | 'notContains' | 'startsWith' | 'gt' | 'ge' | 'lt' | 'le' | 'empty' | 'notEmpty';
export interface Condition {
  column: string;
  op: CondOp;
  value: string;
}
export interface SortKey {
  column: string;
  descending?: boolean;
  numeric?: boolean;
}

/** Too long for its box: narrower then smaller, "…", cut, or drawn outside. */
export type TextOverflow = 'fit' | 'ellipsis' | 'clip' | 'visible';

/** How the graphic on air goes from one row of a data set to the next. */
export type RowChange = 'outIn' | 'fade' | 'cut';

/** Rows the operator steps through (mirror of model::DataSet); compiled from a Data set node. */
export interface DataSet {
  key: string;
  name: string;
  source: string;
  list: string;
  steps?: DataStep[];
  change?: RowChange;
}

/** Data keys of a data set: its row, its number of rows, each column of the current row. */
export const rowKey = (key: string) => `${key}__row`;
export const countKey = (key: string) => `${key}__count`;
/** All the rows of a data set, for widgets showing a table: JSON `[[header…], [cells…], …]`. */
export const tableKey = (key: string) => `${key}__table`;
/** Its rows as text lines, for a Text; only the current row when `oneKey` is "1" (chosen in the Operator). */
export const linesKey = (key: string) => `${key}__lines`;
export const oneKey = (key: string) => `${key}__one`;
export const columnKey = (key: string, column: string) => `${key}_${column.replace(/[^A-Za-z0-9]/g, '_')}`;

const usedCache = new WeakMap<object, DataSet[]>();
/** The data sets the graphic really reads: a key of theirs (row, column, all rows) appears in its layers,
 * variables or logic. A data set node left in the Data canvas, wired to nothing, is not shown to the Operator. */
export function usedDatasets(t: Pick<Template, 'datasets' | 'layers' | 'fields' | 'logic'>): DataSet[] {
  const sets = t.datasets ?? [];
  if (!sets.length) return sets;
  const hit = usedCache.get(t);
  if (hit) return hit;
  const text = JSON.stringify([t.layers, t.fields, t.logic ?? null]);
  const out = sets.filter((d) => text.includes(`${d.key}_`));
  usedCache.set(t, out);
  return out;
}

/** A node of the Data canvas graph: a source's list, a step, or a data set. */
export type FlowNode = { id: string; x: number; y: number } & ({ type: 'source'; source: string; list: string } | DataStep | { type: 'dataset'; key: string; name: string; change: RowChange });
/** The Data canvas graph; an edge goes to a node id or to `field:<key>`. */
export interface DataFlow {
  nodes: FlowNode[];
  edges: { from: string; to: string }[];
}

/** Sorts the list at `list` (dotted keys, "" = the root) by `by` (mirror of model::DataSort). */
export interface DataSort {
  list: string;
  by: string;
  descending?: boolean;
  numeric?: boolean;
}

export type FilterOp = 'add' | 'sub' | 'mul' | 'div';

export type DataFilter =
  | { type: 'upper' }
  | { type: 'lower' }
  | { type: 'capitalize' }
  | { type: 'trim' }
  | { type: 'prefix'; text: string }
  | { type: 'suffix'; text: string }
  | { type: 'replace'; find: string; with: string }
  | { type: 'truncate'; max: number }
  | { type: 'lines'; from: number; count: number }
  | { type: 'join'; separator: string }
  | { type: 'number'; decimals: number; grouping: boolean }
  | { type: 'math'; op: FilterOp; value: number }
  | { type: 'default'; text: string }
  | { type: 'map'; when: string; then: string };

export type DataSourceKind = { type: 'json'; url: string; headers?: Record<string, string> } | { type: 'csv'; url: string; header?: boolean } | { type: 'rss'; url: string } | { type: 'xml'; url: string; headers?: Record<string, string> } | { type: 'push'; format?: 'json' | 'csv' | 'xml' } | { type: 'tracking' };

export type DataSource = DataSourceKind & {
  id: string;
  name: string;
  /** The project it belongs to; unset = shared by every project (main menu > Data). */
  project?: string;
  /** Seconds between fetches. */
  interval: number;
  enabled: boolean;
};

export interface DataStatus {
  updatedAt?: number | null;
  checkedAt?: number | null;
  error?: string | null;
  bytes?: number;
}

export type DataSourceInfo = DataSource & DataStatus;

export interface Template {
  id: string;
  name: string;
  duration: number;
  markers: Marker[];
  fields: Field[];
  layers: Layer[];
  /** Default zone (id). */
  zone: string;
  /** Relations between values (node graph). */
  logic?: Logic;
  /** What happens on air: events → out, a pause playing on, a trigger, the next row (the server runs it). */
  triggers?: Logic;
  /** The Data canvas graph; the fields' bindings and the data sets are compiled from it. */
  dataflow?: DataFlow;
  datasets?: DataSet[];
  /** Published revision (0: never published). */
  revision?: number;
  /** Marker model (MARKER_MODEL); older templates are converted by the server. */
  markerModel?: number;
  /** The Builder: this is a widget being made (its definition but its layers, which are the template's); never saved as a template. */
  builder?: Omit<WidgetDef, 'layers'>;
  /** The Widget Builder: the internal animation whose keyframes the layers' tracks hold now (none: the drawing). */
  builderAnim?: string;
}

/** Where a tracked camera looks (mirror of cg_core::tracking::CameraSample; OpenTrackIO: degrees, mm, m). */
export interface CameraSample {
  pan: number;
  tilt: number;
  roll: number;
  /** Focal length, mm (0: unknown). */
  focal: number;
  /** Width of the sensor's active area, mm (0: unknown). */
  sensor: number;
  focus?: number;
  iris?: number;
  x?: number;
  y?: number;
  z?: number;
  /** The lens distortion, when the camera sends it. */
  distortion?: Distortion;
  /** How far ahead of the pan and tilt axes the optical centre is, m. */
  pupil?: number;
  /** The camera sent the optical centre (else the input's setting). */
  pupilSent?: boolean;
  /** The camera sent its sensor's width. */
  sensorSent?: boolean;
}

/** A lens distortion (Brown-Conrady), on picture coordinates divided by the focal length (mirror of cg_core::tracking::Distortion). */
export interface Distortion {
  k1?: number;
  k2?: number;
  k3?: number;
  p1?: number;
  p2?: number;
  /** The coefficients take the distorted picture to the undistorted one (OpenTrackIO's "D-U"). */
  toUndistorted?: boolean;
}

/** A layer anchored to the scene: the camera as it was when anchored (mirror of cg_core::tracking::Track). */
export interface Track {
  pan: number;
  tilt: number;
  roll?: number;
  focal?: number;
  sensor?: number;
  /** Its size follows the zoom. */
  zoom?: boolean;
  /** How far it is from the camera, m (0 or none: far away, its direction only). */
  distance?: number;
  /** The lens distortion when it was anchored. */
  distortion?: Distortion;
  /** Cut where the camera sees people (server outputs): it passes behind them. */
  behind?: boolean;
  /** The tracking input it was anchored with (it holds for that camera). */
  camera?: string;
}

export type TextMetric = 'width' | 'height' | 'lines' | 'chars';
export type TargetMode = 'set' | 'add' | 'multiply';

/** A row of a Layer node: a property (`width`, `fill`…), a measure of its text (`text.width`…) or its content (`content.text`…). Its port, on both sides, is its key. */
export interface LayerRow {
  key: string;
  mode?: TargetMode;
}
/** A line of an If…: `what` (`tpl:<id>`, `pl:<id>`, `field:<key>`, `var:<name>`, `in`), its `test`, the `value` compared with. */
export interface CheckRow {
  what: string;
  test: string;
  value?: string;
  /** How it joins the line before: `and` (default) or `or`; « and » binds first. */
  join?: 'and' | 'or';
}
/** A branch of an If: its condition and its value (expressions). */
export interface Branch {
  when: string;
  value: string;
}

export type LogicNodeKind =
  // Values
  | { type: 'layer'; layer: string; rows: LayerRow[] }
  | { type: 'field'; key: string }
  | { type: 'constant'; value: number }
  | { type: 'text'; value: string }
  | { type: 'color'; value: string }
  | { type: 'flag'; value: boolean }
  /** A Calculation: `expr` over the inputs named `inputs` (cg_core::logic::NodeKind::Expr). */
  | { type: 'expr'; expr: string; inputs: string[] }
  /** If / else if / else: the value of the first branch whose condition holds; its flow outputs b0, b1… else. */
  | { type: 'if'; inputs: string[]; branches: Branch[]; otherwise: string }
  /** A table: the value of the row whose key is the input. */
  | { type: 'lookup'; rows: { key: string; value: string }[]; otherwise: string; contains?: boolean }
  /** 1 while the graphic `template` is on air, gliding over `transition` s; `test` in the Designer. */
  | { type: 'onAir'; template: string; transition?: number; test?: boolean }
  /** The variable (0 until set on air; `test` in the Designer). */
  | { type: 'var'; name: string; test?: number }
  /** Writes its input into the data value `key`: a text showing {{key}} shows the result. */
  | { type: 'setField'; key: string }
  // Steps: Source → When → If… → actions (cg_core::logic::NodeKind::When / Check)
  /** A moment `on` of its source (input `src`), or with no source of the graphic / the channel. */
  | { type: 'when'; on: string; name?: string; seconds?: number; dataset?: string }
  /** The phrase `rows` holds (all, or one when `any`): flow `yes`, else `no`; value `out`. */
  | { type: 'check'; rows: CheckRow[]; any?: boolean }
  // Flows: what starts them (older graphs; made into When steps when opened)
  | { type: 'event'; on: TriggerEvent }
  | { type: 'triggerIn'; name: string }
  | { type: 'continue' }
  | { type: 'start' }
  | { type: 'every'; seconds: number }
  /** How…: the take, out, resume or clear after it goes this way. */
  | ({ type: 'how' } & Partial<How>)
  // Flows: on the way
  | { type: 'wait'; seconds: number }
  | { type: 'counter'; start: number; step: number }
  | { type: 'once' }
  // Actions
  | { type: 'out' }
  | { type: 'resume'; marker: string }
  | { type: 'fire'; name: string }
  | { type: 'nextRow'; dataset: string }
  /** Sets the variable (or to input `value`); a number glides over `transition` s. */
  | { type: 'setVar'; name: string; value: string; transition?: number }
  | { type: 'take'; template: string; out?: boolean }
  /** An action of a widget (a Temps started, set to `arg`…); in a built widget, one of its elements. */
  | { type: 'widget'; layer: string; control: string; arg?: string }
  /** Changes a variable of the widget (Builder): `op` (add, set, toggle, next, prev, cycle, reset) with `value` (or input `value`; `$value`: what was typed). Placed: `var` its data key, `list` its values, `start` its start value; `all` (no `var`): every one with its start value. */
  | { type: 'wvar'; var: string; op: string; value: string; list?: string[]; start?: string; all?: Record<string, string>; widget?: string }
  /** Puts back the widget's variables as before its last press. */
  | { type: 'wundo'; widget?: string }
  /** Plays an internal animation of the widget (its id) from its start. */
  | { type: 'wanim'; anim: string; widget?: string }
  /** Plays the playlist on: the row after the last one taken, on its outputs; its Auto goes on. */
  | { type: 'resumePlaylist'; playlist: string }
  /** The Auto of the playlist stops (its graphic on air stays). */
  | { type: 'stopAuto'; playlist: string }
  /** Takes everything out. */
  | { type: 'clearAll' }
  /** Changes properties of a layer (of the graphic `template` in the project's Logic) over the How… before it. */
  | { type: 'animate'; template?: string; layer: string; sets: PropSet[] }
  /** Plays a sound of the media libraries (`/assets/…`) on the channel's audio outputs (`output`: one of them), fading in over a « Fade » How… before it. Volume in dB. */
  | { type: 'playSound'; sound: string; volume?: number; output?: string; loop?: boolean }
  /** Stops a sound ("" = every one), fading out over a « Fade » How… before it. */
  | { type: 'stopSound'; sound: string }
  // The project's Logic
  /** A graphic: flows `in` / `out`, value `onAir`. */
  | { type: 'template'; template: string }
  /** A playlist: flows `taken` (a row taken) / `end` (its last row gone out); values `onAir`, `interrupted` (cut by another playlist). */
  | { type: 'playlist'; playlist: string };

export type LogicNode = LogicNodeKind & { id: string; x: number; y: number; frame?: string; title?: string };

export interface LogicEdge {
  from: string;
  /** Output of `from` (absent: `out`). */
  fromPort?: string;
  to: string;
  /** Input of `to`. */
  port: string;
}

/** Nodes, their wires and frames, and the layers and fields they stand for (copied, saved, inserted). */
export interface LogicClip {
  v: 1;
  nodes: LogicNode[];
  edges: LogicEdge[];
  frames: LogicFrame[];
  layers: { id: string; name: string; type: string }[];
  /** The data fields its Field nodes read (to find them again in another template). */
  fields?: string[];
}

/** A flow of logic kept in the Library: a project's own, or shared by every project. */
export interface LogicFlow {
  id: string;
  name: string;
  author?: string;
  created?: number;
  clip: LogicClip;
}

/** A function of the graph: a dashed frame its nodes are in; switched off, they no longer act. */
export interface LogicFrame {
  id: string;
  name: string;
  color: string;
  x: number;
  y: number;
  w: number;
  h: number;
  off?: boolean;
  collapsed?: boolean;
}

export interface Logic {
  nodes: LogicNode[];
  edges: LogicEdge[];
  frames?: LogicFrame[];
}

export type ZoneTransition = 'sequential' | 'cut' | 'fade';

/** Screen area showing one template at a time; `layer` is the stacking order. */
export interface Zone {
  id: string;
  name: string;
  layer: number;
  color: string;
  transition: ZoneTransition;
  /** Area by format id, in fractions of the frame (designer guide). */
  areas?: Record<string, Area>;
}

/** A rectangle in fractions of the frame (0..1). */
export interface Area {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface RundownItem {
  id: string;
  name: string;
  templateId: string;
  /** Zone id ("" = the template's zone). */
  zone: string;
  /** Playlist (rundown section) id. */
  playlist: string;
  /** Legacy playout layer, kept in step with the zone by the server. */
  layer: number;
  data: Record<string, string>;
  /** When bound fields read their source (default: live). */
  read?: ReadMode;
  /** Auto next (playlist set to auto next): seconds on air before the next graphic; none = the operator takes it. */
  autoSecs?: number;
  /** Stays on air when the next graphic is taken (in another zone). */
  hold?: boolean;
  /** Renamed by hand: its name no longer follows its first text. */
  named?: boolean;
  /** Seconds on air before it goes out by itself (0: by hand; none: as the template says). */
  outSecs?: number;
}

/** `live`: on take and on every change of the source; `take`: once, on take; `manual`: when the operator asks. */
export type ReadMode = 'live' | 'take' | 'manual';

export interface FrameRate {
  num: number;
  den: number;
}

/** What the Designer changed in a project's settings and that waits for Publish. */
export interface Pending {
  zones?: Zone[];
  formats?: Format[];
  logic?: Logic;
  language?: string;
  /** The main format: width, height, frame rate. */
  size?: [number, number, FrameRate];
  /** Templates deleted (still in the Operator until Publish). */
  removed?: string[];
  tracking?: ProjectTracking;
}

/** The project as the Designer works on it: its settings waiting for Publish over the published ones. */
export function designView(p: Project): Project {
  const d = p.pending;
  if (!d) return p;
  return {
    ...p,
    zones: d.zones ?? p.zones,
    formats: d.formats ?? p.formats,
    logic: d.logic ?? p.logic,
    language: d.language ?? p.language,
    tracking: d.tracking ?? p.tracking,
    ...(d.size ? { width: d.size[0], height: d.size[1], frameRate: d.size[2] } : {}),
  };
}

export interface Project {
  id: string;
  name: string;
  description?: string;
  width: number;
  height: number;
  frameRate: FrameRate;
  /** Language of the texts (hyphenation, French spaces), "fr" by default. */
  language?: string;
  /** Length of a new template (its IN and OUT), seconds; each one is then set in the timeline. None: 1 s. */
  templateSecs?: number;
  /** The project's own palette (the shared ones are in the Library). */
  colors?: NamedColor[];
  /** The project's own flows of logic (Library › Logic). */
  logicFlows?: LogicFlow[];
  /** The project's Logic: rules between its graphics and playlists, run while it is loaded. */
  logic?: Logic;
  templates: Template[];
  rundown: RundownItem[];
  zones: Zone[];
  playlists: Playlist[];
  formats: Format[];
  /** Designer drafts not yet published (the operator uses `templates`). */
  drafts?: Template[];
  /** Widgets built with the Builder (engine/built.ts). */
  widgets?: WidgetDef[];
  /** Project settings changed in the Designer, waiting for Publish (the Operator uses the fields above). */
  pending?: Pending;
  /** The empty template a new project starts with: the server removes it at a publish while it has no layer. */
  starter?: string;
  /** Designer aids (mirror of model::Guides). */
  guides?: Guides;
  /** The Designer's order of the templates (ids); the others follow. */
  designOrder?: string[];
  /** Tracking, for all its templates (Designer › All templates; waits for Publish); none or off: no camera, no cut out. */
  tracking?: ProjectTracking;
}

/** The project's tracking: on or not, its camera, how the people are cut out (every template). */
export interface ProjectTracking {
  on: boolean;
  /** The tracking input all its templates follow. */
  camera?: string;
  cut?: ProjectCut;
}

/** How the people are cut out, for every template of the project. */
export interface ProjectCut {
  on: boolean;
  method: 'auto' | 'fine' | 'plate';
  /** While the people cannot be found: the layers behind them hidden, or drawn whole in front. */
  uncut?: 'front';
  contour?: number;
  edge?: number;
  steady?: number;
  shift?: number;
  processor?: 'auto' | 'gpu' | 'cpu';
}

/** Guides, safe areas and areas to keep clear; fractions of the picture (0..1). */
export interface Guides {
  vertical: number[];
  horizontal: number[];
  actionSafe: number;
  titleSafe: number;
  /** Safe areas placed by hand (instead of the margins). */
  actionArea?: Area;
  titleArea?: Area;
  exclusions: Exclusion[];
}

export interface Exclusion {
  id: string;
  name: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface Playlist {
  id: string;
  name: string;
  /** The graphics go on to the next one by themselves (RundownItem.autoSecs). */
  autoNext?: boolean;
  /** After the last graphic, the first again. */
  loop?: boolean;
  /** The outputs of the channel its graphics go to (« main »: the antenne); none: the antenne. */
  outputs?: string[];
  /** A personal playlist: its user's id (seen by them and the admins); none: shared. */
  owner?: string;
}

export type Phase = 'playing' | 'holding' | 'out' | 'outHold';

export interface PlayoutItem {
  templateId: string;
  data: Record<string, string>;
  frame: number;
  target: number;
  phase: Phase;
  rundownId?: string | null;
  /** Project frames since the take (keeps counting while holding). */
  age?: number;
  /** Frames spent holding at the current stop. */
  held?: number;
  /** Waiting for this graphic to finish going out (sequential zones). */
  next?: { templateId: string; data: Record<string, string>; rundownId?: string | null; target: number } | null;
  /** Widgets started, paused or reset by the operator, by layer id. */
  clocks?: Record<string, LayerClock>;
  /** What the operator changed in the spec widgets (web/src/widgets), by layer id. */
  widgets?: Record<string, unknown>;
  /** A cross-fade from the data it had (drawn fading out above it). */
  fade?: { data: Record<string, string>; frame: number; length: number } | null;
  /** Values a data source changed, moving in the layers showing them. */
  changes?: ValueMove[];
  /** The graphic it replaced in a « Fade » zone, fading out under it. */
  leaving?: { item: PlayoutItem; frame: number; length: number } | null;
  /** Fading or sliding in or out the way a Logic said (« How… », cg_core::playout::Motion). */
  motion?: HowMotion | null;
  /** Properties of its layers a Logic changed (« Animate a property »). */
  tweaks?: Tweak[];
  /** What its Logic saw on air (events, triggers, Continue: `__ev_<node>`; variables: `__var_<name>`), shown with its data. */
  vals?: Record<string, string>;
}

/** The way a graphic comes in or goes out, chosen in the Logic (« How… », cg_core::playout::How). */
export type HowMode = 'anim' | 'cut' | 'fade' | 'slide';
export type Side = 'left' | 'right' | 'top' | 'bottom';
export interface How {
  mode: HowMode;
  seconds: number;
  easing: Easing;
  side: Side;
}
/** A graphic fading or sliding in or out (cg_core::playout::Motion). */
export interface HowMotion {
  how: How;
  frame: number;
  length: number;
  going?: boolean;
}

/** A property of a layer changed by a Logic (cg_core::playout::Tweak). */
export interface Tweak {
  layer: string;
  prop: Prop;
  mode: 'to' | 'by' | 'back';
  from: number | Color;
  to: number | Color;
  frame: number;
  length: number;
  easing?: Easing;
}
/** One change of « Animate a property » (cg_core::playout::PropSet). */
export interface PropSet {
  key: string;
  mode: 'to' | 'add' | 'sub' | 'back';
  value: string;
}

/** Own time of a widget layer, in frames on air. */
export interface LayerClock {
  offset: number;
  pausedAt?: number | null;
}

export type WidgetControl = 'start' | 'pause' | 'toggle' | 'reset' | 'restart';

export interface ChannelState {
  layers: Record<string, PlayoutItem>;
  /** Tracking cut by the operator: the graphics stay where the camera was looking (same delay). */
  trackingOff?: boolean;
  /** Cut out cut by the operator: the layers behind the people do as each says (Layer.uncut; same delay). */
  cutOff?: boolean;
}

/** Commands address a zone by id, or a raw playout layer. */
type Target = { zone?: string; layer?: number };

export type Command = (
  | ({ action: 'take'; templateId: string; data?: Record<string, string>; rundownId?: string } & Target)
  | ({ action: 'continue' } & Target)
  | ({ action: 'takeOut' } & Target)
  | ({ action: 'update'; data: Record<string, string>; fade?: boolean } & Target)
  | ({ action: 'widget'; target: string; control: WidgetControl } & Target)
  /** An operator action on a spec widget of the graphic on air (see web/src/widgets). */
  | ({ action: 'act'; target: string; op: string; args?: unknown } & Target)
  /** Another row of a data set of the graphic on air (1 = first). */
  | ({ action: 'row'; dataset: string; row: number } & Target)
  | ({ action: 'clear' } & Target)
  | { action: 'trigger'; name: string }
  /** The channel's cameras (Operator): their tracking, their cut out on or off on air. */
  | { action: 'tracking'; on: boolean }
  | { action: 'cut'; on: boolean }
) & {
  /** The outputs of the channel it goes to (0: the antenne); none: the antenne, or a playlist's outputs for its take. */
  buses?: number[];
};

export type Data = Record<string, string>;

export interface ProjectSummary {
  id: string;
  name: string;
  description: string;
  width: number;
  height: number;
  frameRate: FrameRate;
  templates: number;
  rundown: number;
  /** Template shown on the card. */
  cover?: string;
  /** Last saved (ms since 1970). */
  modifiedAt?: number;
}

export interface ChannelInfo {
  id: string;
  name: string;
  width: number;
  height: number;
  frameRate: FrameRate;
  /** Two fields a frame (the rate counts fields). */
  interlaced?: boolean;
  projectId: string | null;
  /** What the channel goes out to: "SDI · name", "NDI · name"… */
  outputs: string[];
  /** The other pictures: the antenne in another shape, or an output of its own (`bus` > 0: the playlists sent to it). */
  renditions: { id: string; name: string; width: number; height: number; slate?: string; slateStyle?: string; bus?: number }[];
  /** Still picture the outputs show while no project is loaded ("" = none). */
  slate?: string;
  /** The design shown while no project is loaded ("custom": the still picture). */
  slateStyle?: string;
  /** Its HTML5 pages (/output/<path>): the picture each plays and its background. */
  html5?: { path: string; picture: string; background: string }[];
}

export type Role = 'admin' | 'designer' | 'operator' | 'viewer';

export interface User {
  id: string;
  username: string;
  displayName: string;
  role: Role;
  projects: string[] | null;
  channels: string[] | null;
  disabled: boolean;
  /** Language of the interface ("en", "fr"); empty = the browser's. */
  lang?: string;
  /** Colour theme of the interface ("dark", "light", "system"); empty = dark. */
  theme?: string;
  /** Signs in through the company's directory (SSO). */
  sso?: boolean;
  /** The role stays as an admin set it (the directory's groups do not change it). */
  roleFixed?: boolean;
}

/** Layer types whose text is styled with a FontStyle. */
export const TEXT_LIKE = new Set<LayerType>(['text', 'clock', 'counter', 'rotator', 'typewriter', 'barChart']);

/** A colour of a palette: the layers using its value follow it when it changes. */
export interface NamedColor {
  id: string;
  name: string;
  /** `#rrggbb` or `#rrggbbaa`. */
  value: string;
}

/** A palette shared by every project (Library › Colours). */
export interface Palette {
  id: string;
  name: string;
  colors: NamedColor[];
}

/** A movement a layer repeats (mirror of model::Motion). */
export interface Motion {
  kind: MotionKind;
  /** One cycle, in seconds. */
  period: number;
  /** The frame from which it moves (the end of the in animation). */
  from: number;
  /** crawl / step (a scrolling folder's content): along x or y. */
  axis?: 'x' | 'y';
  /** crawl: one cycle (px); step: one page (px). */
  distance?: number;
  /** crawl: how far the content starts (px), before its first cycle. */
  lead?: number;
  /** step: the pages. */
  steps?: number;
  /** step: seconds on each page. */
  pause?: number;
  /** crawl: one pass, then it stays. */
  once?: boolean;
}
export type MotionKind = 'pulse' | 'blink' | 'swing' | 'float' | 'shake' | 'kenBurns' | 'crawl' | 'step';

/** A folder's content once per row of the list in `data[key]` (a JSON array of objects). */
export interface ListRepeat {
  key: string;
  /** Its rows when the data has none under `key` (a converted widget's own). */
  rows?: Record<string, string>[];
  layout: 'row' | 'column' | 'grid';
  /** grid: copies per row. */
  cols?: number;
  gap: number;
}

/** A folder's content going by in its box: on and on (continuous), or one page at a time. */
export interface Roll {
  mode: 'continuous' | 'one';
  dir: 'left' | 'up';
  /** continuous: at a speed (and on and on), or over a duration (once). */
  by: 'speed' | 'duration';
  speed: number;
  duration: number;
  /** one: seconds on each page. */
  pause: number;
  /** Faded over that many px at both ends. */
  fade: number;
}

/** An element in a list folder: shown for a row or not, colours from a column. */
export interface InList {
  when?: { col: string; test: 'filled' | 'empty' | 'is' | 'isNot'; value?: string };
  colors?: { prop: Prop; col: string; map: Record<string, string> }[];
}

// ---------------------------------------------------------------- built widgets --
// Mirror of crates/cg-core/src/built.rs (the definition the server reads: vars, controls).

/** A widget made with the Builder: its elements, its variables, the options the Designer sets and the controls the Operator gets. */
export interface WidgetDef {
  id: string;
  name: string;
  /** A Lucide icon name. */
  icon?: string;
  /** Its frame (the elements are placed in it). */
  width: number;
  height: number;
  /** Its elements (ids of the widget; parent null = at its top). */
  layers: Layer[];
  vars: WidgetVar[];
  options: WidgetOption[];
  controls: BuiltControl[];
  /** What its buttons do (engine/widgetLogic.ts); older widgets: their controls' actions. */
  logic?: Logic;
  /** Its published version: each Publish adds one (templates made from an older one are made again). */
  rev?: number;
  /** What it is for (the Widget Builder's gallery). */
  description?: string;
  /** Its family in the gallery. */
  category?: WidgetCategory;
  /** Its internal animations (played by its controls, its variables, its arrival). */
  anims?: WidgetAnim[];
  /** The data sources feeding its variables. */
  sources?: WidgetSource[];
  /** The Widget Builder's work in progress: the templates get it at « Publish the version ». */
  draft?: WidgetDraft;
  /** When it was last changed or published (Unix ms). */
  at?: number;
}

/** The part of a widget the Widget Builder edits (its draft). */
export type WidgetDraft = Omit<WidgetDef, 'id' | 'rev' | 'draft'>;

export type WidgetCategory = 'sport' | 'info' | 'social' | 'election' | 'weather' | 'other';

/** What starts an internal animation of a widget (crates/cg-core/src/built.rs `Trigger`). */
export type AnimTrigger =
  | { on: 'logic' }
  | { on: 'arrival' }
  | { on: 'change' | 'increase' | 'decrease'; var: string }
  | { on: 'while'; var: string; test: 'lt' | 'le' | 'gt' | 'ge' | 'eq' | 'ne'; value: string };

/** An internal animation of a widget: keyframes of its elements (their ids in the widget), at `fps`, `duration` frames long, started by its trigger. */
export interface WidgetAnim {
  id: string;
  name: string;
  trigger: AnimTrigger;
  fps: number;
  /** Frames. */
  duration: number;
  tracks: Record<string, Partial<Record<Prop, Keyframe[]>>>;
}

/** A data source feeding variables of a widget. */
export interface WidgetSource {
  /** The source (shared or the project's). */
  source: string;
  /** A field of the source → a variable of the widget. */
  map: { path: string; var: string; /** The Operator may take a value over (until he gives it back). */ manual?: boolean }[];
}

export interface WidgetVar {
  name: string;
  /** rows: a list of elements (its value a JSON array of objects, one key per column). */
  kind?: 'number' | 'text' | 'list' | 'bool' | 'rows';
  /** rows: its columns. */
  columns?: { name: string; kind: 'text' | 'choice' | 'image' | 'color'; choices?: string[] }[];
  /** Its value at the start (the template's start value comes first). */
  initial: string;
  /** The values it goes through (a list: Q1, Q2…). */
  list?: string[];
  /** Kept after the graphic has been on air (default); false: each take starts again. */
  keep?: boolean;
}

/** A setting of the widget the Designer sets: it drives properties of its elements. */
export interface WidgetOption {
  id: string;
  name: string;
  /** Its group in the inspector (Équipe 1, Style…). */
  group?: string;
  kind: 'text' | 'number' | 'color' | 'font' | 'bool' | 'image' | 'choice';
  default: unknown;
  /** The properties it sets: an element and a dotted path in it (`text`, `props.fill`, `fontFamily`…). */
  targets: { layer: string; path: string }[];
  choices?: [string, string][];
}

/** A control of the widget: a button (or a field, a switch) of the Operator. */
export interface BuiltControl {
  id: string;
  label: string;
  /** A Lucide icon name (buttons of line 2) or none: its label. */
  icon?: string;
  key?: string;
  /** list: the Operator edits the rows of the variable `list` (a « List of elements »). */
  kind?: 'button' | 'field' | 'toggle' | 'list' | 'buttons' | 'number' | 'dropdown' | 'slider' | 'timer' | 'table' | 'title';
  /** Its place in the Operator's panel (12 columns; rows of the panel). None: laid out from `place`. */
  grid?: { x: number; y: number; w: number; h: number };
  /** Shown to the Operator in Preview, on air, or both (default). */
  visible?: 'both' | 'pvw' | 'air';
  /** buttons: the buttons of the row (each gives its text as `$value`); dropdown: its choices. */
  items?: string[];
  /** number / slider: the range. */
  min?: number;
  max?: number;
  /** The variable it shows and sets (dropdown, number, slider, timer, field). */
  var?: string;
  /** list: its variable. */
  list?: string;
  /** Line 2 (its buttons), a row of buttons (`row`: its label, a team's short name…), or line 3 (settings rows). */
  place?: 'actions' | 'row' | 'settings';
  row?: string;
  /** The main action (Lire / Pause): its label shows in the Operator. */
  main?: boolean;
  tone?: 'red';
  /** Asks first on air. */
  confirm?: boolean;
  /** The Designer chooses whether the Operator gets it (a radio in the template); else always there. */
  choose?: boolean;
  /** A field: its placeholder (mm:ss…). */
  placeholder?: string;
  /** A switch: the variable it shows. */
  shows?: string;
  actions: CtlAction[];
}

/** One thing a control does (see built.rs `Action`). */
export interface CtlAction {
  op: 'add' | 'set' | 'toggle' | 'next' | 'prev' | 'cycle' | 'reset' | 'undo' | 'timer';
  var?: string;
  value?: string;
  /** timer: the Temps element (its id in the widget). */
  layer?: string;
  /** timer: its argument (seconds, a time; `$value`: typed). */
  arg?: string;
}

/** A built widget placed in a template. */
export interface WidgetInstance {
  def: string;
  /** Start values of its variables in this template. */
  vars: Record<string, string>;
  /** Its options as the template sets them (option id → value). */
  options?: Record<string, unknown>;
  /** What playing it needs of its definition, as it was when its elements were made (model::WidgetInstance::snap). */
  snap?: { id: string; name: string; vars: WidgetVar[]; controls: BuiltControl[]; anims?: WidgetAnim[]; sources?: WidgetSource[] };
  /** The version of its definition its elements were made from. */
  rev?: number;
  /** Its Logic as placed here (model::WidgetInstance::logic): run with the template's on air. */
  logic?: Logic;
  /** The data sources this template reads instead of the widget's own (its source id → the one used here). */
  sources?: Record<string, string>;
}

/** A Repeater (Builder): its content drawn `count` times, side by side. */
export interface Repeat {
  count: number;
  /** The variable lighting the copies (copy i lit while it is above i). */
  lit?: string;
  layout: 'row' | 'column' | 'grid';
  /** Copies per row (grid). */
  cols?: number;
  gap: number;
  /** Opacity of an unlit copy (0: not drawn). */
  off: number;
}
