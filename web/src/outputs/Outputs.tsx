import { ArrowLeftRight, ArrowRightToLine, Check, ChevronRight, Copy, ExternalLink, Frame, ImageOff, PanelRightClose, PanelRightOpen, Pencil, Play, Plus, RadioTower, RefreshCw, Save, Trash2, Globe, MonitorPlay } from 'lucide-react';
import { NumberField } from '../ui/fields';
import { Dropdown } from '../ui/Dropdown';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { api, can, coreSettingsUrl, useApp, useChanged } from '../store';
import { KIND_COLOR, VIDEO_FORMATS, emptyOutputs, slateStyleOf, videoFormatIndex, type ChannelConfig, type CoreDestination, type CoreOutput, type CoreSource, type Html5Output, type InputConfig, type OutputState, type OutputsConfig, type ServerConfig, type SlateStyle, type SystemInfo } from './types';
import { coreKindLabel, useCoreDestinations, useCoreSources, type CoreList } from './core';
import { AssetLibrary } from '../designer/AssetPicker';
import { ResizeCorner, useCanvasView } from '../ui/canvasView';
import { autoLayout, measureNodes } from '../ui/autoLayout';
import { confirmDialog } from '../ui/dialogs';
import { t, tc, tn } from '../i18n';
import { friendlyError } from '../ui/serverError';
import { InputsMode, SourceLogo } from './Inputs';
import { TrackingMode } from './Tracking';
import { useInputs } from '../engine/liveInputs';
import { OnSwitch } from './OnSwitch';
import './streams.css';

/*
 * Video outputs as a node canvas: each channel (an independent playout) feeds
 * its pictures (the main format and extra renditions such as 9:16), which
 * feed the destinations: web pages and the destinations of Strata Core. One tab a
 * channel under the canvas. The INPUTS mode of the page lists the live video inputs (Inputs.tsx).
 */

type Kind = 'program' | 'picture' | 'source' | 'html5' | 'core';
type DestKind = Exclude<Kind, 'program' | 'picture' | 'source'>;

/** Labels translated where shown. */
const KIND: Record<Kind, { label: string; color: string; icon: typeof Play }> = {
  program: { label: 'Program', color: KIND_COLOR.program, icon: Play },
  picture: { label: 'Format', color: KIND_COLOR.picture, icon: Frame },
  source: { label: 'Source', color: KIND_COLOR.source, icon: ArrowRightToLine },
  html5: { label: 'HTML5', color: KIND_COLOR.html5, icon: Globe },
  core: { label: 'Core', color: KIND_COLOR.core, icon: RadioTower },
};

/** An output of its own (an « Écran plateau »): its colour on the canvas. */
const OUTPUT_COLOR = KIND_COLOR.output;

/** What the add menu of the canvas offers, by family. */
type AddFamily = 'format' | 'output' | 'source' | 'dest';
const ADD_FAMILIES: AddFamily[] = ['format', 'output', 'source', 'dest'];
const ADD_LOOK: Record<AddFamily, { label: string; color: string; icon: typeof Play }> = {
  format: KIND.picture,
  output: { label: 'Output', color: KIND_COLOR.output, icon: MonitorPlay },
  source: KIND.source,
  dest: { label: 'Destination', color: KIND.html5.color, icon: Globe },
};
/** A menu opened at the pointer moved back into the window when it overflows. */
const keepInWindow = (el: HTMLElement | null) => {
  if (!el) return;
  const r = el.getBoundingClientRect();
  if (r.bottom > window.innerHeight - 8) el.style.top = `${Math.max(8, window.innerHeight - r.height - 8)}px`;
  if (r.right > window.innerWidth - 8) el.style.left = `${Math.max(8, window.innerWidth - r.width - 8)}px`;
};

const NODE_W = 232;
const COL = { program: 40, picture: 330, dest: 690 };
/** Format nodes are wider: their title carries the size and rate. */
const FORMAT_W = 290;

/** A node's box on the plane (`h`: its height as drawn). */
type Box = { x: number; y: number; w: number; h: number };

/**
 * A wire from an output port (right side, 27 px down) to an input port (left
 * side). The input further right: an S curve. Further left (nodes stacked or
 * reversed): out to the right, across just past the node it leaves (in the gap
 * between the two nodes; side by side, under both) and in from the left,
 * around the nodes rather than under them (where they hid it).
 */
const wirePath = (a: Box, b: Box) => {
  const [x1, y1, x2, y2] = [a.x + a.w, a.y + 27, b.x, b.y + 27];
  if (x2 - x1 >= 40) {
    const c = Math.max(40, (x2 - x1) / 2);
    return `M${x1},${y1} C${x1 + c},${y1} ${x2 - c},${y2} ${x2},${y2}`;
  }
  const ym = b.y >= a.y + a.h + 8 ? Math.min((a.y + a.h + b.y) / 2, a.y + a.h + 24) : b.y + b.h <= a.y - 8 ? Math.max((b.y + b.h + a.y) / 2, a.y - 24) : Math.max(a.y + a.h, b.y + b.h) + 24;
  // Straight lines with rounded corners: down (or up) beside the nodes, never across them.
  const [xr, xl] = [Math.max(x1, x2) + 28, Math.min(x1, x2) - 28];
  const [s1, s2] = [Math.sign(ym - y1) || 1, Math.sign(y2 - ym) || 1];
  const [r1, r2] = [Math.min(14, Math.abs(ym - y1) / 2), Math.min(14, Math.abs(y2 - ym) / 2)];
  return `M${x1},${y1} H${xr - r1} Q${xr},${y1} ${xr},${y1 + s1 * r1} V${ym - s1 * r1} Q${xr},${ym} ${xr - r1},${ym} H${xl + r2} Q${xl},${ym} ${xl},${ym + s2 * r2} V${y2 - s2 * r2} Q${xl},${y2} ${xl + r2},${y2} H${x2}`;
};

/** Extra formats (renditions); the first ones have their own button in the toolbar. */
const PICTURE_PRESETS = [
  { id: 'vertical', name: '9:16', width: 1080, height: 1920 },
  { id: 'square', name: '1:1', width: 1080, height: 1080 },
  { id: 'portrait', name: '4:5', width: 1080, height: 1350 },
  { id: 'hd', name: '720p', width: 1280, height: 720 },
  { id: 'uhd', name: 'UHD', width: 3840, height: 2160 },
];

/** Frames rendered ahead (Program inspector). */
const RENDER_AHEAD = [1, 2, 3, 4];

const BACKGROUNDS = [
  { value: '', label: 'Transparent' },
  { value: 'black', label: 'Black' },
  { value: '#00b140', label: 'Green (chroma key)' },
];

/** A format of the channel (the main one, or a rendition): internally a "picture". */
interface Picture {
  id: string;
  name: string;
  width: number;
  height: number;
  outputs: OutputsConfig;
  slate?: string;
  slateStyle?: SlateStyle;
  /** An output of its own (> 0): the playlists sent to it, not the antenne. */
  bus?: number;
}

const pictures = (ch: ChannelConfig): Picture[] => [{ id: 'main', name: t('Main format'), width: ch.width, height: ch.height, outputs: ch.outputs, slate: ch.slate, slateStyle: ch.slateStyle }, ...(ch.renditions ?? [])];

/** What a format can show without project: the server's designs, then its own picture. */
const SLATES: { id: SlateStyle; label: () => string }[] = [
  { id: 'aurora', label: () => tc('slate', 'Aurora') },
  { id: 'bento', label: () => tc('slate', 'Bento') },
  { id: 'gradient', label: () => tc('slate', 'Vivid gradient') },
  { id: 'frame', label: () => tc('slate', 'Frame') },
  { id: 'lines', label: () => tc('slate', 'Lines') },
  { id: 'split', label: () => tc('slate', 'Split') },
  { id: 'transparent', label: () => tc('slate', 'Transparent') },
  { id: 'custom', label: () => t('Custom picture') },
];

/** The slate's name ("" = nothing shown). */
const slateName = (p: Picture) => {
  const s = slateStyleOf(p);
  return s === 'custom' ? (p.slate?.split('/').pop() ?? '') : SLATES.find((x) => x.id === s)!.label();
};

/** Size of a slate thumbnail (CSS pixels). */
const thumbSize = (p: Picture) => {
  const w = Math.min(84, Math.round((64 * p.width) / p.height));
  return [w, Math.round((w * p.height) / p.width)] as const;
};

/** A slate drawn by the server for the settings being edited (not applied yet), `w` CSS pixels wide. */
const slateThumb = (style: SlateStyle, ch: ChannelConfig, p: Picture, w: number) =>
  `/api/slate.png?${new URLSearchParams({ style, channel: ch.name, width: `${p.width}`, height: `${p.height}`, num: `${ch.frameRate.num}`, den: `${ch.frameRate.den}`, w: `${w * 2}`, ...(style === 'custom' ? { image: p.slate ?? '' } : {}) })}`;

/** `picture` is "" for a destination wired to no format. */
type Dest = { kind: DestKind; picture: string; value: CoreOutput | Html5Output };

/** The destinations whose wire was removed (kept, not started). */
const UNWIRED: Picture = { id: '', name: '', width: 0, height: 0, outputs: emptyOutputs() };
const unwiredOf = (ch: ChannelConfig): Picture => ({ ...UNWIRED, outputs: ch.unwired ?? UNWIRED.outputs });

/** The destination list of a format, or of the unwired destinations (""). */
const outputsOf = (c: ChannelConfig, picture: string): OutputsConfig => {
  if (!picture) return (c.unwired ??= emptyOutputs());
  return picture === 'main' ? c.outputs : (c.renditions ?? []).find((r) => r.id === picture)!.outputs;
};

/** "50p", "59.94p". */
const rateLabel = (ch: ChannelConfig) => `${+(ch.frameRate.num / ch.frameRate.den).toFixed(2)}${ch.interlaced ? 'i' : 'p'}`;
/** Node title of a format: "Main format · 1920×1080 50p", "9:16 · 1080×1920". */
const formatTitle = (p: Picture, ch: ChannelConfig) => `${p.name} · ${p.width}×${p.height}${p.id === 'main' ? ` ${rateLabel(ch)}` : ''}`;
const isOn = (d: Dest) => (d.value as { enabled?: boolean }).enabled !== false;

