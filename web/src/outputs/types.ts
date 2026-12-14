import type { FrameRate, Track } from '../engine/types';

/** Mirrors crates/cg-server/src/config.rs, inputs.rs and strata.rs. */

/** A destination of Strata Core the picture is sent to. */
export interface CoreOutput {
  id: string;
  /** Off: kept, not sent (true when missing). */
  enabled?: boolean;
  /** Its name in the Core. */
  name: string;
  /** Its id in the Core (`ndi:<id>`, `sdi:<card>/<n>`, `2110:<flow>`, a stream's id). */
  destination: string;
  /** The key goes with the fill, when the destination takes one (true when missing). */
  key?: boolean;
}

export interface Html5Output {
  id: string;
  name: string;
  /** Its address: /output/<path> (letters, digits, - or _; unique). */
  path?: string;
  background: string;
}

export interface OutputsConfig {
  core: CoreOutput[];
  html5: Html5Output[];
}

export const emptyOutputs = (): OutputsConfig => ({ core: [], html5: [] });

/** `GET /api/core/destinations`: a destination of the Core Graphics may use. */
export interface CoreDestination {
  id: string;
  name: string;
  kind: 'ndi' | 'sdi' | '2110' | 'stream';
  enabled: boolean;
  /** What it sends now ("" = nothing). */
  source: string;
  url: string;
  /** It takes a key (alpha) with the fill. */
  alpha?: boolean;
  format?: string;
  status?: { state?: string; error?: string | null; fps?: number } | null;
}

/** `GET /api/core/sources`: a source of the Core with a picture. */
export interface CoreSource {
  key: string;
  label: string;
  /** `sdi`, `2110`, `stream`, `ndi`, `mxl`, `pattern`. */
  kind: string;
  /** `data:image/…`. */
  logo?: string | null;
  settling: boolean;
  disconnected: boolean;
}

export type InputKind = 'core' | 'tracking' | 'other';

/** A live video input (crates/cg-server/src/inputs.rs). */
export interface InputConfig {
  id: string;
  /** Off: kept in the settings, not started (true when missing). */
  enabled?: boolean;
  name: string;
  /** 'other': a kind this version no longer has (kept, not started). */
  kind: InputKind;
  /** Core: the source's key in the Core. */
  coreSource: string;
  /** Tracking: `udp://<address>:<port>` it listens on. */
  url: string;
  /** Tracking: the port it listens on (0: the port of `url`). */
  port?: number;
  width: number;
  height: number;
  fps: number;
  /** Smoothing buffer, in frames (2 by default; 0 = lowest latency). */
  buffer: number;
  /** Tracking: joins 239.135.1.<source> (true when missing), else unicast on `port` (55555 when 0). */
  multicast?: boolean;
  /** Tracking: the camera's source number (1 when missing). */
  source?: number;
  /** Tracking: frames the samples are held, to meet the video. */
  delay?: number;
  /** Tracking: the sensor's width, mm (0: as the camera sends it, else full frame). */
  sensor?: number;
  /** Tracking: how far ahead of the pan and tilt axes the optical centre is, m, when the camera does not send it. */
  pupil?: number;
  /** Tracking: the video input bringing the camera's picture, where the people are found. */
  image?: string;
  /** Tracking: how the people are cut out of `image` (defaults when missing). */
  cut?: Partial<Cut>;
  /** Tracking: what the camera sends ('opentrackio' when missing). */
  protocol?: TrackProtocol;
  /** Tracking: the address it sends from (any when missing). */
  from?: string;
  /** Tracking, FreeD: the raw zoom at the widest and the longest, and the focal lengths there (mm). */
  zoom?: Partial<ZoomCal>;
  /** Tracking: video frames its picture is delayed at the mixer, as set there: applied as it is (set by the server when missing). */
  mixer?: number;
  /** Tracking: its type, its head driven over VISCA over IP (by hand, the sweep of the empty set); off when missing. */
  visca?: Partial<ViscaCfg>;
}