function dests(p: Picture): Dest[] {
  const o = p.outputs;
  return [
    ...(o.html5 ?? []).map((value) => ({ kind: 'html5' as const, picture: p.id, value })),
    ...(o.core ?? []).map((value) => ({ kind: 'core' as const, picture: p.id, value })),
  ];
}

const listOf = (o: OutputsConfig, kind: DestKind): { id: string }[] => (kind === 'core' ? (o.core ??= []) : (o.html5 ??= []));

const formatLabel = (ch: ChannelConfig) => {
  const f = VIDEO_FORMATS[videoFormatIndex(ch)];
  return f?.label ?? `${ch.width}×${ch.height} ${+(ch.frameRate.num / ch.frameRate.den).toFixed(2)}${ch.interlaced ? 'i' : 'p'}`;
};

/** "1080i 50", "720p 59.94": a source's format, named like the video formats. */
const sourceFormatName = (f: { h: number; fps: number; interlaced: boolean }) => `${f.h}${f.interlaced ? 'i' : 'p'} ${+f.fps.toFixed(2)}`;

/** The web page of an HTML5 output (its background is its own). */
const outputUrl = (path: string) => `${location.origin}/output/${path.split('/').map(encodeURIComponent).join('/')}`;

/** Addresses of the HTML5 outputs (lower case), but `except`. */
const html5Paths = (all: ServerConfig, except?: Html5Output) =>
  new Set(all.channels.flatMap((x) => [...pictures(x).map((p) => p.outputs), x.unwired].flatMap((o) => (o?.html5 ?? []).filter((h) => h !== except && h.path).map((h) => h.path!.toLowerCase()))));

/** Why an HTML5 output's address cannot be used ("" when it can), as crates/cg-server/src/config.rs checks it. */
const pathError = (all: ServerConfig, ch: ChannelConfig, o: Html5Output) => {
  const p = (o.path ?? '').trim();
  if (!p) return t('Address required');
  if (p.length > 128 || !/^[A-Za-z0-9_-]+(\/[A-Za-z0-9_-]+)*$/.test(p)) return t('Letters, digits, - or _, in parts split by /');
  if (html5Paths(all, o).has(p.toLowerCase()) || all.channels.some((x) => x.id !== ch.id && x.id === p)) return t('Address already used');
  return '';
};

/** The shape of a picture in an address: `16-9`, `9-16`… (crates/cg-server/src/config.rs ratio_slug). */
const ratioSlug = (w: number, h: number) => {
  const gcd = (a: number, b: number): number => (b ? gcd(b, a % b) : a);
  const g = Math.max(1, gcd(w, h));
  return `${w / g}-${h / g}`;
};

/** The address a new HTML5 page gets: `<program>/<ratio>/<n>` (an output of its own: its name for the ratio), `n` the first free; it can be changed. */
const defaultPath = (all: ServerConfig, ch: ChannelConfig, p?: Picture) => {
  const taken = html5Paths(all);
  const shape = p && (p.bus ?? 0) > 0 ? slug(p.name) : ratioSlug(p?.width ?? ch.width, p?.height ?? ch.height);
  const base = `${slug(ch.name)}/${shape}`;
  let n = 1;
  while (taken.has(`${base}/${n}`.toLowerCase())) n++;
  return `${base}/${n}`;
};

const slug = (s: string) =>
  s
    .toLowerCase()
    .normalize('NFD')
    .replace(/[̀-ͯ]/g, '')
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '') || 'item';

const unique = (base: string, taken: Set<string>) => {
  if (!taken.has(base)) return base;
  let n = 2;
  while (taken.has(`${base}-${n}`)) n++;
  return `${base}-${n}`;
};

/** Node positions, per browser (moving a node does not restart the outputs). */
const LAYOUT_KEY = 'pulse.outputsLayout';
type Layout = Record<string, Record<string, { x: number; y: number }>>;
export type Mode = 'outputs' | 'inputs' | 'tracking';

/** The config without its inputs (what restarts the outputs). */
const withoutInputs = (c: ServerConfig) => JSON.stringify({ ...c, inputs: undefined });

const readLayout = (): Layout => {
  try {
    return JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? '{}');
  } catch {
    return {};
  }
};

export function Outputs({ mode }: { mode: Mode }) {
  const { toast, projects, channels: live, live: liveState, loadOnChannel, auth } = useApp();
  const [info, setInfo] = useState<SystemInfo | null>(null);
  const [cfg, setCfg] = useState<ServerConfig | null>(null);
  const [status, setStatus] = useState<Record<string, Record<string, OutputState>>>({});
  const coreDests = useCoreDestinations();
  const coreSrcs = useCoreSources();
  // The modal choosing a new destination of the Core, for a format ("": none).
  const [coreModal, setCoreModal] = useState<{ picture: string; at?: { x: number; y: number } } | null>(null);
  const [current, setCurrent] = useState<string | null>(null);
  // The selected node ("": none, the channel's own settings in the inspector).
  const [sel, setSel] = useState<string>('');
  // Narrow screens: the inspector is a drawer over the graph.
  const [panel, setPanel] = useState(false);
  const [layout, setLayout] = useState<Layout>(readLayout);
  const [saving, setSaving] = useState(false);
  const [copied, setCopied] = useState<string | null>(null);
  const [wire, setWire] = useState<{ from: string; moving?: string; x: number; y: number } | null>(null);
  // The add menu of the canvas: where it opens (in the window), what it offers, where the new node goes (on the plane).
  const [addMenu, setAddMenu] = useState<{ x: number; y: number; fams: AddFamily[]; picture?: string; at?: { x: number; y: number } } | null>(null);
  const [addSub, setAddSub] = useState<AddFamily | null>(null);
  const [slatePick, setSlatePick] = useState<string | null>(null);
  // The channel whose name is typed in its tab, and the menu of a tab.
  const [renaming, setRenaming] = useState<string | null>(null);
  const [tabMenu, setTabMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  // Where a press in the void of the canvas began: released there, it selects the channel.
  const voidDown = useRef<{ x: number; y: number } | null>(null);
  const inputLive = useInputs();
  const planeRef = useRef<HTMLDivElement>(null);
  // The nodes' heights as drawn: the wires going back left pass between them.
  const [heights, setHeights] = useState<Record<string, number>>({});
  useLayoutEffect(() => {
    const next: Record<string, number> = {};
    planeRef.current?.querySelectorAll<HTMLElement>('[data-node]').forEach((n) => (next[n.dataset.node!] = n.offsetHeight));
    setHeights((cur) => (Object.keys(next).length === Object.keys(cur).length && Object.entries(next).every(([k, h]) => cur[k] === h) ? cur : next));
  });
  // The add menu closes on a click elsewhere.
  useEffect(() => {
    if (!addMenu) return;
    const close = () => setAddMenu(null);
    window.addEventListener('pointerdown', close);
    return () => window.removeEventListener('pointerdown', close);
  }, [addMenu]);
  useEffect(() => {
    if (!tabMenu) return;
    const close = () => setTabMenu(null);
    window.addEventListener('pointerdown', close);
    return () => window.removeEventListener('pointerdown', close);
  }, [tabMenu]);
  // Esc: the add menu of the canvas, then the drawer of the inspector.
  useEffect(() => {
    const esc = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || document.querySelector('.modal-back')) return;
      if (addMenu) (e.preventDefault(), setAddMenu(null));
      else if (tabMenu) (e.preventDefault(), setTabMenu(null));
      else if (panel) (e.preventDefault(), setPanel(false));
    };
    window.addEventListener('keydown', esc);
    return () => window.removeEventListener('keydown', esc);
  });
  // Arrange lays the nodes out from left to right (the graph is only known further down).
  const arrangeRef = useRef<() => void>(() => {});
  const cv = useCanvasView('outputs', '.oc-node', { onArrange: () => arrangeRef.current() });
  // Opening the page, or another channel: the whole graph in view (as Fit).
  const ready = !!cfg;
  const fit = cv.fit;
  useEffect(() => {
    if (!ready) return;
    const h = requestAnimationFrame(fit);
    return () => cancelAnimationFrame(h);
  }, [ready, current, fit]);
  // Node widths, per browser.
  const [widths, setWidths] = useState<Record<string, number>>(() => {
    try {
      return JSON.parse(localStorage.getItem('pulse.outputs.widths') ?? '{}');
    } catch {
      return {};
    }
  });
  const setWidth = (id: string, w: number) =>
    setWidths((cur) => {
      const next = { ...cur, [id]: w };
      try {
        localStorage.setItem('pulse.outputs.widths', JSON.stringify(next));
      } catch {
        /* private mode */
      }
      return next;
    });
  const widthOf = (id: string) => widths[id] ?? (id.startsWith('pic:') ? FORMAT_W : NODE_W);

  const load = async () => {
    const i = await api<SystemInfo>('GET', '/api/system');
    setInfo(i);
    setCfg(structuredClone(i.config));
  };
  useEffect(() => {
    load().catch((e) => toast(String(e), 'error'));
    const poll = () =>
      api<Record<string, Record<string, OutputState>>>('GET', '/api/outputs/status')
        .then(setStatus)
        .catch(() => {});
    poll();
    const h = setInterval(() => document.hidden || void poll(), 3000);
    return () => clearInterval(h);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(() => {
    try {
      localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout));
    } catch {
      /* private mode */
    }
  }, [layout]);

  // Another admin applied changes: follow them, unless we are editing.
  const editing = useRef(false);
  const appliedAt = useRef(0);
  useChanged('config', () => {
    if (Date.now() - appliedAt.current < 5000) return; // our own Apply
    if (editing.current) toast(t('Another user changed the outputs. Discard your changes to see theirs.'), 'info');
    else load().catch(() => {});
  });
  const dirty = useMemo(() => !!info && !!cfg && JSON.stringify(info.config) !== JSON.stringify(cfg), [info, cfg]);
  const outputsDirty = useMemo(() => !!info && !!cfg && withoutInputs(info.config) !== withoutInputs(cfg), [info, cfg]);
  editing.current = dirty;
  if (!can.admin(auth?.user)) return <div className="loading">{t('Only administrators set up the outputs.')}</div>;
  if (!info || !cfg) return <div className="loading">{t('Loading outputs…')}</div>;

  const chIndex = Math.max(0, cfg.channels.findIndex((c) => c.id === current));
  const ch = cfg.channels[chIndex];
  const saved = info.config.channels.find((c) => c.id === ch?.id);

  const edit = (fn: (c: ServerConfig) => void) => {
    const next = structuredClone(cfg);
    fn(next);
    setCfg(next);
  };
  const editCh = (fn: (c: ChannelConfig, all: ServerConfig) => void) => edit((c) => fn(c.channels[chIndex], c));

  // ---- graph ----
  const pics = ch ? pictures(ch) : [];
  const allDests = [...pics.flatMap(dests), ...(ch ? dests(unwiredOf(ch)) : [])];
  /** « #2 »: the rank of a destination among the channel's of its kind, when there are several. */
  const sameKind = (d: Dest) => {
    const all = allDests.filter((x) => x.kind === d.kind);
    return all.length > 1 ? `#${all.findIndex((x) => x.value.id === d.value.id) + 1}` : undefined;
  };
  // Live inputs placed as sources (a column between the program and the formats).
  // (Not the camera tracking inputs: no picture.)
  const inputs = (cfg.inputs ?? []).filter((i) => i.kind !== 'tracking');
  const coreSourceOf = (i?: InputConfig) => (i ? coreSrcs.list?.find((s) => s.key === i.coreSource) : undefined);
  const coreDestOf = (o: CoreOutput) => coreDests.list?.find((x) => x.id === o.destination);
  /** The destinations of the Core some core output already sends to (but `except`). */
  const usedCore = (except?: string) => new Set(cfg.channels.flatMap((c) => [...pictures(c), unwiredOf(c)].flatMap((p) => (p.outputs.core ?? []).filter((o) => o.id !== except).map((o) => o.destination))));
  const srcIds = ch ? (ch.sources ?? []).filter((id) => inputs.some((i) => i.id === id)) : [];
  const inputOf = (id: string) => inputs.find((i) => i.id === id);
  const shift = srcIds.length ? NODE_W + 80 : 0;
  const graphicsOnly = (pic: string) => (ch?.graphicsOnly ?? []).includes(pic);
  const pos: Record<string, { x: number; y: number }> = {};
  allDests.forEach((d, i) => (pos[d.value.id] = { x: COL.dest + shift, y: 50 + i * 128 }));
  pics.forEach((p, i) => {
    const ys = allDests.filter((d) => d.picture === p.id).map((d) => pos[d.value.id].y);
    pos[`pic:${p.id}`] = { x: COL.picture + shift, y: ys.length ? (Math.min(...ys) + Math.max(...ys)) / 2 : 50 + i * 170 };
  });
  const picYs = pics.map((p) => pos[`pic:${p.id}`].y);
  pos.program = { x: COL.program, y: picYs.length ? (Math.min(...picYs) + Math.max(...picYs)) / 2 : 50 };
  srcIds.forEach((id, i) => (pos[`src:${id}`] = { x: COL.program + shift, y: 50 + i * 128 }));
  const own = (ch && layout[ch.id]) ?? {};
  // Places saved when the sources stood before the program are not kept.
  const stale = srcIds.some((id) => own[`src:${id}`] && own.program && own[`src:${id}`].x < own.program.x);
  for (const k of Object.keys(pos)) if (own[k] && !(stale && (k === 'program' || k.startsWith('src:')))) pos[k] = own[k];

  const savedDest = (id: string) => !!saved && pictures(saved).some((p) => dests(p).some((d) => d.value.id === id));
  const destStatus = (d: Dest): { tone: 'ok' | 'warn' | 'idle'; text: string; raw?: string } => {
    if (!d.picture) return { tone: 'idle', text: t('Not connected: drag a wire from a format to it') };
    if (d.kind === 'html5') return { tone: 'ok', text: t('Web link') };
    if (!isOn(d)) return { tone: 'idle', text: tc('output', 'Off') };
    if (!savedDest(d.value.id)) return { tone: 'idle', text: t('Not applied yet') };
    const s = status[ch.id]?.[d.value.id];
    if (s && !s.ok) return { tone: 'warn', text: friendlyError(s.message), raw: s.message };
    if (coreDests.error) return { tone: 'warn', text: t('Strata Core unreachable'), raw: coreDests.error };
    const cd = coreDestOf(d.value as CoreOutput);
    if (coreDests.list && !cd) return { tone: 'warn', text: t('Not in the Core') };
    if (cd?.status?.error) return { tone: 'warn', text: friendlyError(cd.status.error), raw: cd.status.error };
    if (!s || !cd?.source) return { tone: 'idle', text: t('Starting…') };
    return { tone: 'ok', text: t('Running') };
  };
  const projectName = (id?: string | null) => projects.find((p) => p.id === id)?.name;
  const liveCh = live.find((c) => c.id === ch?.id);
  type GNode = { id: string; kind: Kind; title: string; sub: string; tone: 'ok' | 'warn' | 'idle'; status: string; raw?: string; badge?: string; on?: boolean; loose?: boolean; label?: string; color?: string; icon?: typeof Play; extra?: React.ReactNode };
  const bgInput = ch?.background && srcIds.includes(ch.background) ? inputOf(ch.background) : undefined;
  /** What a source sends and how it sits with the program's format. */
  const srcCheck = (id: string) => {
    const i = inputLive.find((x) => x.id === id);
    const f = i && i.live && i.height && i.fps ? { w: i.width, h: i.height, fps: i.fps, interlaced: !!i.interlaced } : null;
    if (!ch || !f) return { state: 'none' as const, f: null, name: '' };
    const name = sourceFormatName(f);
    const chFps = ch.frameRate.num / Math.max(1, ch.frameRate.den);
    const same = f.w === ch.width && f.h === ch.height && Math.abs(f.fps - chFps) < 0.05 && f.interlaced === !!ch.interlaced;
    return { state: same ? ('same' as const) : ch.sourceConvert === name ? ('convert' as const) : ('differs' as const), f, name };
  };
  /** The video format matching a source's (to switch the program to it), if any. */
  const formatOfSource = (f: { w: number; h: number; fps: number; interlaced: boolean }) => VIDEO_FORMATS.find((v) => v.width === f.w && v.height === f.h && !!v.interlaced === f.interlaced && Math.abs(v.rate.num / v.rate.den - f.fps) < 0.05);
  const convertSource = (name: string) => editCh((c) => void (c.sourceConvert = name));
  const programToSource = (f: { w: number; h: number; fps: number; interlaced: boolean }) => {
    const v = formatOfSource(f);
    if (!v) return;
    editCh((c) => {
      Object.assign(c, { width: v.width, height: v.height, frameRate: { ...v.rate } });
      if (v.interlaced) c.interlaced = true;
      else delete c.interlaced;
      delete c.sourceConvert;
    });
  };
  /** The three ways out of a source whose format differs from the program's. */
  const sourceChoices = (id: string, c: ReturnType<typeof srcCheck>, big = false) => {
    if (c.state !== 'differs' || !c.f) return null;
    const f = c.f;
    const v = formatOfSource(f);
    return (
      <div className={`oc-src-choices ${big ? 'big' : ''}`} onPointerDown={(e) => e.stopPropagation()}>
        <button type="button" className="on" onClick={() => convertSource(c.name)}>
          <RefreshCw size={13} /> {t('Convert live')}
        </button>
        <button type="button" disabled={!v} title={v ? undefined : t('No channel format matches this source')} onClick={() => programToSource(f)}>
          <Play size={13} /> {t('Program in {format}', { format: v?.label ?? c.name })}
        </button>
        <button
          type="button"
          onClick={() => {
            setSel(`src:${id}`);
            setPanel(true);
          }}
        >
          <ArrowLeftRight size={13} /> {t('Change the source')}
        </button>
      </div>
    );
  };
  const nodes: GNode[] = ch
    ? [
        {
          id: 'program',
          kind: 'program',
          title: ch.name,
          sub: `${formatLabel(ch)}\n${projectName(liveCh?.projectId) ? t('plays “{name}”', { name: projectName(liveCh?.projectId)! }) : t('no project loaded')}${bgInput ? `\n${t('over {name}', { name: bgInput.name })}` : ''}`,
          tone: liveCh ? 'ok' : 'idle',
          status: liveCh ? t('Running') : t('Not applied yet'),
        },
        ...srcIds.map((id): GNode => {
          const i = inputOf(id)!;
          const cs = coreSourceOf(i);
          const wired = ch.background === id;
          const c = srcCheck(id);
          const st: [GNode['tone'], string] = !wired
            ? ['idle', t('Not connected: drag a wire from the program')]
            : c.state === 'none'
              ? ['idle', t('No signal')]
              : c.state === 'same'
                ? ['ok', t('Under the graphics')]
                : c.state === 'convert'
                  ? ['ok', t('Live conversion')]
                  : ['warn', t('Different format')];
          return {
            id: `src:${id}`,
            kind: 'source',
            label: cs ? `${t('Source')} · ${coreKindLabel(cs.kind)}` : t('Source'),
            title: i.name,
            sub: i.enabled === false ? tc('output', 'Off') : c.f ? (c.state === 'differs' ? `${c.name} ≠ ${formatLabel(ch)}` : c.name) : '',
            tone: st[0],
            status: st[1],
            loose: !wired,
            extra: (
              <>
                {cs?.logo && (
                  <span className="oc-src-logo">
                    <SourceLogo src={cs} size={16} />
                  </span>
                )}
                {wired ? sourceChoices(id, c) : null}
              </>
            ),
          };
        }),
        ...pics.map((p) => ({ id: `pic:${p.id}`, kind: 'picture' as const, ...((p.bus ?? 0) > 0 ? { label: t('Output {n}', { n: (p.bus ?? 0) + 1 }), color: OUTPUT_COLOR, icon: MonitorPlay } : {}), title: formatTitle(p, ch), sub: `${ratioOf(p.width, p.height)}${slateName(p) ? `\n${t('Without project: {name}', { name: slateName(p) })}` : ''}`, tone: 'ok' as const, status: tn(dests(p).length, '{n} destination', '{n} destinations') })),
        ...allDests.map((d): GNode => {
          const st = destStatus(d);
          if (d.kind === 'html5') {
            const o = d.value as Html5Output;
            const bg = BACKGROUNDS.find((b) => b.value === o.background);
            return { id: o.id, kind: 'html5', title: o.name || t('Web page'), sub: `/output/${o.path ?? ''}\n${bg ? t(bg.label) : o.background}`, tone: st.tone, status: st.text, raw: st.raw, badge: sameKind(d), loose: !d.picture };
          }
          const o = d.value as CoreOutput;
          const cd = coreDestOf(o);
          return {
            id: o.id,
            kind: 'core',
            title: o.name || cd?.name || o.destination,
            sub: cd ? `${coreKindLabel(cd.kind)}${cd.url ? ` · ${cd.url}` : ''}` : o.destination,
            tone: st.tone,
            status: st.text,
            raw: st.raw,
            badge: o.key !== false && cd?.alpha === true ? tc('sdi', 'Key') : undefined,
            on: isOn(d),
            loose: !d.picture,
          };
        }),
      ]
    : [];
  // Format → destination wires can be removed (the destination stays, unwired).
  const edges: { from: string; to: string; color: string; dest?: string; src?: boolean; via?: string }[] = ch
    ? [
        ...(bgInput ? [{ from: 'program', to: `src:${bgInput.id}`, color: KIND.source.color, src: true }] : []),
        ...pics.map((p) => (bgInput && !graphicsOnly(p.id) ? { from: `src:${bgInput.id}`, to: `pic:${p.id}`, color: KIND.source.color, via: p.id } : { from: 'program', to: `pic:${p.id}`, color: KIND.picture.color })),
        ...allDests.filter((d) => d.picture).map((d) => ({ from: `pic:${d.picture}`, to: d.value.id, color: KIND[d.kind].color, dest: d.value.id })),
      ]
    : [];
  // Program first, the destinations last (wired or not); saved like a drag of the nodes.
  arrangeRef.current = () => {
    if (!ch) return;
    const size = measureNodes(cv.ref.current, 'data-node');
    const at = autoLayout(
      nodes.map((n) => ({ id: n.id, ...(size[n.id] ?? { w: widthOf(n.id), h: 110 }), side: n.kind === 'program' ? ('start' as const) : n.kind === 'picture' || n.kind === 'source' ? undefined : ('end' as const) })),
      edges,
      { origin: { x: COL.program, y: 40 }, anchorY: 27 },
    );
    setLayout((l) => ({ ...l, [ch.id]: { ...(l[ch.id] ?? {}), ...at } }));
  };
  const width = Math.max(980, ...Object.entries(pos).map(([id, p]) => p.x + widthOf(id) + 60));
  const height = Math.max(560, ...Object.values(pos).map((p) => p.y + 160));

  // ---- actions ----
  const selDest = allDests.find((d) => d.value.id === sel);
  const selPic = sel.startsWith('pic:') ? pics.find((p) => `pic:${p.id}` === sel) : undefined;
  const takenIds = () => new Set(allDests.map((d) => d.value.id));

  const freeId = (kind: DestKind) => {
    const taken = takenIds();
    let k = 1;
    while (taken.has(`${kind}-${k}`)) k++;
    return `${kind}-${k}`;
  };
  /** The modal's choice: a new destination of the Core. */
  const saveCore = (v: Omit<CoreOutput, 'id'>, to = coreModal) => {
    const m = to;
    if (!m) return;
    setCoreModal(null);
    const id = freeId('core');
    editCh((c) => {
      const p = pictures(c).find((x) => x.id === m.picture);
      (outputsOf(c, p ? p.id : '').core ??= []).push({ id, ...v });
    });
    placeAt(id, m.at);
    setSel(id);
  };
  /** A new node where the canvas was right-clicked (else in its column). */
  const placeAt = (node: string, at?: { x: number; y: number }) => at && setLayout((l) => ({ ...l, [ch.id]: { ...(l[ch.id] ?? {}), [node]: at } }));

  const addPicture = (preset: (typeof PICTURE_PRESETS)[number], at?: { x: number; y: number }) => {
    const taken = new Set(pics.map((p) => p.id));
    const id = unique(preset.id, taken);
    editCh((c) => void (c.renditions ??= []).push({ id, name: preset.name, width: preset.width, height: preset.height, outputs: emptyOutputs() }));
    placeAt(`pic:${id}`, at);
    setSel(`pic:${id}`);
  };

  /** An output of its own (an « Écran plateau »): the channel's size, the playlists sent to it. */
  const addOutput = (at?: { x: number; y: number }) => {
    const taken = new Set(pics.map((p) => p.id));
    const bus = Math.max(0, ...(ch?.renditions ?? []).map((r) => r.bus ?? 0)) + 1;
    const id = unique(`output-${bus + 1}`, taken);
    editCh((c) => void (c.renditions ??= []).push({ id, name: t('Output {n}', { n: bus + 1 }), width: c.width, height: c.height, bus, outputs: emptyOutputs() }));
    placeAt(`pic:${id}`, at);
    setSel(`pic:${id}`);
  };

  /** Places a live input as a source (an input of the Core not placed yet, or a new one on a source of the Core); from the Program's « + », its video goes under the graphics when none does. */
  const addSource = (pick: { input?: string; source?: CoreSource }, at?: { x: number; y: number }, under = false) => {
    let id = pick.input;
    if (id) {
      const existing = id;
      editCh((c) => {
        c.sources = [...(c.sources ?? []), existing];
        if (under) c.background ??= existing;
      });
    } else if (pick.source) {
      const src = pick.source;
      const ids = new Set((cfg.inputs ?? []).map((i) => i.id));
      let n = 1;
      while (ids.has(`input-${n}`)) n++;
      const made = `input-${n}`;
      id = made;
      edit((c) => {
        (c.inputs ??= []).push({ id: made, name: src.label, kind: 'core', coreSource: src.key, url: '', width: 1920, height: 1080, fps: 25, buffer: 2 });
        const cc = c.channels[chIndex];
        cc.sources = [...(cc.sources ?? []), made];
        if (under) cc.background ??= made;
      });
    } else return;
    placeAt(`src:${id}`, at);
    setSel(`src:${id}`);
  };
  const selSrc = sel.startsWith('src:') ? inputOf(sel.slice(4)) : undefined;

  const removeSelected = async () => {
    if (selSrc) {
      editCh((c) => {
        c.sources = (c.sources ?? []).filter((x) => x !== selSrc.id);
        if (!c.sources.length) delete c.sources;
        if (c.background === selSrc.id) delete c.background;
      });
      setSel('');
      return;
    }
    if (selDest) {
      editCh((c) => {
        const list = listOf(outputsOf(c, selDest.picture), selDest.kind);
        list.splice(
          list.findIndex((x) => x.id === selDest.value.id),
          1,
        );
        if (c.unwired && !dests(unwiredOf(c)).length) delete c.unwired;
      });
    } else if (selPic && selPic.id !== 'main') {
      if (dests(selPic).length && !(await confirmDialog({ title: t('Remove the format “{name}”?', { name: selPic.name }), message: tn(dests(selPic).length, 'Its {n} destination is removed too.', 'Its {n} destinations are removed too.'), confirm: t('Remove'), danger: true }))) return;
      editCh((c) => void (c.renditions = (c.renditions ?? []).filter((r) => r.id !== selPic.id)));
    }
    setSel('');
  };

  /** Feeds a destination from another format ("": unwires it). */
  const moveDest = (destId: string, to: string) =>
    editCh((c) => {
      const d = [...pictures(c).flatMap(dests), ...dests(unwiredOf(c))].find((x) => x.value.id === destId);
      if (!d || d.picture === to) return;
      if (to && !pictures(c).some((x) => x.id === to)) return;
      const list = listOf(outputsOf(c, d.picture), d.kind);
      const [item] = list.splice(
        list.findIndex((x) => x.id === destId),
        1,
      );
      listOf(outputsOf(c, to), d.kind).push(item);
      if (c.unwired && !dests(unwiredOf(c)).length) delete c.unwired;
    });

  const editDestById = <T,>(id: string, fn: (d: T) => void) =>
    editCh((c) => {
      const d = [...pictures(c).flatMap(dests), ...dests(unwiredOf(c))].find((x) => x.value.id === id);
      if (d) fn(d.value as T);
    });
  const editDest = <T,>(fn: (d: T) => void) => selDest && editDestById<T>(selDest.value.id, fn);
  const setOn = (id: string, on: boolean) => editDestById<{ enabled?: boolean }>(id, (d) => void (d.enabled = on));
  const setSlate = (picture: string, src: string) =>
    editCh((c) => {
      const target = picture === 'main' ? c : (c.renditions ?? []).find((r) => r.id === picture);
      if (!target) return;
      if (src) Object.assign(target, { slate: src, slateStyle: 'custom' });
      else delete target.slate;
    });
  const setSlateStyle = (picture: string, style: SlateStyle) =>
    editCh((c) => {
      const target = picture === 'main' ? c : (c.renditions ?? []).find((r) => r.id === picture);
      if (target) target.slateStyle = style;
    });

  const freeChannelId = () => {
    const ids = new Set(cfg.channels.map((c) => c.id));
    let n = cfg.channels.length + 1;
    while (ids.has(`channel-${n}`)) n++;
    return { id: `channel-${n}`, n };
  };
  const openChannel = (id: string | null) => {
    setCurrent(id);
    setSel('');
  };
  /** A new channel in the first one's format, its name typed at once in its tab. */
  const addChannel = () => {
    const first = cfg.channels[0];
    const { id, n } = freeChannelId();
    edit((c) => {
      const made: ChannelConfig = { id, name: t('Channel {n}', { n }), width: first?.width ?? 1920, height: first?.height ?? 1080, frameRate: first?.frameRate ?? { num: 50, den: 1 }, projectId: null, outputs: emptyOutputs(), renditions: [] };
      made.outputs.html5!.push({ id: 'html5-1', name: t('Web page'), path: defaultPath(c, made), background: '' });
      c.channels.push(made);
    });
    openChannel(id);
    setRenaming(id);
  };
  /** A copy beside it: its formats, sources and web pages (their own addresses), not its destinations of the Core (one picture each). */
  const duplicateChannel = (from: string) => {
    const src = cfg.channels.find((c) => c.id === from);
    if (!src) return;
    const { id } = freeChannelId();
    edit((c) => {
      const made: ChannelConfig = { ...structuredClone(src), id, name: t('{name} (copy)', { name: src.name }) };
      const all = [{ o: made.outputs, p: undefined as Picture | undefined }, ...(made.renditions ?? []).map((r) => ({ o: r.outputs, p: r as Picture })), ...(made.unwired ? [{ o: made.unwired, p: undefined }] : [])];
      for (const { o } of all) {
        o.core = [];
        for (const h of o.html5 ?? []) h.path = '';
      }
      c.channels.splice(c.channels.findIndex((x) => x.id === from) + 1, 0, made);
      for (const { o, p } of all) for (const h of o.html5 ?? []) h.path = defaultPath(c, made, p);
    });
    setLayout((l) => (l[from] ? { ...l, [id]: structuredClone(l[from]) } : l));
    openChannel(id);
  };
  const renameChannel = (id: string, name: string) => {
    setRenaming(null);
    const v = name.trim();
    if (v && v !== cfg.channels.find((c) => c.id === id)?.name) edit((c) => void (c.channels.find((x) => x.id === id)!.name = v));
  };
  const removeChannel = async (id: string) => {
    const gone = cfg.channels.find((c) => c.id === id);
    if (!gone || cfg.channels.length < 2) return;
    if (!(await confirmDialog({ title: t('Remove the channel “{name}”?', { name: gone.name }), message: t('All its outputs and its scheduled takes are removed too.'), confirm: t('Remove'), danger: true }))) return;
    edit((c) => void (c.channels = c.channels.filter((x) => x.id !== id)));
    if (id === ch.id) openChannel(null);
  };

  const apply = async () => {
    setSaving(true);
    try {
      appliedAt.current = Date.now();
      await api('PUT', '/api/system/config', cfg);
      toast(outputsDirty ? t('Outputs applied — the engine is restarting') : t('Inputs applied'), 'info');
      // The server may still be restarting: try again until it answers.
      const reload = (tries: number) => void load().catch(() => tries > 0 && setTimeout(() => reload(tries - 1), 1000));
      setTimeout(() => reload(15), 1500);
    } catch (e) {
      toast(friendlyError((e as Error).message), 'error');
    } finally {
      setSaving(false);
    }
  };

  const copy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(text);
      setTimeout(() => setCopied((c) => (c === text ? null : c)), 1500);
    } catch {
      toast(text);
    }
  };

  // ---- drag ----
  const grab = (e: React.PointerEvent, id: string) => {
    if (e.button !== 0) return;
    e.preventDefault();
    setSel(id);
    if ((e.target as HTMLElement).closest('.cv-resize')) return;
    const start = { mx: e.clientX, my: e.clientY, ...pos[id] };
    const chId = ch.id;
    const z = cv.view.zoom;
    const move = (ev: PointerEvent) =>
      setLayout((l) => ({ ...l, [chId]: { ...(l[chId] ?? {}), [id]: { x: Math.round(start.x + (ev.clientX - start.mx) / z), y: Math.round(start.y + (ev.clientY - start.my) / z) } } }));
    document.body.classList.add('cv-moving');
    const up = () => {
      document.body.classList.remove('cv-moving');
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  // ---- wiring with the mouse ----
  // From a picture's output: drop on a destination to feed it, or in the
  // void to create one there. From a destination's input: drop on another
  // picture to feed it from there.
  const planePoint = (ev: { clientX: number; clientY: number }) => {
    return cv.toWorld(ev.clientX, ev.clientY);
  };
  /** Where a node dropped at `p` goes (its input port at the pointer). */
  const nodeAt = (p: { x: number; y: number }) => ({ x: Math.max(0, Math.round(p.x)), y: Math.max(10, Math.round(p.y - 27)) });
  const openAdd = (p: { x: number; y: number }, fams: AddFamily[], more?: { picture?: string; at?: { x: number; y: number } }) => {
    setAddSub(null);
    setAddMenu({ x: p.x, y: p.y, fams, ...more });
  };
  const addRun = (fn: () => void) => {
    fn();
    setAddMenu(null);
  };
  /** The choices of one family of the add menu. */
  const addItems = (f: AddFamily) => {
    const at = addMenu?.at;
    if (f === 'format')
      return PICTURE_PRESETS.map((p) => (
        <button key={p.id} onClick={() => addRun(() => addPicture(p, at))}>
          <Frame size={14} color={KIND.picture.color} /> {p.name}
          <span className="oc-add-hint">
            {p.width}×{p.height}
          </span>
        </button>
      ));
    if (f === 'source') {
      const placed = new Set(ch.sources ?? []);
      const free = inputs.filter((i) => i.kind === 'core' && !placed.has(i.id));
      const read = new Set(inputs.map((i) => i.coreSource));
      const more = (coreSrcs.list ?? []).filter((s) => !read.has(s.key));
      if (!free.length && !more.length)
        return (
          <button className="unavailable" disabled>
            {coreSrcs.error ? t('Strata Core unreachable') : t('No source')}
          </button>
        );
      return (
        <>
          {free.map((i) => {
            const cs = coreSourceOf(i);
            return (
              <button key={i.id} onClick={() => addRun(() => addSource({ input: i.id }, at, !at))}>
                {cs?.logo ? <SourceLogo src={cs} size={14} /> : <ArrowRightToLine size={14} color={KIND.source.color} />} {i.name}
                {cs && <span className="oc-add-hint">{coreKindLabel(cs.kind)}</span>}
              </button>
            );
          })}
          {more.map((s) => (
            <button key={s.key} onClick={() => addRun(() => addSource({ source: s }, at, !at))}>
              {s.logo ? <SourceLogo src={s} size={14} /> : <ArrowRightToLine size={14} color={KIND.source.color} />} {s.label}
              <span className="oc-add-hint">{coreKindLabel(s.kind)}</span>
            </button>
          ))}
        </>
      );
    }
    if (f === 'dest') {
      // The destinations of the Core still free: sent to by no output here, and fed by nothing else.
      const used = usedCore();
      const free = (coreDests.list ?? []).filter((d) => !used.has(d.id) && !d.source);
      if (!free.length)
        return (
          <button className="unavailable" disabled>
            {coreDests.error ? t('Strata Core unreachable') : t('No free destination')}
          </button>
        );
      const Icon = KIND.core.icon;
      return free.map((d) => (
        <button key={d.id} onClick={() => addRun(() => saveCore({ destination: d.id, name: d.name, key: d.alpha === true, enabled: true }, { picture: addMenu?.picture ?? '', at }))}>
          <Icon size={14} color={KIND.core.color} /> {d.name}
          <span className="oc-add-hint">{coreKindLabel(d.kind)}</span>
        </button>
      ));
    }
    return null;
  };
  /** The « + » after a node's output: what follows it, wired to it. */
  const plusAfter = (fams: AddFamily[], picture?: string) => (
    <button
      className="oc-plus"
      title={t('Add')}
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => {
        const r = e.currentTarget.getBoundingClientRect();
        openAdd({ x: r.right + 6, y: r.top - 6 }, fams, { picture });
      }}
    >
      <Plus size={13} />
    </button>
  );
  const startWire = (e: React.PointerEvent, from: string, moving?: string) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    setAddMenu(null);
    setWire({ from, moving, ...planePoint(e) });
    const move = (ev: PointerEvent) => setWire((w) => w && { ...w, ...planePoint(ev) });
    const up = (ev: PointerEvent) => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      setWire(null);
      const target = (document.elementFromPoint(ev.clientX, ev.clientY) as HTMLElement | null)?.closest<HTMLElement>('[data-node]')?.dataset.node;
      // From the program: onto a source, its video goes under the graphics;
      // onto a format, that format gets the graphics only.
      if (from === 'program') {
        if (target?.startsWith('src:')) editCh((c) => void (c.background = target.slice(4)));
        else if (target?.startsWith('pic:')) editCh((c) => void (c.background && (c.graphicsOnly = [...new Set([...(c.graphicsOnly ?? []), target.slice(4)])])));
        return;
      }
      // From a source: onto a format, it gets the graphics over this video.
      if (from.startsWith('src:')) {
        if (target?.startsWith('pic:'))
          editCh((c) => {
            c.background = from.slice(4);
            c.graphicsOnly = (c.graphicsOnly ?? []).filter((x) => x !== target.slice(4));
            if (!c.graphicsOnly.length) delete c.graphicsOnly;
          });
        return;
      }
      const targetPic = target?.startsWith('pic:') ? target.slice(4) : undefined;
      if (moving) {
        if (targetPic) moveDest(moving, targetPic);
        return;
      }
      if (target && !target.startsWith('pic:') && target !== 'program') moveDest(target, from);
      else if (!target) {
        openAdd({ x: ev.clientX, y: ev.clientY }, ['dest'], { picture: from, at: nodeAt(planePoint(ev)) });
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  const selNode = nodes.find((n) => n.id === sel);
  /** The channel's name and format: its own settings (nothing selected) and the program's. */
  const chFields = ch && (
    <>
      <Field label={t('Name')}>
        <input value={ch.name} onChange={(e) => editCh((c) => void (c.name = e.target.value))} />
      </Field>
      <Field label={t('Video format')}>
        <Dropdown
          value={String(videoFormatIndex(ch))}
          title={t('Video format')}
          options={[...(videoFormatIndex(ch) < 0 ? [{ value: '-1', label: formatLabel(ch), disabled: true }] : []), ...VIDEO_FORMATS.map((f, i) => ({ value: String(i), label: f.label }))]}
          onChange={(v) =>
            editCh((c) => {
              const f = VIDEO_FORMATS[Number(v)];
              if (!f) return;
              c.width = f.width;
              c.height = f.height;
              c.frameRate = f.rate;
              if (f.interlaced) c.interlaced = true;
              else delete c.interlaced;
            })
          }
        />
      </Field>
    </>
  );
  const warns = (c: ChannelConfig) => Object.values(status[c.id] ?? {}).some((s) => !s.ok);

  return (
    <div className="vs-page">
      {mode === 'tracking' ? (
        <TrackingMode cfg={cfg} saved={info.config} edit={edit} />
      ) : mode !== 'outputs' ? (
        <InputsMode cfg={cfg} saved={info.config} edit={edit} />
      ) : (
        ch && (
            <main className={`oc-main ${panel ? 'ux3-panel-open' : ''}`}>
              <div className="oc-body">
                <div
                  {...cv.viewport}
                  className={`oc-canvas ${cv.viewport.className}`}
                  onPointerDown={(e) => {
                    setAddMenu(null);
                    voidDown.current = e.button === 0 && !(e.target as HTMLElement).closest('[data-node], .cv-controls, .oc-add-menu') ? { x: e.clientX, y: e.clientY } : null;
                    cv.viewport.onPointerDown(e);
                  }}
                  onPointerUp={(e) => {
                    const d = voidDown.current;
                    voidDown.current = null;
                    if (d && Math.hypot(e.clientX - d.x, e.clientY - d.y) < 4) setSel('');
                  }}
                >
                  <div ref={planeRef} data-canvas-void className={`oc-plane ${wire ? (wire.moving ? 'wiring-in' : 'wiring-out') : ''}`} style={{ width, height, ...cv.spaceStyle }}
                    onPointerDown={() => setAddMenu(null)}
                    onContextMenu={(e) => {
                      if ((e.target as HTMLElement).closest('[data-node], .oc-add-menu')) return;
                      e.preventDefault();
                      openAdd({ x: e.clientX, y: e.clientY }, ADD_FAMILIES, { at: nodeAt(planePoint(e)) });
                    }}
                  >
<svg className="oc-wires" width={width} height={height} aria-hidden="true">
                      {edges.map((e) => {
                        const a = pos[e.from];
                        const b = pos[e.to];
                        if (!a || !b || e.to === wire?.moving) return null;
                        const d = wirePath({ ...a, w: widthOf(e.from), h: heights[e.from] ?? 124 }, { ...b, w: widthOf(e.to), h: heights[e.to] ?? 124 });
                        if (e.src)
                          return (
                            <g key={`${e.from}-${e.to}`} className="oc-wire-g">
                              <path d={d} stroke={e.color} />
                              <path
                                d={d}
                                className="oc-wire-hit"
                                onPointerDown={(ev) => {
                                  ev.stopPropagation();
                                  if (ev.button !== 0) return;
                                  editCh((c) => void delete c.background);
                                  setSel(e.from);
                                }}
                              >
                                <title>{t('Click to remove (the source stays, not connected)')}</title>
                              </path>
                            </g>
                          );
                        if (e.via) {
                          const via = e.via;
                          return (
                            <g key={`${e.from}-${e.to}`} className="oc-wire-g">
                              <path d={d} stroke={e.color} />
                              <path
                                d={d}
                                className="oc-wire-hit"
                                onPointerDown={(ev) => {
                                  ev.stopPropagation();
                                  if (ev.button !== 0) return;
                                  editCh((c) => void (c.graphicsOnly = [...new Set([...(c.graphicsOnly ?? []), via])]));
                                  setSel(`pic:${via}`);
                                }}
                              >
                                <title>{t('Click to feed this format the graphics only')}</title>
                              </path>
                            </g>
                          );
                        }
                        if (!e.dest) return <path key={`${e.from}-${e.to}`} d={d} stroke={e.color} />;
                        const dest = e.dest;
                        return (
                          <g key={`${e.from}-${e.to}`} className={`oc-wire-g ${allDests.find((x) => x.value.id === dest)?.value && !isOn(allDests.find((x) => x.value.id === dest)!) ? 'off' : ''}`}>
                            <path d={d} stroke={e.color} />
                            {/* A wider line to click. */}
                            <path
                              d={d}
                              className="oc-wire-hit"
                              onPointerDown={(ev) => {
                                ev.stopPropagation();
                                if (ev.button !== 0) return;
                                moveDest(dest, '');
                                setSel(dest);
                              }}
                            >
                              <title>{t('Click to remove (the destination stays, not connected)')}</title>
                            </path>
                          </g>
                        );
                      })}
                      {wire &&
                        pos[`pic:${wire.from}`] &&
                        (() => {
                          const a = pos[`pic:${wire.from}`];
                          const x1 = a.x + widthOf(`pic:${wire.from}`);
                          const y1 = a.y + 27;
                          const c = Math.max(40, Math.abs(wire.x - x1) / 2);
                          return <path className="oc-wire-live" d={`M${x1},${y1} C${x1 + c},${y1} ${wire.x - c},${wire.y} ${wire.x},${wire.y}`} stroke={KIND.picture.color} />;
                        })()}
                      {wire &&
                        (wire.from === 'program' || wire.from.startsWith('src:')) &&
                        pos[wire.from] &&
                        (() => {
                          const a = pos[wire.from];
                          const x1 = a.x + widthOf(wire.from);
                          const y1 = a.y + 27;
                          const c = Math.max(40, Math.abs(wire.x - x1) / 2);
                          return <path className="oc-wire-live" d={`M${x1},${y1} C${x1 + c},${y1} ${wire.x - c},${wire.y} ${wire.x},${wire.y}`} stroke={KIND.source.color} />;
                        })()}
                      {wire &&
                        !wire.from &&
                        wire.moving &&
                        pos[wire.moving] &&
                        (() => {
                          // An unwired destination looking for its format: from the mouse to its input.
                          const b = pos[wire.moving];
                          const y2 = b.y + 27;
                          const c = Math.max(40, Math.abs(b.x - wire.x) / 2);
                          return <path className="oc-wire-live" d={`M${wire.x},${wire.y} C${wire.x + c},${wire.y} ${b.x - c},${y2} ${b.x},${y2}`} stroke={KIND.picture.color} />;
                        })()}
                    </svg>
                    {nodes.map((n) => {
                      const k = { ...KIND[n.kind], ...(n.color ? { color: n.color } : {}) };
                      const Icon = n.icon ?? k.icon;
                      return (
                        <div key={n.id} data-node={n.id} className={`oc-node ${n.kind} ${n.id === selNode?.id ? 'sel' : ''} ${n.on === false ? 'off' : ''} ${n.loose ? 'loose' : ''}`} style={{ left: pos[n.id].x, top: pos[n.id].y, width: widthOf(n.id), ['--k' as string]: k.color }} onPointerDown={(e) => grab(e, n.id)} onDoubleClick={() => setPanel(true)}>
                          <div className="oc-node-head">
                            <span className="oc-icon">
                              <Icon size={15} />
                            </span>
                            <span className="grow">
                              <small>
                                {n.label ?? t(k.label)}
                                {n.badge && <span className="vs-badge">{n.badge}</span>}
                              </small>
                              <strong title={n.title}>{n.title}</strong>
                            </span>
                            {n.on !== undefined && <OnSwitch on={n.on} mini onChange={(v) => setOn(n.id, v)} />}
                          </div>
                          <div className="oc-node-sub">{n.sub}</div>
                          {n.extra}
                          <div className="oc-node-status">
                            <span className={`oc-dot ${n.tone}`} />
                            <span className="oc-status-text" title={n.raw ?? n.status}>
                              {n.status}
                            </span>
                          </div>
                          {n.kind === 'picture' && <span className="oc-port in" />}
                          {n.kind !== 'program' && n.kind !== 'picture' && n.kind !== 'source' && (
                            <span className="oc-port in grab" title={t('Drag to a format')} onPointerDown={(e) => startWire(e, allDests.find((d) => d.value.id === n.id)!.picture, n.id)} />
                          )}
                          {n.kind === 'program' && (srcIds.length > 0 ? <span className="oc-port out grab" title={t('Drag to a source or a format')} onPointerDown={(e) => startWire(e, 'program')} /> : <span className="oc-port out" />)}
                          {n.kind === 'source' && <span className="oc-port in" />}
                          {n.kind === 'source' && <span className="oc-port out grab" title={t('Drag to a format')} onPointerDown={(e) => startWire(e, n.id)} />}
                          {n.kind === 'picture' && <span className="oc-port out grab" title={t('Drag to an output')} onPointerDown={(e) => startWire(e, n.id.slice(4))} />}
                          {n.kind === 'program' && plusAfter(['format', 'output', 'source'])}
                          {n.kind === 'picture' && plusAfter(['dest'], n.id.slice(4))}
                          <ResizeCorner onPointerDown={(e) => cv.resize(e, (w) => setWidth(n.id, w))} />
                        </div>
                      );
                    })}
                    {addMenu &&
                      createPortal(
                      <div className="menu oc-add-menu oc-add-root" ref={keepInWindow} style={{ left: addMenu.x, top: addMenu.y }} onPointerDown={(e) => e.stopPropagation()} onContextMenu={(e) => e.preventDefault()}>
                        {addMenu.fams.length === 1
                          ? addItems(addMenu.fams[0])
                          : addMenu.fams.map((f) => {
                              const look = ADD_LOOK[f];
                              if (f === 'output')
                                return (
                                  <button key={f} onMouseEnter={() => setAddSub(null)} onClick={() => addRun(() => addOutput(addMenu.at))}>
                                    <look.icon size={14} color={look.color} /> {t(look.label)}
                                  </button>
                                );
                              return (
                                <div key={f} className="oc-add-wrap" onMouseEnter={() => setAddSub(f)}>
                                  <button className={addSub === f ? 'on' : ''} onClick={() => setAddSub(f)}>
                                    <look.icon size={14} color={look.color} /> {t(look.label)}
                                    <ChevronRight size={12} className="oc-add-chev" />
                                  </button>
                                  {addSub === f && <div className={`menu oc-add-menu oc-add-sub ${addMenu.x > window.innerWidth - 420 ? 'left' : ''} ${addMenu.y > window.innerHeight / 2 ? 'up' : ''}`}>{addItems(f)}</div>}
                                </div>
                              );
                            })}
                      </div>,
                      document.body,
                    )}
                  </div>
                  {cv.controls}
                </div>
                <button className="btn small ux3-drawer-btn" onClick={() => setPanel(true)}>
                  <PanelRightOpen size={14} /> {t('Properties')}
                </button>

                <aside className="oc-inspector">
                  {!selNode && (
                    <div className="oc-ins-head" style={{ ['--k' as string]: 'var(--text-3)' }}>
                      <span className="oc-swatch" />
                      <div className="grow">
                        <small>{t('Channel')}</small>
                        <strong>{ch.name}</strong>
                      </div>
                      <button className="icon-btn ghost ux3-drawer-close" title={t('Close the panel')} onClick={() => setPanel(false)}>
                        <PanelRightClose size={15} />
                      </button>
                    </div>
                  )}
                  {selNode && (
                    <div className="oc-ins-head" style={{ ['--k' as string]: selNode.color ?? KIND[selNode.kind].color }}>
                      <span className="oc-swatch" />
                      <div className="grow">
                        <small>{selNode.label ?? t(KIND[selNode.kind].label)}</small>
                        <strong>
                          {selNode.title}
                        </strong>
                      </div>
                      {selDest && selDest.kind !== 'html5' && <OnSwitch on={isOn(selDest)} onChange={(v) => setOn(selDest.value.id, v)} label={isOn(selDest) ? tc('output', 'On') : tc('output', 'Off')} />}
                      {(selDest || selSrc || (selPic && selPic.id !== 'main')) && (
                        <button className="icon-btn ghost" title={t('Remove')} onClick={removeSelected}>
                          <Trash2 size={15} />
                        </button>
                      )}
                      <button className="icon-btn ghost ux3-drawer-close" title={t('Close the panel')} onClick={() => setPanel(false)}>
                        <PanelRightClose size={15} />
                      </button>
                    </div>
                  )}

                  {selNode?.kind === 'source' &&
                    selSrc &&
                    (() => {
                      const placed = new Set(ch.sources ?? []);
                      const choices = inputs.filter((i) => i.id === selSrc.id || !placed.has(i.id));
                      const wired = ch.background === selSrc.id;
                      return (
                        <>
                          <Field label={t('Input')}>
                            <Dropdown
                              value={selSrc.id}
                              title={t('Input')}
                              options={choices.map((i) => {
                                const cs = coreSourceOf(i);
                                return { value: i.id, label: i.name, note: cs ? coreKindLabel(cs.kind) : undefined, icon: cs?.logo ? <SourceLogo src={cs} /> : undefined };
                              })}
                              onChange={(next) => {
                                editCh((c) => {
                                  c.sources = (c.sources ?? []).map((x) => (x === selSrc.id ? next : x));
                                  if (c.background === selSrc.id) c.background = next;
                                });
                                setSel(`src:${next}`);
                              }}
                            />
                          </Field>
                          <Field label={t('Program')}>
                            <Dropdown
                              value={wired ? 'under' : ''}
                              title={t('Program')}
                              options={[
                                { value: 'under', label: t('Under the graphics') },
                                { value: '', label: t('Not connected') },
                              ]}
                              onChange={(v) => editCh((c) => void (v ? (c.background = selSrc.id) : delete c.background))}
                            />
                          </Field>
                          {(() => {
                            const c = srcCheck(selSrc.id);
                            if (!c.f) return null;
                            const f = c.f;
                            const chFps = ch.frameRate.num / Math.max(1, ch.frameRate.den);
                            const rate = (fps: number, fields: boolean) => (fields ? tn(Math.round(fps * 100) / 100, '{n} field/s', '{n} fields/s') : tn(Math.round(fps * 100) / 100, '{n} frame/s', '{n} frames/s'));
                            const rows: [string, string, string, boolean][] = [
                              [t('Size'), `${f.w}×${f.h}`, `${ch.width}×${ch.height}`, f.w === ch.width && f.h === ch.height],
                              [t('Rate'), rate(f.fps, f.interlaced), rate(chFps, !!ch.interlaced), Math.abs(f.fps - chFps) < 0.05],
                              [t('Scan'), f.interlaced ? t('interlaced') : t('progressive'), ch.interlaced ? t('interlaced') : t('progressive'), f.interlaced === !!ch.interlaced],
                            ];
                            return (
                              <div className="oc-src-check">
                                {rows.map(([k, a, b, same]) => (
                                  <div key={k} className={same ? '' : 'bad'}>
                                    <span>{k}</span>
                                    <span>{same ? a : `${a} ≠ ${b}`}</span>
                                  </div>
                                ))}
                                <div>
                                  <span>{t('Processing')}</span>
                                  <span>{c.state === 'same' ? t('Direct') : c.state === 'convert' ? t('Live conversion') : t('To choose')}</span>
                                </div>
                                <div>
                                  <span>{t('Added delay')}</span>
                                  <span>{tn(selSrc.buffer ?? 2, '{n} frame', '{n} frames')}</span>
                                </div>
                                {wired && sourceChoices(selSrc.id, c, true)}
                              </div>
                            );
                          })()}
                          <a className="btn small oc-hw-edit" href={coreSettingsUrl('acces')} target="_top">
                            <Pencil size={13} /> {t('Sources in Strata Core')}
                          </a>
                        </>
                      );
                    })()}

                  {!selNode && (
                    <>
                      {chFields}
                      {cfg.channels.length > 1 && (
                        <button className="btn small danger oc-remove-ch" onClick={() => void removeChannel(ch.id)}>
                          <Trash2 size={13} /> {t('Remove the channel')}
                        </button>
                      )}
                    </>
                  )}

                  {selNode?.kind === 'program' && (
                    <>
                      {chFields}
                      {liveCh && (
                        <Field label={t('Project on air')}>
                          <Dropdown
                            value={liveCh.projectId ?? ''}
                            title={t('Project on air')}
                            options={[{ value: '', label: t('— no project —') }, ...projects.map((p) => ({ value: p.id, label: p.name }))]}
                            onChange={async (v) => {
                              const onAir = Object.keys(liveState[ch.id]?.state.layers ?? {}).length;
                              if (onAir && !(await confirmDialog({ title: t('Load another project?'), message: tn(onAir, 'The {n} graphic on air on {channel} is cleared.', 'The {n} graphics on air on {channel} are cleared.', { channel: ch.name }), confirm: t('Load'), danger: true }))) return;
                              await loadOnChannel(ch.id, v || null);
                            }}
                          />
                        </Field>
                      )}
                      <Field label={t('Render ahead')}>
                        <Dropdown
                          value={String(ch.renderAhead ?? 2)}
                          title={t('Render ahead')}
                          options={RENDER_AHEAD.map((n) => ({ value: String(n), label: tn(n, '{n} frame', '{n} frames'), note: `${Math.round((n * 1000 * ch.frameRate.den) / ch.frameRate.num)} ms` }))}
                          onChange={(v) => editCh((c) => void (c.renderAhead = Number(v)))}
                        />
                      </Field>
                    </>
                  )}

                  {selPic && (
                    <>
                      {selPic.id !== 'main' && (
                        <>
                          <Field label={t('Name')}>
                            <input value={selPic.name} onChange={(e) => editCh((c) => void (c.renditions!.find((r) => r.id === selPic.id)!.name = e.target.value))} />
                          </Field>
                          <Field label={t('Size')}>
                            <Dropdown
                              value={String(PICTURE_PRESETS.findIndex((p) => p.width === selPic.width && p.height === selPic.height))}
                              title={t('Size')}
                              options={[{ value: '-1', label: t('Custom') }, ...PICTURE_PRESETS.map((p, i) => ({ value: String(i), label: p.name, note: `${p.width}×${p.height}` }))]}
                              onChange={(v) =>
                                editCh((c) => {
                                  const p = PICTURE_PRESETS[Number(v)];
                                  const r = c.renditions!.find((x) => x.id === selPic.id)!;
                                  if (p) Object.assign(r, { width: p.width, height: p.height });
                                })
                              }
                            />
                          </Field>
                          <div className="oc-pair vs-pair">
                            <Group label={t('Width')}>
                              <NumberField value={selPic.width} min={16} max={7680} onChange={(v) => editCh((c) => void (c.renditions!.find((x) => x.id === selPic.id)!.width = Math.round(v)))} />
                            </Group>
                            <Group label={t('Height')}>
                              <NumberField value={selPic.height} min={16} max={7680} onChange={(v) => editCh((c) => void (c.renditions!.find((x) => x.id === selPic.id)!.height = Math.round(v)))} />
                            </Group>
                          </div>
                        </>
                      )}
                      <div className="set-field">
                        <span className="set-label">{t('Still picture without project')}</span>
                        <div className="easing-picks">
                          {SLATES.map((sl) => {
                            const on = slateStyleOf(selPic) === sl.id;
                            const [tw, th] = thumbSize(selPic);
                            return (
                              <button
                                key={sl.id}
                                type="button"
                                className={on ? 'on' : ''}
                                title={sl.label()}
                                aria-pressed={on}
                                onClick={() => {
                                  setSlateStyle(selPic.id, sl.id);
                                  // No picture yet: choose one.
                                  if (sl.id === 'custom' && !selPic.slate) setSlatePick(selPic.id);
                                }}
                              >
                                {sl.id !== 'custom' || selPic.slate ? (
                                  <img src={slateThumb(sl.id, ch, selPic, tw)} width={tw} height={th} alt="" />
                                ) : (
                                  <svg width={tw} height={th} aria-hidden="true">
                                    <ImageOff x={(tw - 18) / 2} y={(th - 18) / 2} size={18} />
                                  </svg>
                                )}
                                <span>{sl.label()}</span>
                              </button>
                            );
                          })}
                        </div>
                        {slateStyleOf(selPic) === 'custom' && (
                          <div className="oc-slate">
                            <div className="oc-slate-info">
                              <span className="oc-slate-name" title={selPic.slate || undefined}>
                                {selPic.slate ? selPic.slate.split('/').pop() : <span className="muted">{t('None: black')}</span>}
                              </span>
                              <span className="row">
                                <button type="button" className="btn small" onClick={() => setSlatePick(selPic.id)}>
                                  {selPic.slate ? t('Change…') : t('Choose…')}
                                </button>
                                {selPic.slate && (
                                  <button type="button" className="btn small ghost" onClick={() => setSlate(selPic.id, '')}>
                                    {t('Clear')}
                                  </button>
                                )}
                              </span>
                            </div>
                          </div>
                        )}
                      </div>
                    </>
                  )}

                  {selDest?.kind === 'html5' &&
                    (() => {
                      const o = selDest.value as Html5Output;
                      const url = outputUrl(o.path ?? '');
                      const err = pathError(cfg, ch, o);
                      return (
                        <>
                          <Field label={t('Name')}>
                            <input value={o.name} onChange={(e) => editDest<Html5Output>((d) => void (d.name = e.target.value))} />
                          </Field>
                          <Field label={t('Address')}>
                            <div className="oc-path">
                              <span>{location.host}/output/</span>
                              <input value={o.path ?? ''} aria-invalid={!!err} spellCheck={false} onChange={(e) => editDest<Html5Output>((d) => void (d.path = e.target.value.replace(/\s+/g, '-')))} />
                            </div>
                            {err && <span className="set-error">{err}</span>}
                          </Field>
                          <Field label={t('Background')}>
                            <Dropdown
                              value={o.background}
                              title={t('Background')}
                              options={[...(BACKGROUNDS.some((b) => b.value === o.background) ? [] : [{ value: o.background, label: o.background }]), ...BACKGROUNDS.map((b) => ({ value: b.value, label: t(b.label) }))]}
                              onChange={(v) => editDest<Html5Output>((d) => void (d.background = v))}
                            />
                          </Field>
                          <div className="set-field">
                            <span className="set-label">{t('Web link')}</span>
                            <div className="oc-link">
                              <code>{url}</code>
                              <button className="icon-btn" title={t('Copy')} onClick={() => void copy(url)}>
                                {copied === url ? <Check size={14} /> : <Copy size={14} />}
                              </button>
                              <a className="icon-btn" title={t('Open')} href={url} target="_blank" rel="noreferrer">
                                <ExternalLink size={14} />
                              </a>
                            </div>
                          </div>
                        </>
                      );
                    })()}

                  {selDest?.kind === 'core' &&
                    (() => {
                      const o = selDest.value as CoreOutput;
                      const cd = coreDestOf(o);
                      return (
                        <>
                          <Field label={t('Destination')}>
                            <Dropdown value={o.destination} title={t('Destination')} options={coreOptions(coreDests.list ?? [], usedCore(o.id), o)} onChange={(v) => editDest<CoreOutput>((d) => void Object.assign(d, { destination: v, name: coreDests.list?.find((x) => x.id === v)?.name ?? d.name }))} />
                            {coreDests.error && <span className="set-error">{t('Strata Core unreachable')}</span>}
                          </Field>
                          {cd?.alpha === true && (
                            <div className="set-field">
                              <span className="ux3-row">
                                <OnSwitch on={o.key !== false} onChange={(v) => editDest<CoreOutput>((d) => void (d.key = v))} label={tc('sdi', 'Key')} />
                              </span>
                            </div>
                          )}
                        </>
                      );
                    })()}

                  {selDest && (selDest.kind !== 'html5' || !selDest.picture) && (
                    <div className={`oc-state ${destStatus(selDest).tone}`}>
                      <span className={`oc-dot ${destStatus(selDest).tone}`} />
                      {destStatus(selDest).text}
                    </div>
                  )}
                  {selDest && isOn(selDest) && selDest.picture && status[ch.id]?.[selDest.value.id]?.detail && status[ch.id][selDest.value.id].detail !== destStatus(selDest).text && (
                    <details className="oc-detail">
                      <summary>{t('Details')}</summary>
                      <code>{status[ch.id][selDest.value.id].detail}</code>
                    </details>
                  )}
                </aside>
              </div>
              <nav className="oc-tabs" aria-label={t('Channels')}>
                {cfg.channels.map((c) =>
                  renaming === c.id ? (
                    <input key={c.id} className="oc-tab-name" autoFocus defaultValue={c.name} onFocus={(e) => e.currentTarget.select()} onBlur={(e) => renameChannel(c.id, e.currentTarget.value)} onKeyDown={(e) => (e.key === 'Enter' ? e.currentTarget.blur() : e.key === 'Escape' && (e.preventDefault(), setRenaming(null)))} />
                  ) : (
                    <button
                      key={c.id}
                      className={c.id === ch.id ? 'on' : ''}
                      onClick={() => c.id !== ch.id && openChannel(c.id)}
                      onDoubleClick={() => setRenaming(c.id)}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        setTabMenu({ id: c.id, x: e.clientX, y: e.clientY });
                      }}
                    >
                      <span className={`oc-dot ${warns(c) ? 'warn' : 'ok'}`} />
                      {c.name}
                    </button>
                  ),
                )}
                <button className="oc-tab-add" title={t('Add a channel')} onClick={addChannel}>
                  <Plus size={15} />
                </button>
                <span className="oc-tabs-info">
                  {formatLabel(ch)} · {projectName(liveCh?.projectId) ? t('plays “{name}”', { name: projectName(liveCh?.projectId)! }) : t('no project loaded')} · {tn(allDests.length, '{n} destination', '{n} destinations')}
                </span>
              </nav>
              {tabMenu &&
                createPortal(
                  <div className="menu oc-add-menu oc-add-root" ref={keepInWindow} style={{ left: tabMenu.x, top: tabMenu.y }} onPointerDown={(e) => e.stopPropagation()} onContextMenu={(e) => e.preventDefault()}>
                    <button onClick={() => (setTabMenu(null), setRenaming(tabMenu.id))}>
                      <Pencil size={14} /> {t('Rename')}
                    </button>
                    <button onClick={() => (setTabMenu(null), duplicateChannel(tabMenu.id))}>
                      <Copy size={14} /> {t('Duplicate')}
                    </button>
                    {cfg.channels.length > 1 && (
                      <button className="danger" onClick={() => (setTabMenu(null), void removeChannel(tabMenu.id))}>
                        <Trash2 size={14} /> {t('Remove')}
                      </button>
                    )}
                  </div>,
                  document.body,
                )}
            </main>
          )
      )}

      {coreModal && <CoreDestModal dests={coreDests} used={usedCore()} onClose={() => setCoreModal(null)} onSave={saveCore} />}

      {slatePick !== null && ch && (
        <AssetLibrary
          kind="image"
          title={t('Still picture without project')}
          value={pics.find((p) => p.id === slatePick)?.slate ?? ''}
          onClose={() => setSlatePick(null)}
          onChoose={(src) => {
            setSlate(slatePick, src);
            setSlatePick(null);
          }}
        />
      )}

      <div className={`save-bar ${dirty ? 'show' : ''}`}>
        <span>{outputsDirty ? t('Unapplied output changes. Applying restarts the outputs of every channel.') : t('Unapplied input changes. Applying restarts only the inputs that changed.')}</span>
        <div className="spacer" />
        <button className="btn" onClick={() => setCfg(structuredClone(info.config))}>
          {t('Discard')}
        </button>
        <button className="btn primary" disabled={saving} onClick={apply}>
          <Save size={14} /> {saving ? t('Applying…') : t('Apply')}
        </button>
      </div>
    </div>
  );
}