/** A head driven over VISCA over IP (crates/cg-server/src/inputs.rs `Visca`). */
export interface ViscaCfg {
  on: boolean;
  /** "" = the address its tracking comes from. */
  address: string;
  port: number;
  /** The camera's type: a Sony head (driven), or not driven (on a head or a crane, fixed). */
  model: 'auto' | 'am7' | 'fr7' | 'other' | 'fixed';
  /** The port of its web commands (HTTP/CGI). */
  http?: number;
  /** The camera's account, for its web commands (HTTP/CGI): checked, and used to drive it when VISCA over IP does not answer. */
  user?: string;
  /** Never read back: SECRET when set; sent back as it is, kept. */
  password?: string;
  /** The sweep: degrees each way, the tightest zoom (times the widest). */
  pan: number;
  tilt: number;
  zoom: number;
}

export const VISCA_DEFAULTS: ViscaCfg = { on: false, address: '', port: 52381, model: 'auto', pan: 45, tilt: 15, zoom: 3 };

/** A secret as the server sends it back once set (crates/cg-server/src/inputs.rs `HIDDEN`). */
export const SECRET = '••••';

/** `GET /api/inputs/<id>/head`: the head driven by hand (crates/cg-server/src/ptz.rs). */
export interface HeadState {
  /** As measured by the server: refused (the account), unreachable (nothing there, or nothing listening), silent (no answer). */
  state: 'off' | 'connecting' | 'connected' | 'refused' | 'unreachable' | 'silent';
  /** The last error, short (connected: what does not work, e.g. the other way). */
  error?: string;
  /** How it is driven: VISCA over IP, or its web commands (HTTP/CGI, with its account). */
  via?: 'visca' | 'http';
  model?: string;
  pan?: number;
  tilt?: number;
  /** 0 (widest) to 1 (tele). */
  zoom?: number;
  sent: number;
}

export type TrackProtocol = 'opentrackio' | 'freed';

export interface ZoomCal {
  wide: number;
  tele: number;
  wideMm: number;
  teleMm: number;
}

/** The BRC-AM7's lens (crates/cg-server/src/inputs.rs `Zoom`). */
export const ZOOM_DEFAULTS: ZoomCal = { wide: 0, tele: 16384, wideMm: 9.3, teleMm: 186 };

/** The port each protocol listens on by default. */
export const TRACK_PORTS: Record<TrackProtocol, number> = { opentrackio: 55555, freed: 40000 };

/** `GET /api/tracking/discover`: a tracking system heard on the network. */
export interface FoundTracker {
  id: string;
  protocol: TrackProtocol;
  address: string;
  port: number;
  /** OpenTrackIO's source number, FreeD's camera number. */
  source: number;
  name?: string;
  hz?: number;
  live: boolean;
}

/** `GET /api/inputs/<id>/plate`: the empty set swept, cell by cell (pan across, tilt down). */
export interface PlateCover {
  cols: number;
  rows: number;
  /** Degrees: pan at the left and right edges (positive to the left), tilt at the top and bottom. */
  left: number;
  right: number;
  top: number;
  bottom: number;
  /** 0 to 1, row by row from the top. */
  cells: number[];
  capturing: boolean;
  views: number;
  coverage?: number;
  /** The last sweep by the head. */
  sweep?: Sweep;
}

/** A sweep of the empty set by the head (crates/cg-server/src/sweep.rs `Status`). */
export interface Sweep {
  phase: 'running' | 'returning' | 'done' | 'stopped' | 'failed';
  done: number;
  total: number;
  kept: number;
  error?: string;
  log: { at: number; what: string; pan?: number; tilt?: number; zoom?: number }[];
}

/** How a tracked camera's people are cut out. */
export interface Cut {
  /** What finds the people: nobody, the built-in model, a finer one fetched on demand (the AI), the picture against the empty set. */
  method: 'none' | 'auto' | 'fine' | 'plate';
  processor: 'auto' | 'gpu' | 'cpu';
  /** Points of a 1920-wide picture, −10 to 10. */
  contour: number;
  /** 0 (sharp) to 100. */
  edge: number;
  /** 0 to 100. */
  steady: number;
  /** Frames, −3 to 3. */
  shift: number;
  /** What passes in front of the graphics: every person, or what was painted. */
  foreground: 'all' | 'chosen';
  /** What was painted, in order. */
  strokes: Stroke[];
}

/** A stroke of the brush (or the eraser) on the camera's picture. */
export interface Stroke {
  erase?: boolean;
  /** Its width, a fraction of the picture's. */
  size: number;
  /** 0 to 1 from the top left corner. */
  points: [number, number][];
  /** The camera when it was painted: it stays on the set as the camera moves. */
  anchor?: Track;
}

export const CUT_DEFAULTS: Cut = { method: 'auto', processor: 'auto', contour: 0, edge: 40, steady: 60, shift: 0, foreground: 'all', strokes: [] };

/** What goes wrong with a camera: its tracking lost (held where last seen), its picture lost, the delay set too short, its people cut out otherwise than asked or not at all. */
export type CamAlert = 'tracking' | 'picture' | 'delay' | 'cut';

/** `GET /api/inputs`. */
export interface InputInfo {
  id: string;
  name: string;
  kind: InputKind;
  /** A tracked camera: the video input of its picture (InputConfig.image, for those who cannot read the settings). */
  image?: string;
  /** A picture came in the last 2 s. */
  live: boolean;
  message: string;
  width: number;
  height: number;
  frames: number;
  /** Frames a second of the source (streams: as detected). */
  fps?: number;
  /** A tracked camera: video frames its picture is delayed at the mixer (as set), and needed there (shown only). */
  mixerDelay?: number;
  mixerNeed?: number;
  /** A tracked camera a channel follows: what goes wrong. */
  alerts?: CamAlert[];
  /** A tracked camera: the channels following it with graphics on air. */
  onAir?: string[];
  /** A tracked camera: the projects that follow it (their tracking on, published or waiting for Publish). */
  usedBy?: string[];
  /** A tracked camera: what finds its people (as set). */
  cut?: Cut['method'];
  /** A tracked camera: ms since its last sample came, and the samples that did not come. */
  ageMs?: number;
  missed?: number;
  /** A FreeD camera: its zoom as the lens counts it. */
  rawZoom?: number;
  /** A tracked camera with a picture: the people found in it. */
  people?: {
    running: boolean;
    ms?: number;
    /** Frames needed at the mixer, as measured (shown only). */
    need: number;
    message?: string;
    device?: { kind: 'gpu' | 'cpu'; provider?: string; threads?: number; noGpu?: string };
    /** What the strokes chose: a person or an object, and its strokes (their places). */
    items?: { kind: 'person' | 'object'; strokes: number[] }[];
    /** What finds them now (the built-in model while the one asked for cannot), and why not that one. */
    method?: Cut['method'];
    fallback?: string;
    /** The model asked for, while it is fetched or could not be. */
    fetch?: { state: 'coming'; done: number } | { state: 'failed'; error: string };
    /** The empty set: its views, taken now, how much of what the camera sees it covers. */
    plate?: { views: number; capturing: boolean; coverage?: number };
  };
}

/** What a format shows while no project is loaded: a built-in design (drawn by the server) or its still picture. */
export type SlateStyle = 'aurora' | 'bento' | 'gradient' | 'frame' | 'lines' | 'split' | 'transparent' | 'custom';

/** Not set (older settings): the still picture when there is one, else the first design (as the server). */
export const slateStyleOf = (p: { slate?: string; slateStyle?: SlateStyle }): SlateStyle => p.slateStyle ?? (p.slate?.trim() ? 'custom' : 'aurora');

export interface Rendition {
  id: string;
  name: string;
  width: number;
  height: number;
  outputs: OutputsConfig;
  /** Still picture (`/assets/…`) its outputs show while no project is loaded ("" = none). */
  slate?: string;
  slateStyle?: SlateStyle;
  /** An output of its own (> 0): it shows only the playlists sent to it, on its zones. */
  bus?: number;
}