/** "16:9", "9:16"; "1.85:1" for the others. */
function ratioOf(w: number, h: number): string {
  const gcd = (a: number, b: number): number => (b ? gcd(b, a % b) : a);
  const g = gcd(w, h) || 1;
  const [a, b] = [w / g, h / g];
  return a <= 32 && b <= 32 ? `${a}:${b}` : `${(w / h).toFixed(2)}:1`;
}


/** The destinations of the Core as options, by kind; those another output sends to are taken. */
function coreOptions(list: CoreDestination[], used: Set<string>, current?: CoreOutput) {
  const known = !current || list.some((d) => d.id === current.destination);
  return [
    ...(!current ? [{ value: '', label: t('— choose —') }] : []),
    ...(!known && current ? [{ value: current.destination, label: current.name || current.destination, note: t('Not in the Core') }] : []),
    ...list.map((d) => ({ value: d.id, label: d.name, group: coreKindLabel(d.kind), note: used.has(d.id) ? t('in use') : d.url || undefined, disabled: used.has(d.id) && d.id !== current?.destination })),
  ];
}

/** A new destination of the Core: which one, its key, on or off. */
function CoreDestModal({ dests, used, onClose, onSave }: { dests: CoreList<CoreDestination>; used: Set<string>; onClose: () => void; onSave: (v: Omit<CoreOutput, 'id'>) => void }) {
  const [destination, setDestination] = useState('');
  const [key, setKey] = useState(true);
  const [enabled, setEnabled] = useState(true);
  const d = dests.list?.find((x) => x.id === destination);
  useEffect(() => {
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && (e.preventDefault(), onClose());
    window.addEventListener('keydown', esc);
    return () => window.removeEventListener('keydown', esc);
  }, [onClose]);
  return createPortal(
    <div className="modal-back" onPointerDown={onClose}>
      <div className="modal wide oc-core-modal" role="dialog" aria-label={t('Core destination')} onPointerDown={(e) => e.stopPropagation()}>
        <header>
          <h2>{t('Core destination')}</h2>
          <button type="button" className="icon-btn ghost" title={t('Refresh')} onClick={dests.reload}>
            <RefreshCw size={14} />
          </button>
        </header>
        {dests.error && (
          <div className="oc-state warn">
            <span className="oc-dot warn" />
            <span className="grow" title={dests.error}>
              {t('Strata Core unreachable')}
            </span>
          </div>
        )}
        <Field label={t('Destination')}>
          <Dropdown value={destination} title={t('Destination')} options={coreOptions(dests.list ?? [], used)} onChange={setDestination} />
        </Field>
        {d?.alpha === true && (
          <div className="set-field">
            <OnSwitch on={key} onChange={setKey} label={tc('sdi', 'Key')} />
          </div>
        )}
        <div className="set-field">
          <OnSwitch on={enabled} onChange={setEnabled} label={t('Enabled')} />
        </div>
        <footer>
          <button type="button" className="btn" onClick={onClose}>
            {t('Cancel')}
          </button>
          <button type="button" className="btn primary" disabled={!d} onClick={() => d && onSave({ destination: d.id, name: d.name, key: d.alpha === true ? key : false, enabled })}>
            {t('Add')}
          </button>
        </footer>
      </div>
    </div>,
    document.body,
  );
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <label className="set-field">
      <span className="set-label">{label}</span>
      {children}
    </label>
  );
}

/** A field holding buttons (a `<label>` would click the first one). */
function Group({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="set-field">
      <span className="set-label">{label}</span>
      {children}
    </div>
  );
}