export interface ChannelConfig {
  id: string;
  name: string;
  width: number;
  height: number;
  frameRate: FrameRate;
  /** Interlaced SDI (1080i50): the frame rate counts fields; the SDI outputs weave two images into a frame. */
  interlaced?: boolean;
  /** The live input under the graphics (the source wired after the program). */
  background?: string | null;
  /** Pictures ("main", rendition ids) wired straight to the program: graphics only. */
  graphicsOnly?: string[];
  /** The source format chosen to be converted live ("1080p 25"). */
  sourceConvert?: string;
  /** The live inputs placed as sources in the canvas. */
  sources?: string[];
  projectId?: string | null;
  outputs: OutputsConfig;
  renditions?: Rendition[];
  /** Still picture (`/assets/…`) the main format shows while no project is loaded ("" = none). */
  slate?: string;
  slateStyle?: SlateStyle;
  /** Frames rendered ahead, each on its own thread (1–4, 2 by default). */
  renderAhead?: number;
  /** Destinations wired to no format: kept, not started. */
  unwired?: OutputsConfig;
}

/** What a running audio output tells (`/api/audio/status`). */
export interface AudioState {
  channel: string;
  id: string;
  name: string;
  running: boolean;
  sent: number;
  error: string;
  playing: string[];
}

export interface ServerConfig {
  name: string;
  /** Older settings (no longer on the server). */
  bind?: string | null;
  publicOutputs: boolean;
  trustedOrigins?: string[];
  timezone: string;
  channels: ChannelConfig[];
  /** Project of the running orders ("": automatic), set in Strata Core › Graphics. */
  mos: { projectId: string };
  /** Live video inputs (sources of the Core, camera tracking). */
  inputs?: InputConfig[];
  /** OSC and TCP control (Bitfocus Buttons), see crates/cg-server/src/apiv1. */
  control?: { oscEnabled: boolean; oscPort: number; tcpEnabled: boolean; tcpPort: number; allow: string[] };
}

/** GET /api/timecode (crates/cg-server/src/timecode.rs). */
export interface TimecodeState {
  input: string;
  ok: boolean;
  offsetMs: number;
  error?: string | null;
}

/** `GET /api/system` (the config: administrators only). */
export interface SystemInfo {
  version: string;
  dataDir: string;
  uptimeSecs: number;
  timezone: string;
  config: ServerConfig;
}

export interface OutputState {
  ok: boolean;
  message: string;
  /** The full error, when it says more. */
  detail?: string;
}

/** The colour of each kind of node (Video streams). */
export const KIND_COLOR = {
  program: '#bfcaff',
  picture: '#38bdf8',
  source: '#94a3b8',
  html5: '#22c55e',
  core: '#f5a524',
  input: '#a78bfa',
  /** An output of its own (an « Écran plateau »). */
  output: '#f59e0b',
} as const;

export const VIDEO_FORMATS: { label: string; width: number; height: number; rate: FrameRate; interlaced?: boolean }[] = [
  { label: '1080p 50', width: 1920, height: 1080, rate: { num: 50, den: 1 } },
  { label: '1080i 50', width: 1920, height: 1080, rate: { num: 50, den: 1 }, interlaced: true },
  { label: '1080i 59.94', width: 1920, height: 1080, rate: { num: 60000, den: 1001 }, interlaced: true },
  { label: '1080p 25', width: 1920, height: 1080, rate: { num: 25, den: 1 } },
  { label: '1080p 59.94', width: 1920, height: 1080, rate: { num: 60000, den: 1001 } },
  { label: '1080p 29.97', width: 1920, height: 1080, rate: { num: 30000, den: 1001 } },
  { label: '1080p 60', width: 1920, height: 1080, rate: { num: 60, den: 1 } },
  { label: '720p 50', width: 1280, height: 720, rate: { num: 50, den: 1 } },
  { label: '720p 59.94', width: 1280, height: 720, rate: { num: 60000, den: 1001 } },
  { label: '2160p 50 (UHD)', width: 3840, height: 2160, rate: { num: 50, den: 1 } },
  { label: '2160p 59.94 (UHD)', width: 3840, height: 2160, rate: { num: 60000, den: 1001 } },
];

/** The entry of VIDEO_FORMATS a channel uses (-1: none). */
export const videoFormatIndex = (ch: { width: number; height: number; frameRate: FrameRate; interlaced?: boolean }) =>
  VIDEO_FORMATS.findIndex((f) => f.width === ch.width && f.height === ch.height && f.rate.num * ch.frameRate.den === ch.frameRate.num * f.rate.den && !!f.interlaced === !!ch.interlaced);
