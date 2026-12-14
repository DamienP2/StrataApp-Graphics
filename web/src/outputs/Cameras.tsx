import { AlertTriangle, Box, Brush, Eraser, Eye, EyeOff, Home, Minus, Move3d, Plus, ScanLine, Square, Trash2, User, VideoOff, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { api, useApp } from '../store';
import type { Project } from '../engine/types';
import { t, tc, tn } from '../i18n';
import { Dropdown, type DropOption } from '../ui/Dropdown';
import { confirmDialog } from '../ui/dialogs';
import { NumberField } from '../ui/fields';
import { anchorFrom, floorPoint, follow, useCameras } from '../engine/tracking';
import { readMjpeg, useLiveFrame } from '../engine/liveInputs';
import { num } from '../perf/format';
import { CUT_DEFAULTS, SECRET, TRACK_PORTS, VISCA_DEFAULTS, ZOOM_DEFAULTS, type CamAlert, type Cut, type FoundTracker, type HeadState, type InputConfig, type InputInfo, type PlateCover, type ServerConfig, type Stroke, type Sweep, type TrackProtocol, type ViscaCfg, type ZoomCal } from './types';
import { OnSwitch } from './OnSwitch';
import { inputState, useInputStatus } from './Inputs';
import { coreKindLabel, useCoreSources } from './core';
import { parseRoute } from '../router';
import { Field } from '../settings/ui';
import './cameras.css';

/*
 * Cameras: the tracked cameras in the list on the left (the whole height),
 * the chosen one's picture in the middle, its properties on the right, and
 * under both the tabs Image · Tracking · Mask. Image: its picture, its type,
 * its head driven over VISCA (a joystick held, the zoom, home). Tracking: what
 * sends where it looks (a system heard on the network), and what comes now.
 * Mask: how its people are cut out (the camera's, for every project), what
 * passes in front of the graphics (painted on its picture), its empty set.
 * Saved with the rest of the settings (the save bar); what is painted or
 * chosen in Mask is tried at once (the saved one back when the camera is
 * left). What changes the antenne is confirmed while a graphic of the
 * camera is on air. Which camera a project follows is the project's
 * (Designer › All templates › Tracking).
 */

type Edit = (fn: (x: InputConfig) => void) => void;
type Tab = 'image' | 'tracking' | 'mask';
type View = 'image' | 'cut' | 'result' | 'plate';
type Tone = 'ok' | 'warn' | 'idle';

/** Done once confirmed while `channels` (of the camera) have graphics on air. */
async function guarded(channels: string[] | undefined, fn: () => void) {
  if (channels?.length && !(await confirmDialog({ title: t('Graphics on air. Change anyway?'), confirm: t('Change') }))) return;
  fn();
}

/** What goes wrong, as shown (the delay too short: with what it needs). */
const ALERTS: Record<Exclude<CamAlert, 'delay'>, () => string> = {
  tracking: () => t('Tracking lost'),
  picture: () => t('Picture lost'),
  cut: () => t('Cut out fallback'),
};

/** The settings, the defaults where missing (and nothing of older ones). */
const cutOf = (i: InputConfig): Cut => Object.fromEntries(Object.entries(CUT_DEFAULTS).map(([k, v]) => [k, i.cut?.[k as keyof Cut] ?? v])) as unknown as Cut;
const same = (a: Cut, b: Cut) => JSON.stringify(a) === JSON.stringify(b);
const protocolOf = (i: InputConfig): TrackProtocol => i.protocol ?? 'opentrackio';
const portOf = (i: InputConfig) => i.port || TRACK_PORTS[protocolOf(i)];
const PROTOCOLS: Record<TrackProtocol, string> = { opentrackio: 'OpenTrackIO', freed: 'FreeD' };
/** The head driven over VISCA over IP, the defaults where missing. */
const viscaOf = (i?: InputConfig): ViscaCfg => ({ ...VISCA_DEFAULTS, ...i?.visca });
/** Written without what is as by default. */
const setVisca = (x: InputConfig, next: ViscaCfg) => {
  const v: Partial<ViscaCfg> = { ...next };
  if (!v.user) delete v.user;
  if (!v.password) delete v.password;
  if (JSON.stringify(v) === JSON.stringify(VISCA_DEFAULTS)) delete x.visca;
  else x.visca = v;
};
/** The camera's types: the Sony heads driven over VISCA, the others. */
const MODELS: { value: ViscaCfg['model']; label: () => string; head: boolean }[] = [
  { value: 'am7', label: () => 'Sony BRC-AM7', head: true },
  { value: 'fr7', label: () => 'Sony ILME-FR7', head: true },
  { value: 'auto', label: () => t('Sony PTZ (detected)'), head: true },
  { value: 'other', label: () => t('On a head or a crane'), head: false },
  { value: 'fixed', label: () => t('Fixed'), head: false },
];
const isHead = (m: ViscaCfg['model']) => MODELS.find((x) => x.value === m)?.head ?? false;
/** Where the head is driven (as saved): the same as now, or not driven yet. */
const target = (i?: InputConfig) => {
  const v = viscaOf(i);
  return v.on && isHead(v.model) ? [v.address || i?.from || '', v.port, v.model, v.http ?? 80, v.user ?? '', v.password ?? ''].join('\u0000') : '';
};

/** The tracking systems heard on the network (asked again every 2 s). */
function useFound(): FoundTracker[] | null {
  const [found, setFound] = useState<FoundTracker[] | null>(null);
  useEffect(() => {
    let alive = true;
    const ask = () =>
      api<FoundTracker[]>('GET', '/api/tracking/discover')
        .then((f) => alive && setFound(f))
        .catch(() => alive && setFound((f) => f ?? []));
    ask();
    const h = setInterval(() => document.hidden || ask(), 2000);
    return () => {
      alive = false;
      clearInterval(h);
    };
  }, []);
  return found;
}

/** The camera that listens to a system heard. */
const listens = (i: InputConfig, f: FoundTracker) => protocolOf(i) === f.protocol && portOf(i) === f.port && (i.source ?? 1) === f.source && (!i.from || i.from === f.address);

/** A camera in the list: off, failing, sending, waiting. */
function toneOf(i: InputConfig, info: InputInfo | undefined, picture: Tone): Tone | 'off' {
  if (i.enabled === false) return 'off';
  if (picture === 'warn' || info?.alerts?.length) return 'warn';
  return info?.live ? 'ok' : 'warn';
}

export function CamerasMode({ cfg, saved, edit }: { cfg: ServerConfig; saved: ServerConfig; edit: (fn: (c: ServerConfig) => void) => void }) {
  const cams = (cfg.inputs ?? []).filter((i) => i.kind === 'tracking');
  // Opened on a camera (/cameras/<id>, an alert of the Operator): that one.
  const [sel, setSel] = useState<string | null>(() => {
    const r = parseRoute();
    return r.page === 'cameras' ? (r.camera ?? null) : null;
  });
  const status = useInputStatus();
  const found = useFound();
  const current = cams.find((i) => i.id === sel) ?? cams[0];
  const editInput = (id: string, fn: (i: InputConfig) => void) =>
    edit((c) => {
      const i = (c.inputs ?? []).find((x) => x.id === id);
      if (i) fn(i);
    });
  const pictureTone = (i: InputConfig): Tone => {
    const pic = (cfg.inputs ?? []).find((x) => x.id === i.image);
    return !i.image ? 'idle' : pic && inputState(pic, saved, status).live ? 'ok' : 'warn';
  };

  const add = () => {
    const ids = new Set((cfg.inputs ?? []).map((i) => i.id));
    let n = 1;
    while (ids.has(`input-${n}`)) n++;
    const id = `input-${n}`;
    const name = t('Camera {n}', { n: cams.length + 1 });
    // OpenTrackIO: the multicast group of source 1, on its port (a system heard is one click).
    edit((c) => void (c.inputs ??= []).push({ id, name, kind: 'tracking', url: '', port: TRACK_PORTS.opentrackio, multicast: true, source: 1, delay: 0, coreSource: '', width: 1920, height: 1080, fps: 25, buffer: 2 }));
    setSel(id);
  };
  const remove = async (id: string) => {
    const info = status.find((x) => x.id === id);
    // Projects still follow it (they would follow a missing camera): said.
    const used = info?.usedBy ?? [];
    if (used.length && !(await confirmDialog({ title: tn(used.length, 'A project follows this camera. Remove it?', '{n} projects follow this camera. Remove it?'), message: used.join(', '), confirm: t('Remove'), danger: true }))) return;
    await guarded(info?.onAir, () => {
      const at = cams.findIndex((c) => c.id === id);
      edit((c) => void (c.inputs = (c.inputs ?? []).filter((i) => i.id !== id)));
      setSel(cams[at + 1]?.id ?? cams[at - 1]?.id ?? null);
    });
  };

  return (
    <div className="cam-page">
      <aside className="cam-list" aria-label={t('Cameras')}>
        <div className="lib-nav-section cam-list-head">
          <span>{t('Cameras')}</span>
          <button type="button" className="icon-btn ghost" title={t('Add a camera')} aria-label={t('Add a camera')} onClick={add}>
            <Plus size={15} />
          </button>
        </div>
        {cams.map((i) => {
          const info = status.find((x) => x.id === i.id);
          const tone = toneOf(i, info, pictureTone(i));
          const hz = info?.live && info.fps ? Math.round(info.fps) : null;
          return (
            <button key={i.id} type="button" className={`cam-item ${i.id === current?.id ? 'on' : ''} ${i.enabled === false ? 'off' : ''}`} onClick={() => setSel(i.id)}>
              <Thumb input={i.image} />
              <span className="cam-item-meta">
                <b>{i.name || i.id}</b>
                <small>
                  <span className={`oc-dot ${tone === 'off' ? '' : tone}`} />
                  {i.enabled === false ? tc('output', 'Off') : hz ? `${PROTOCOLS[protocolOf(i)]} · ${hz} Hz` : t('No tracking')}
                </small>
              </span>
            </button>
          );
        })}
      </aside>
      {current ? (
        <Camera
          key={current.id}
          input={current}
          info={status.find((x) => x.id === current.id)}
          pictureTone={pictureTone(current)}
          picture={status.find((x) => x.id === current.image)}
          savedInput={(saved.inputs ?? []).find((x) => x.id === current.id)}
          edit={(fn) => editInput(current.id, fn)}
          remove={() => void remove(current.id)}
          pictures={(cfg.inputs ?? []).filter((x) => x.kind === 'core')}
          found={found}
          others={cams.filter((c) => c.id !== current.id)}
          channels={cfg.channels}
        />
      ) : (
        <main className="cam-main cam-empty">
          <button className="btn" onClick={add}>
            <Plus size={14} /> {t('Camera')}
          </button>
        </main>
      )}
    </div>
  );
}

/** A camera's picture in the list, as it comes (once a second or so). */
function Thumb({ input }: { input?: string }) {
  const { url } = useLiveFrame(input ?? '', 'tile');
  return <span className="cam-thumb">{url ? <img src={url} alt="" draggable={false} /> : <VideoOff size={14} />}</span>;
}

/** The brush or the eraser, and its width (a fraction of the picture's). */
interface Tool {
  erase: boolean;
  size: number;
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

/** A setting on a slider, its number beside it (both the same value, whole, within its bounds). */
function Slider({ label, value, min, max, suffix, onChange }: { label: string; value: number; min: number; max: number; suffix: string; onChange: (v: number) => void }) {
  const set = (v: number) => {
    const x = Math.max(min, Math.min(max, Math.round(v)));
    if (Number.isFinite(x) && x !== value) onChange(x);
  };
  return (
    <div className="set-field cam-slider">
      <span className="set-label">{label}</span>
      <div className="cam-slider-row">
        <input type="range" min={min} max={max} step={1} value={value} aria-label={label} onChange={(e) => set(Number(e.target.value))} />
        <NumberField value={value} min={min} max={max} suffix={suffix} onChange={set} />
      </div>
    </div>
  );
}

/** Buttons side by side, one on. */
function Choice<V extends string>({ value, options, onChange }: { value: V; options: [V, string][]; onChange: (v: V) => void }) {
  return (
    <div className="segmented cam-wide">
      {options.map(([v, label]) => (
        <button key={v} type="button" className={value === v ? 'on' : ''} onClick={() => v !== value && onChange(v)}>
          {label}
        </button>
      ))}
    </div>
  );
}

/** Frames the samples can be held, to meet the video. */
const DELAYS = [0, 1, 2, 3, 4, 5, 6, 8, 10];
/** Frames the mixer can delay the camera by. */
const MIXER = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12];
/** Sensor widths a camera can film with (mm). */
const SENSORS = [
  { mm: 35.6, label: () => t('Full frame') },
  { mm: 24.9, label: () => 'Super 35' },
  { mm: 13.2, label: () => '1.0"' },
];

function Camera({
  input: i,
  info,
  pictureTone,
  picture,
  savedInput,
  edit,
  remove,
  pictures,
  found,
  others,
  channels,
}: {
  input: InputConfig;
  info?: InputInfo;
  pictureTone: Tone;
  /** How its picture comes. */
  picture?: InputInfo;
  savedInput?: InputConfig;
  edit: Edit;
  remove: () => void;
  pictures: InputConfig[];
  found: FoundTracker[] | null;
  others: InputConfig[];
  channels: ServerConfig['channels'];
}) {
  const [tab, setTab] = useState<Tab>('image');
  const [view, setView] = useState<View>('result');
  const [tool, setTool] = useState<Tool>({ erase: false, size: 0.03 });
  // The graphic keyed over the picture: a template of a project, kept by camera (this browser).
  const [keyedBy, setKeyed] = useKeyed(i.id);
  // A change the antenne sees: confirmed while on air.
  const onAir = info?.onAir;
  const guard = (fn: (x: InputConfig) => void) => void guarded(onAir, () => edit(fn));
  const cut = cutOf(i);
  const savedCut = cutOf(savedInput ?? i);
  const chosen = cut.foreground === 'chosen' && cut.method !== 'none';
  const setCut = (patch: Partial<Cut>) =>
    edit((x) => {
      const next = { ...cutOf(x), ...patch };
      // The defaults are not written down.
      if (same(next, CUT_DEFAULTS)) delete x.cut;
      else x.cut = next;
    });

  // Tried at once on the camera (kept once saved); not sent while it is what the camera has.
  const key = JSON.stringify(cut);
  const sent = useRef(same(cut, savedCut) ? key : null);
  useEffect(() => {
    if (!i.image || key === sent.current) return;
    const h = setTimeout(() => {
      sent.current = key;
      void api('PUT', `/api/inputs/${encodeURIComponent(i.id)}/cut`, JSON.parse(key)).catch(() => {});
    }, 120);
    return () => clearTimeout(h);
  }, [i.id, i.image, key]);
  // Left with a cut out tried, not saved: the saved one back on the camera.
  const savedKey = JSON.stringify(savedCut);
  const back = useRef({ id: i.id, image: i.image, savedKey });
  back.current = { id: i.id, image: i.image, savedKey };
  useEffect(
    () => () => {
      const b = back.current;
      if (b.image && sent.current && sent.current !== b.savedKey) void api('PUT', `/api/inputs/${encodeURIComponent(b.id)}/cut`, JSON.parse(b.savedKey)).catch(() => {});
    },
    [],
  );

  // B: the brush, E: the eraser (not while typing).
  useEffect(() => {
    const down = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey || (e.target as HTMLElement | null)?.closest?.('input, textarea, select, [contenteditable]')) return;
      const k = e.key.toLowerCase();
      if (k === 'b' || k === 'e') setTool((x) => ({ ...x, erase: k === 'e' }));
    };
    window.addEventListener('keydown', down);
    return () => window.removeEventListener('keydown', down);
  }, []);

  const hz = info?.live && info.fps ? Math.round(info.fps) : null;
  const need = info?.mixerNeed ?? 0;
  const mixer = i.mixer ?? info?.mixerDelay;
  const short = mixer != null && need > mixer;
  // On air now: the channels whose graphics follow it.
  const airing = (onAir ?? []).map((id) => channels.find((c) => c.id === id)?.name ?? id);
  const alerts = [...(info?.alerts ?? []).filter((a): a is Exclude<CamAlert, 'delay'> => a !== 'delay').map((a) => ALERTS[a]()), ...(short ? [t('Delay {set} < {need}', { set: mixer, need })] : [])];
  const views: [View, string][] = [
    ['image', tc('trkview', 'Picture')],
    ['cut', tc('mask', 'Mask')],
    ['result', t('Keyed')],
    ...(cut.method === 'plate' ? ([['plate', tc('trkview', 'Empty set')]] as [View, string][]) : []),
  ];
  const shown = views.some(([v]) => v === view) ? view : 'result';
  const picName = pictures.find((p) => p.id === i.image)?.name;
  const tracker = found?.find((f) => listens(i, f));
  const METHODS: Record<Cut['method'], string> = { none: tc('cut', 'None'), auto: t('Auto'), fine: tc('cut', 'AI'), plate: tc('cut', 'Plate') };
  const TABS: [Tab, string][] = [
    ['image', tc('trkview', 'Picture')],
    ['tracking', tc('camera', 'Tracking')],
    ['mask', tc('mask', 'Mask')],
  ];

  return (
    <main className="cam-main">
      <div className="oc-body">
        <div className="cam-stage">
          <div className={`cam-frame tk-screen ${tab === 'mask' && chosen ? 'tk-paint' : ''}`}>
            {!i.image ? (
              <span className="tk-none">
                <VideoOff size={22} />
              </span>
            ) : tab === 'mask' && shown !== 'image' ? (
              <PeopleImage id={i.id} view={shown} keyed={shown === 'result' ? keyedBy : null} />
            ) : (
              <LivePicture input={i.image} />
            )}
            {tab === 'tracking' && i.image && <FloorGrid id={i.id} />}
            {tab === 'mask' && chosen && i.image && <Paint id={i.id} strokes={cut.strokes} shown={shown !== 'image'} tool={tool} add={(st) => setCut({ strokes: [...cut.strokes, st] })} />}
            <div className="cam-badges">
              {i.enabled === false ? (
                <span className="cam-badge">{tc('output', 'Off')}</span>
              ) : (
                <>
                  {picture?.live && picture.height > 0 && <span className="cam-badge">{`${picture.height}p${picture.fps ? Math.round(picture.fps) : ''}`}</span>}
                  {alerts.map((a) => (
                    <span key={a} className="cam-badge warn">
                      <AlertTriangle size={11} />
                      {a}
                    </span>
                  ))}
                  {airing.length > 0 && <span className="cam-badge">{`${t('On air')} · ${airing.join(', ')}`}</span>}
                  {tab === 'tracking' && <Movement id={i.id} hz={hz} />}
                </>
              )}
            </div>
            {tab === 'mask' && i.image && (
              <div className="cam-views">
                {shown === 'result' && <KeyedPicker value={keyedBy} onChange={setKeyed} />}
                <div className="segmented">
                  {views.map(([v, label]) => (
                    <button key={v} type="button" className={shown === v ? 'on' : ''} onClick={() => setView(v)}>
                      {label}
                    </button>
                  ))}
                </div>
              </div>
            )}
            {tab === 'mask' && chosen && i.image && (
              <div className="segmented cam-tools">
                <button type="button" className={!tool.erase ? 'on' : ''} title={`${t('Brush')} (B)`} aria-label={t('Brush')} onClick={() => setTool({ ...tool, erase: false })}>
                  <Brush size={14} />
                </button>
                <button type="button" className={tool.erase ? 'on' : ''} title={`${t('Eraser')} (E)`} aria-label={t('Eraser')} onClick={() => setTool({ ...tool, erase: true })}>
                  <Eraser size={14} />
                </button>
              </div>
            )}
          </div>
        </div>
        <aside className="oc-inspector cam-inspector">
          <div className="oc-ins-head" style={{ ['--k' as string]: 'var(--accent-2)' }}>
            <span className="oc-swatch" />
            <div className="grow">
              <small>{TABS.find(([v]) => v === tab)![1]}</small>
              <input className="cam-name" value={i.name} spellCheck={false} aria-label={t('Name')} onChange={(e) => edit((x) => void (x.name = e.target.value))} />
            </div>
            <OnSwitch on={i.enabled !== false} onChange={(v) => guard((x) => void (v ? delete x.enabled : (x.enabled = false)))} />
            <button type="button" className="icon-btn ghost" title={t('Remove the camera')} aria-label={t('Remove the camera')} onClick={remove}>
              <Trash2 size={15} />
            </button>
          </div>
          {tab === 'image' && <ImageTab input={i} saved={savedInput} edit={edit} guard={guard} pictures={pictures} mixer={mixer} need={need} short={short} />}
          {tab === 'tracking' && <TrackingTab input={i} info={info} edit={edit} guard={guard} found={found} others={others} />}
          {tab === 'mask' && <MaskTab input={i} saved={savedInput} edit={edit} cut={cut} setCut={setCut} guardCut={(p) => void guarded(onAir, () => setCut(p))} info={info} tool={tool} setTool={setTool} />}
        </aside>
      </div>
      <nav className="oc-tabs" aria-label={t('Camera settings')}>
        {TABS.map(([v, label]) => {
          const warn = v === 'image' ? pictureTone === 'warn' || short : v === 'tracking' ? !!info?.alerts?.includes('tracking') : !!info?.alerts?.includes('cut');
          return (
            <button key={v} type="button" className={tab === v ? 'on' : ''} onClick={() => setTab(v)}>
              {warn && i.enabled !== false && <span className="oc-dot warn" />}
              {label}
            </button>
          );
        })}
        <span className="oc-tabs-info">{[picName ?? tc('picture', 'None'), tracker ? (tracker.name ?? tracker.address) : PROTOCOLS[protocolOf(i)], `${tc('mask', 'Mask')} ${METHODS[cut.method]}`].join(' · ')}</span>
      </nav>
    </main>
  );
}

/** The camera's picture as it comes. */
function LivePicture({ input }: { input: string }) {
  // Every picture, as it comes (as on the Operator's monitors).
  const { url } = useLiveFrame(input, 'stream');
  return url ? <img src={url} alt="" draggable={false} /> : <span className="tk-none" />;
}

/** A template of a project, keyed over the camera's picture. */
interface Keyed {
  project: string;
  template: string;
}

/** The template keyed over camera `id`'s picture, as last chosen for it (in this browser). */
function useKeyed(id: string): [Keyed | null, (k: Keyed | null) => void] {
  const key = `graphics.cameras.keyed.${id}`;
  const [k, setK] = useState<Keyed | null>(() => {
    try {
      return JSON.parse(localStorage.getItem(key) ?? 'null') as Keyed | null;
    } catch {
      return null;
    }
  });
  const set = (next: Keyed | null) => {
    setK(next);
    try {
      if (next) localStorage.setItem(key, JSON.stringify(next));
      else localStorage.removeItem(key);
    } catch {
      /* private mode */
    }
  };
  return [k, set];
}

/** A project, then one of its templates (published or a draft). */
function KeyedPicker({ value, onChange }: { value: Keyed | null; onChange: (k: Keyed | null) => void }) {
  const projects = useApp((s) => s.projects);
  const [project, setProject] = useState<Project | null>(null);
  const pid = value?.project ?? '';
  useEffect(() => {
    if (!pid) return setProject(null);
    let alive = true;
    api<Project>('GET', `/api/projects/${encodeURIComponent(pid)}`)
      .then((p) => alive && setProject(p))
      .catch(() => alive && setProject(null));
    return () => {
      alive = false;
    };
  }, [pid]);
  const templates = project ? [...project.templates, ...(project.drafts ?? []).filter((d) => !project.templates.some((x) => x.id === d.id))] : [];
  return (
    <div className="cam-keyed">
      <Dropdown
        value={pid}
        title={t('Project')}
        placeholder={t('Project')}
        className="cam-keyed-dd"
        options={projects.map((p) => ({ value: p.id, label: p.name }))}
        onChange={(v) => onChange(v ? { project: v, template: '' } : null)}
      />
      <Dropdown
        value={value?.template ?? ''}
        title={t('Template')}
        placeholder={t('Template')}
        className="cam-keyed-dd"
        options={templates.map((x) => ({ value: x.id, label: x.name }))}
        onChange={(v) => value && onChange({ ...value, template: v })}
      />
    </div>
  );
}

/**
 * The camera's mask, or its people with a band or a template keyed over
 * them, as a stream: each picture as it comes (looking keeps them found).
 */
function PeopleImage({ id, view, keyed }: { id: string; view: View; keyed?: Keyed | null }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    const abort = new AbortController();
    let shown: string | null = null;
    // A picture being decoded; the newest waiting (the others dropped).
    let busy = false;
    let next: Blob | null = null;
    const put = (b: Blob) => {
      if (busy) return void (next = b);
      busy = true;
      const u = URL.createObjectURL(b);
      const img = new Image();
      img.onload = img.onerror = () => {
        busy = false;
        if (abort.signal.aborted) return URL.revokeObjectURL(u);
        const old = shown;
        shown = u;
        setUrl(u);
        if (old) setTimeout(() => URL.revokeObjectURL(old), 500);
        const n = next;
        next = null;
        if (n) put(n);
      };
      img.src = u;
    };
    const q = new URLSearchParams({ view, ...(keyed?.project && keyed.template ? { project: keyed.project, template: keyed.template } : {}) });
    void (async () => {
      while (!abort.signal.aborted) {
        try {
          await readMjpeg(`/api/inputs/${encodeURIComponent(id)}/people.mjpeg?${q}`, abort.signal, put);
        } catch {
          if (abort.signal.aborted) break;
        }
        await new Promise((res) => setTimeout(res, 1000));
      }
    })();
    return () => {
      abort.abort();
      if (shown) URL.revokeObjectURL(shown);
    };
  }, [id, view, keyed?.project, keyed?.template]);
  return url ? <img src={url} alt="" draggable={false} /> : <span className="tk-none" />;
}

const deg = (v: number, d = 1) => `${num(v, d)}°`;

/** Where the camera looks, as it sends it. */
function Movement({ id, hz }: { id: string; hz: number | null }) {
  const s = useCameras((x) => x.samples[id]);
  if (!hz || !s) return null;
  return <span className="cam-badge">{`${hz} Hz · Pan ${deg(s.pan)} · Tilt ${deg(s.tilt)} · ${num(s.focal, 0)} mm`}</span>;
}

/** The floor of the set as the camera sees it now (a metre grid), over its picture. */
function FloorGrid({ id }: { id: string }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const cam = useCameras((x) => x.samples[id]);
  useEffect(() => {
    const c = ref.current;
    const g = c?.getContext('2d');
    if (!c || !g) return;
    const w = Math.round(c.clientWidth * devicePixelRatio);
    const h = Math.round(c.clientHeight * devicePixelRatio);
    if (c.width !== w || c.height !== h) [c.width, c.height] = [w, h];
    g.clearRect(0, 0, w, h);
    if (!cam) return;
    const line = (pts: [number, number][]) => {
      g.beginPath();
      let on = false;
      for (const [x, y] of pts) {
        const p = floorPoint(cam, w, h, x - (cam.x ?? 0), y - (cam.y ?? 0));
        if (!p || Math.abs(p[0]) > w * 4 || Math.abs(p[1]) > h * 4) {
          on = false;
          continue;
        }
        if (on) g.lineTo(p[0], p[1]);
        else g.moveTo(p[0], p[1]);
        on = true;
      }
      g.stroke();
    };
    const R = 15;
    const steps = (a: number, b: number, n: number) => Array.from({ length: n + 1 }, (_, k) => a + ((b - a) * k) / n);
    g.lineWidth = Math.max(1, devicePixelRatio);
    g.strokeStyle = 'rgba(120, 220, 255, 0.45)';
    for (let k = -R; k <= R; k++) {
      line(steps(-R, R, 60).map((v) => [k, v]));
      line(steps(-R, R, 60).map((v) => [v, k]));
    }
  }, [cam]);
  return <canvas ref={ref} className="cam-grid" />;
}

/** Image: its picture, its type, its head (VISCA: its account, the joystick, the zoom, home), its delay at the mixer. */
function ImageTab({ input: i, saved, edit, guard, pictures, mixer, need, short }: { input: InputConfig; saved?: InputConfig; edit: Edit; guard: Edit; pictures: InputConfig[]; mixer?: number; need: number; short: boolean }) {
  const sources = useCoreSources();
  const v = viscaOf(i);
  const set = (patch: Partial<ViscaCfg>) => edit((x) => setVisca(x, { ...viscaOf(x), ...patch }));
  const [reveal, setReveal] = useState(false);
  const head = isHead(v.model);
  // Driven once switched on and saved as it is now.
  const driven = !!target(saved) && target(saved) === target(i);
  const options: DropOption<string>[] = [
    { value: '', label: tc('picture', 'None') },
    ...pictures.map((p) => {
      const src = sources.list?.find((s) => s.key === p.coreSource);
      return { value: p.id, label: p.name || p.id, group: src ? coreKindLabel(src.kind) : undefined, note: src && src.label !== p.name ? src.label : undefined };
    }),
    ...(i.image && !pictures.some((p) => p.id === i.image) ? [{ value: i.image, label: t('(missing: {source})', { source: i.image }) }] : []),
  ];
  return (
    <>
      <Field label={t('Source')}>
        <Dropdown value={i.image ?? ''} title={t('Source')} options={options} onChange={(val) => guard((x) => void (val ? (x.image = val) : delete x.image))} />
      </Field>
      <Field label={t('Camera type')}>
        <Dropdown
          value={v.model}
          title={t('Camera type')}
          options={MODELS.map((m) => ({ value: m.value, label: m.label(), group: m.head ? 'PTZ' : tc('camtype', 'Other') }))}
          onChange={(m) => set({ model: m as ViscaCfg['model'], ...(isHead(m as ViscaCfg['model']) ? {} : { on: false }) })}
        />
      </Field>
      <Field label={t('Delay at the mixer')}>
        <div className="cam-row">
          <Dropdown
            value={mixer == null ? '' : String(mixer)}
            title={t('Delay at the mixer')}
            options={[...(mixer == null ? [{ value: '', label: '—' }] : []), ...[...new Set([...MIXER, ...(mixer == null ? [] : [mixer])])].sort((a, b) => a - b).map((d) => ({ value: String(d), label: tn(d, '{n} frame', '{n} frames') }))]}
            onChange={(val) => val !== '' && guard((x) => void (x.mixer = Number(val)))}
          />
          {need > 0 && <span className={`cam-need ${short ? 'warn' : ''}`}>≥ {need}</span>}
        </div>
      </Field>
      {head && (
        <>
          <div className="cam-sep" />
          <div className="cam-row">
            <span className="set-label">{t('VISCA control')}</span>
            <OnSwitch on={v.on} onChange={(on) => set({ on, address: on && !v.address ? (i.from ?? '') : v.address })} />
          </div>
          {v.on && (
            <>
              <div className="cam-two">
                <Field label={t('IP address')}>
                  <input className="mono" value={v.address} placeholder={i.from} spellCheck={false} onChange={(e) => set({ address: e.target.value.trim() })} />
                </Field>
                <Field label={t('Port')}>
                  <NumberField value={v.port} min={1} max={65535} onChange={(p) => set({ port: Math.max(1, Math.min(65535, Math.round(p) || VISCA_DEFAULTS.port)) })} />
                </Field>
              </div>
              <div className="cam-two">
                <Field label={t('Username')}>
                  <input value={v.user ?? ''} autoComplete="off" spellCheck={false} onChange={(e) => set({ user: e.target.value })} />
                </Field>
                <Group label={t('Password')}>
                  <span className="cam-pass">
                    <input
                      type={reveal ? 'text' : 'password'}
                      value={v.password ?? ''}
                      autoComplete="new-password"
                      aria-label={t('Password')}
                      onFocus={(e) => e.target.value === SECRET && set({ password: '' })}
                      onBlur={(e) => !e.target.value && saved?.visca?.password === SECRET && set({ password: SECRET })}
                      onChange={(e) => set({ password: e.target.value })}
                    />
                    <button type="button" className="icon-btn ghost" title={reveal ? t('Hide') : t('Show')} aria-label={reveal ? t('Hide') : t('Show')} onClick={() => setReveal(!reveal)}>
                      {reveal ? <EyeOff size={14} /> : <Eye size={14} />}
                    </button>
                  </span>
                </Group>
              </div>
              <Head id={i.id} driven={driven} on={i.enabled !== false} />
            </>
          )}
        </>
      )}
    </>
  );
}

/** How the head goes, asked twice a second while shown (that keeps it connected). */
function useHead(id: string, on: boolean): HeadState | null {
  const [st, setSt] = useState<HeadState | null>(null);
  useEffect(() => {
    if (!on) return setSt(null);
    let alive = true;
    const ask = () =>
      api<HeadState>('GET', `/api/inputs/${encodeURIComponent(id)}/head`)
        .then((s) => alive && setSt(s))
        .catch(() => alive && setSt(null));
    ask();
    const h = setInterval(() => document.hidden || ask(), 500);
    return () => {
      alive = false;
      clearInterval(h);
    };
  }, [id, on]);
  return st;
}

/**
 * Speeds sent to the head: when they change (at most every 100 ms), again
 * every 300 ms while not still (the server stops it when they stop coming),
 * at once when let go.
 */
function useDrive(id: string) {
  const want = useRef({ pan: 0, tilt: 0, zoom: 0 });
  const last = useRef({ at: 0, key: '' });
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const post = (body: object) => void api('POST', `/api/inputs/${encodeURIComponent(id)}/head`, body).catch(() => {});
  const flush = () => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = null;
    const w = want.current;
    const r = (v: number) => Math.round(v * 20) / 20;
    const key = `${r(w.pan)}:${r(w.tilt)}:${r(w.zoom)}`;
    const still = key === '0:0:0';
    const now = Date.now();
    if (key !== last.current.key || (!still && now - last.current.at >= 300)) {
      last.current = { at: now, key };
      post({ pan: r(w.pan), tilt: r(w.tilt), zoom: r(w.zoom) });
    }
    if (!still) timer.current = setTimeout(flush, 100);
  };
  useEffect(
    () => () => {
      if (timer.current) clearTimeout(timer.current);
      if (last.current.key && last.current.key !== '0:0:0') post({ pan: 0, tilt: 0, zoom: 0 });
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [id],
  );
  return {
    set: (patch: Partial<typeof want.current>) => {
      want.current = { ...want.current, ...patch };
      const still = !want.current.pan && !want.current.tilt && !want.current.zoom;
      if (still || Date.now() - last.current.at >= 100) flush();
      else if (!timer.current) timer.current = setTimeout(flush, 100);
    },
    home: () => post({ home: true }),
  };
}

/** The head: how it goes, the joystick and the zoom held, where it looks, home. */
function Head({ id, driven, on }: { id: string; driven: boolean; on: boolean }) {
  const st = useHead(id, driven && on);
  const drive = useDrive(id);
  const ok = st?.state === 'connected';
  const STATES: Record<HeadState['state'], string> = {
    off: tc('output', 'Off'),
    connecting: t('Connecting…'),
    connected: t('Connected'),
    refused: t('Refused'),
    unreachable: t('Unreachable'),
    silent: t('No answer'),
  };
  const text = !on ? tc('output', 'Off') : !driven ? t('Not applied yet') : !st ? '—' : st.state === 'off' && st.error === 'sweep' ? t('Sweeping…') : [STATES[st.state], ok && st.model, ok && st.via && (st.via === 'http' ? 'HTTP' : 'VISCA')].filter(Boolean).join(' · ');
  const tone = !on || !driven || !st || st.state === 'off' ? '' : ok && !st.error ? 'ok' : 'warn';
  const error = on && driven && st?.error && st.error !== 'sweep' ? headError(st.error) : null;
  return (
    <>
      <div className="cam-state">
        <span className={`oc-dot ${tone}`} />
        {text}
      </div>
      {error && <div className="cam-note warn">{error}</div>}
      <div className={`cam-ptz ${ok ? '' : 'off'}`}>
        <Joystick disabled={!ok} onMove={(x, y) => drive.set({ pan: x, tilt: -y })} />
        <Rocker disabled={!ok} onMove={(z) => drive.set({ zoom: z })} />
      </div>
      <div className="cam-read">
        <span>Pan</span>
        <b>{st?.pan != null ? deg(st.pan) : '—'}</b>
        <span>Tilt</span>
        <b>{st?.tilt != null ? deg(st.tilt) : '—'}</b>
        <span>Zoom</span>
        <b>{st?.zoom != null ? `${num(st.zoom * 100, 0)} %` : '—'}</b>
      </div>
      <button type="button" className="btn small cam-home" disabled={!ok} onClick={drive.home}>
        <Home size={13} /> {t('Home position')}
      </button>
    </>
  );
}

/** The server's words for what went wrong with a head, in the interface language. */
const HEAD_ERRORS: [string, () => string][] = [
  ['an account is asked', () => t('An account is needed')],
  ['account refused', () => t('Account refused')],
  ['no VISCA answer', () => t('No VISCA answer')],
  ['inquiries not answered', () => t('Inquiries not answered')],
  ['taken, sent from', () => t('taken, sent from')],
  ['no answer (timeout)', () => t('No answer')],
  ['connection refused', () => t('Connection refused')],
  ['host not found', () => t('Host not found')],
];
const headError = (e: string) => HEAD_ERRORS.reduce((x, [en, fr]) => x.split(en).join(fr()), e);

/** The joystick: a speed, held (back to the middle when let go). */
function Joystick({ disabled, onMove }: { disabled: boolean; onMove: (x: number, y: number) => void }) {
  const pad = useRef<HTMLDivElement>(null);
  const [k, setK] = useState({ x: 0, y: 0 });
  const held = useRef(false);
  const at = (e: React.PointerEvent) => {
    const r = pad.current!.getBoundingClientRect();
    let x = ((e.clientX - r.left) / r.width) * 2 - 1;
    let y = ((e.clientY - r.top) / r.height) * 2 - 1;
    const d = Math.hypot(x, y);
    if (d > 1) [x, y] = [x / d, y / d];
    setK({ x, y });
    onMove(x, y);
  };
  const stop = () => {
    if (!held.current) return;
    held.current = false;
    setK({ x: 0, y: 0 });
    onMove(0, 0);
  };
  return (
    <div
      ref={pad}
      className={`cam-joy ${disabled ? 'disabled' : ''}`}
      role="application"
      aria-label={t('Pan and tilt')}
      onPointerDown={(e) => {
        if (disabled || e.button !== 0) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        held.current = true;
        at(e);
      }}
      onPointerMove={(e) => held.current && at(e)}
      onPointerUp={stop}
      onPointerCancel={stop}
      onLostPointerCapture={stop}
    >
      <span className="cam-joy-cross" />
      <span className="cam-joy-knob" style={{ left: `${50 + k.x * 38}%`, top: `${50 + k.y * 38}%` }} />
    </div>
  );
}

/** The zoom: tele up, wide down, as far as held (back to the middle when let go). */
function Rocker({ disabled, onMove }: { disabled: boolean; onMove: (z: number) => void }) {
  const bar = useRef<HTMLDivElement>(null);
  const [z, setZ] = useState(0);
  const held = useRef(false);
  const go = (v: number) => {
    setZ(v);
    onMove(v);
  };
  const at = (e: React.PointerEvent) => {
    const r = bar.current!.getBoundingClientRect();
    go(Math.max(-1, Math.min(1, 1 - ((e.clientY - r.top) / r.height) * 2)));
  };
  const stop = () => {
    if (!held.current) return;
    held.current = false;
    go(0);
  };
  const press = (v: number) => ({
    onPointerDown: (e: React.PointerEvent) => {
      if (disabled || e.button !== 0) return;
      e.currentTarget.setPointerCapture(e.pointerId);
      held.current = true;
      go(v);
    },
    onPointerUp: stop,
    onPointerCancel: stop,
  });
  return (
    <div className={`cam-zoom ${disabled ? 'disabled' : ''}`}>
      <button type="button" className="icon-btn" disabled={disabled} title={t('Zoom in')} aria-label={t('Zoom in')} {...press(0.6)}>
        <Plus size={14} />
      </button>
      <div
        ref={bar}
        className="cam-rocker"
        onPointerDown={(e) => {
          if (disabled || e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          held.current = true;
          at(e);
        }}
        onPointerMove={(e) => held.current && at(e)}
        onPointerUp={stop}
        onPointerCancel={stop}
      >
        <i style={{ top: `${50 - z * 40}%` }} />
      </div>
      <button type="button" className="icon-btn" disabled={disabled} title={t('Zoom out')} aria-label={t('Zoom out')} {...press(-0.6)}>
        <Minus size={14} />
      </button>
    </div>
  );
}

/** Tracking: what sends where the camera looks (a system heard, or by hand), its delay and optics, and what comes now. */
function TrackingTab({ input: i, info, edit, guard, found, others }: { input: InputConfig; info?: InputInfo; edit: Edit; guard: Edit; found: FoundTracker[] | null; others: InputConfig[] }) {
  const proto = protocolOf(i);
  const pick = (f: FoundTracker) =>
    edit((x) => {
      if (f.protocol === 'opentrackio') delete x.protocol;
      else x.protocol = f.protocol;
      x.port = f.port;
      x.source = f.source;
      x.from = f.address;
      // OpenTrackIO: its group joined too (multicast or not, it is heard).
      x.multicast = f.protocol === 'opentrackio';
    });
  // By hand: from anywhere.
  const manual = (fn: (x: InputConfig) => void) =>
    edit((x) => {
      fn(x);
      delete x.from;
    });
  const zoom: ZoomCal = { ...ZOOM_DEFAULTS, ...i.zoom };
  const setZoom = (patch: Partial<ZoomCal>) =>
    edit((x) => {
      const next = { ...ZOOM_DEFAULTS, ...x.zoom, ...patch };
      if (JSON.stringify(next) === JSON.stringify(ZOOM_DEFAULTS)) delete x.zoom;
      else x.zoom = next;
    });
  const heard = (found ?? []).filter((f) => f.protocol === proto);
  const mine = heard.find((f) => listens(i, f));
  const s = useCameras((x) => x.samples[i.id]);
  const live = !!info?.live && i.enabled !== false;
  const hz = live && info?.fps ? Math.round(info.fps) : null;
  const m = (v: number | undefined, d = 3) => (live && v != null ? `${num(v, d)} m` : '—');
  return (
    <>
      <Group label={t('Protocol')}>
        <Choice
          value={proto}
          options={[
            ['opentrackio', PROTOCOLS.opentrackio],
            ['freed', PROTOCOLS.freed],
          ]}
          onChange={(p) =>
            manual((x) => {
              if (p === 'opentrackio') delete x.protocol;
              else x.protocol = p;
              x.port = TRACK_PORTS[p];
              x.multicast = p === 'opentrackio';
            })
          }
        />
      </Group>
      <Field label={t('Tracking system')}>
        <Dropdown
          value={mine?.id ?? ''}
          title={t('Tracking system')}
          options={[
            { value: '', label: tc('tracker', 'Manual') },
            ...heard.map((f) => {
              const user = others.find((o) => listens(o, f));
              return { value: f.id, label: f.name ?? f.address, note: user ? user.name || user.id : `${f.address} · ${f.source}`, icon: <span className={`oc-dot ${f.live ? 'ok' : ''}`} /> };
            }),
          ]}
          onChange={(v) => {
            const f = heard.find((x) => x.id === v);
            if (f) pick(f);
            else manual(() => {});
          }}
        />
      </Field>
      <div className="cam-two">
        <Field label={t('Port')}>
          <NumberField value={portOf(i)} min={1} max={65535} onChange={(v) => manual((x) => void (x.port = Math.max(1, Math.min(65535, Math.round(v) || 0))))} />
        </Field>
        <Field label={proto === 'freed' ? t('Camera number') : t('Source number')}>
          <NumberField value={i.source ?? 1} min={0} max={255} onChange={(v) => manual((x) => void (x.source = Math.max(0, Math.min(255, Math.round(v) || 0))))} />
        </Field>
        <Field label={tc('camera', 'Delay')}>
          <Dropdown
            value={String(i.delay ?? 0)}
            title={tc('camera', 'Delay')}
            options={[...(DELAYS.includes(i.delay ?? 0) ? [] : [i.delay ?? 0]), ...DELAYS].map((d) => ({ value: String(d), label: tn(d, '{n} frame', '{n} frames') }))}
            onChange={(v) => guard((x) => void (x.delay = Number(v)))}
          />
        </Field>
        <Field label={t('Sensor')}>
          <Dropdown
            value={String(i.sensor ?? 0)}
            title={t('Sensor')}
            options={[{ value: '0', label: t('Auto') }, ...SENSORS.map((x) => ({ value: String(x.mm), label: `${x.label()} · ${num(x.mm, 1)} mm` }))]}
            onChange={(v) => edit((x) => void (Number(v) ? (x.sensor = Number(v)) : delete x.sensor))}
          />
        </Field>
        <Field label={t('Optical centre')}>
          <NumberField value={i.pupil ?? 0} min={0} max={1} step={0.01} precision={2} suffix="m" onChange={(v) => edit((x) => void (v > 0 ? (x.pupil = Math.min(1, v)) : delete x.pupil))} />
        </Field>
      </div>
      {proto === 'freed' && (
        <div className="cam-two">
          <ZoomEnd label={t('Wide')} raw={zoom.wide} mm={zoom.wideMm} now={info?.rawZoom} set={(r, mm) => setZoom({ wide: r, wideMm: mm })} />
          <ZoomEnd label={t('Tele')} raw={zoom.tele} mm={zoom.teleMm} now={info?.rawZoom} set={(r, mm) => setZoom({ tele: r, teleMm: mm })} />
        </div>
      )}
      <div className="cam-sep" />
      <div className="cam-row">
        <span className="set-label">{t('Feedback')}</span>
        <span className="cam-state">
          <span className={`oc-dot ${live ? 'ok' : i.enabled === false ? '' : 'warn'}`} />
          {i.enabled === false ? tc('output', 'Off') : live ? [hz && `${hz} Hz`, info?.ageMs != null && `${info.ageMs} ms`].filter(Boolean).join(' · ') : t('Nothing received')}
        </span>
      </div>
      <div className="cam-read two">
        <span>Pan</span>
        <b>{live && s ? deg(s.pan, 2) : '—'}</b>
        <span>Tilt</span>
        <b>{live && s ? deg(s.tilt, 2) : '—'}</b>
        <span>Roll</span>
        <b>{live && s ? deg(s.roll, 2) : '—'}</b>
        <span>X</span>
        <b>{m(s?.x)}</b>
        <span>Y</span>
        <b>{m(s?.y)}</b>
        <span>Z</span>
        <b>{m(s?.z)}</b>
        <span>{t('Focal length')}</span>
        <b>{live && s?.focal ? `${num(s.focal, 1)} mm` : '—'}</b>
        <span>{t('Focus')}</span>
        <b>{live && s?.focus ? `${num(s.focus, 2)} m` : '—'}</b>
        <span>{t('Packets lost')}</span>
        <b>{live && info?.missed != null ? info.missed : '—'}</b>
      </div>
    </>
  );
}

/** One end of a FreeD zoom: its focal length, and the raw zoom there (taken from the camera as it is now). */
function ZoomEnd({ label, raw, mm, now, set }: { label: string; raw: number; mm: number; now?: number; set: (raw: number, mm: number) => void }) {
  return (
    <div className="cam-zoomend">
      <NumberField label={label} value={mm} min={1} max={2000} step={0.1} precision={1} suffix="mm" onChange={(v) => set(raw, Math.max(1, v))} />
      <button type="button" className="btn small" disabled={now == null} title={t('Take the zoom as it is now')} onClick={() => now != null && set(now, mm)}>
        {raw}
      </button>
    </div>
  );
}

/** Mask: how the camera cuts its people out (for every project), its empty set, what passes in front of the graphics. */
function MaskTab({ input: i, saved, edit, cut, setCut, guardCut, info, tool, setTool }: { input: InputConfig; saved?: InputConfig; edit: Edit; cut: Cut; setCut: (p: Partial<Cut>) => void; guardCut: (p: Partial<Cut>) => void; info?: InputInfo; tool: Tool; setTool: (t: Tool) => void }) {
  const p = info?.people;
  const fetch = p?.fetch;
  const fallback = p?.method === 'auto' && !!p.fallback && cut.method !== 'auto';
  const chosen = cut.foreground === 'chosen';
  const n = { person: 0, object: 0 };
  const removeStrokes = (gone: number[]) => {
    const left = cut.strokes.filter((_, k) => !gone.includes(k));
    // Only erasers left: nothing.
    setCut({ strokes: left.some((x) => !x.erase) ? left : [] });
  };
  const items = (p?.items ?? []).filter((it) => it.strokes.some((k) => k < cut.strokes.length));
  return (
    <>
      <Group label={t('Type')}>
        <Choice
          value={cut.method}
          options={[
            ['none', tc('cut', 'None')],
            ['auto', t('Auto')],
            ['fine', tc('cut', 'AI')],
            ['plate', tc('cut', 'Plate')],
          ]}
          onChange={(method) => guardCut({ method })}
        />
      </Group>
      {cut.method !== 'none' && (
        <>
          <Group label={t('Compute')}>
            <Choice
              value={cut.processor}
              options={[
                ['auto', t('Auto')],
                ['gpu', 'GPU'],
                ['cpu', 'CPU'],
              ]}
              onChange={(processor) => guardCut({ processor })}
            />
          </Group>
          {fetch?.state === 'coming' && <div className="cam-note warn">{`${t('Downloading')} · ${num(fetch.done * 100, 0)} %`}</div>}
          {fetch?.state === 'failed' && (
            <div className="cam-note warn" title={fetch.error}>
              {t('Download failed')}
            </div>
          )}
          {fallback && !fetch && (
            <div className="cam-note warn" title={t(p!.fallback!)}>
              {`${t('Automatic')} · ${t(p!.fallback!)}`}
            </div>
          )}
          {cut.method === 'plate' && i.image && <Plate input={i} saved={saved} edit={edit} />}
          <div className="cam-sep" />
          <Slider label={t('Contour')} value={cut.contour} min={-10} max={10} suffix="px" onChange={(v) => setCut({ contour: v })} />
          <Slider label={tc('cut', 'Edge')} value={cut.edge} min={0} max={100} suffix="%" onChange={(v) => setCut({ edge: v })} />
          <Slider label={t('Steadiness')} value={cut.steady} min={0} max={100} suffix="%" onChange={(v) => setCut({ steady: v })} />
          <Slider label={tc('cut', 'Shift')} value={cut.shift} min={-3} max={3} suffix={tc('frames', 'fr.')} onChange={(v) => setCut({ shift: v })} />
          <Group label={t('In front of the graphics')}>
            <Choice
              value={cut.foreground}
              options={[
                ['all', t('All the people')],
                ['chosen', t('Painted areas')],
              ]}
              onChange={(foreground) => setCut({ foreground })}
            />
          </Group>
          {chosen && (
            <>
              <Group label={t('Size')}>
                <input type="range" className="tk-size" min={10} max={120} step={1} value={Math.round(tool.size * 1280)} aria-label={t('Size')} onChange={(e) => setTool({ ...tool, size: Number(e.target.value) / 1280 })} />
              </Group>
              <div className="tk-items">
                {items.map((it) => {
                  const person = it.kind === 'person';
                  const k = ++n[it.kind];
                  return (
                    <div key={`${it.kind}-${it.strokes.join('.')}`} className="tk-zi">
                      <span>
                        {person ? <User size={13} /> : <Box size={13} />} {person ? t('Person {n}', { n: k }) : t('Object {n}', { n: k })}
                      </span>
                      <button className="icon-btn ghost" title={t('Remove')} onClick={() => removeStrokes(it.strokes)}>
                        <X size={12} />
                      </button>
                    </div>
                  );
                })}
              </div>
            </>
          )}
        </>
      )}
    </>
  );
}

/** The empty set, swept with nobody in front: the directions seen, where the camera looks now; by hand, or by the head (VISCA). */
function Plate({ input, saved, edit }: { input: InputConfig; saved?: InputConfig; edit: Edit }) {
  const id = input.id;
  const [cover, setCover] = useState<PlateCover | null>(null);
  const cam = useCameras((x) => x.samples[id]);
  useEffect(() => {
    let alive = true;
    const ask = () =>
      api<PlateCover>('GET', `/api/inputs/${encodeURIComponent(id)}/plate`)
        .then((c) => alive && setCover(c))
        .catch(() => alive && setCover(null));
    ask();
    const h = setInterval(() => document.hidden || ask(), 500);
    return () => {
      alive = false;
      clearInterval(h);
    };
  }, [id]);
  const act = (a: 'start' | 'stop' | 'clear') => void api('POST', `/api/inputs/${encodeURIComponent(id)}/plate`, { act: a }).catch(() => {});
  const v = viscaOf(input);
  const sweep = cover?.sweep;
  const auto = sweep?.phase === 'running' || sweep?.phase === 'returning';
  const drive = (a: 'start' | 'stop') => void api('POST', `/api/inputs/${encodeURIComponent(id)}/sweep`, a === 'start' ? { act: a, pan: v.pan, tilt: v.tilt, zoom: v.zoom } : { act: a }).catch(() => {});
  const setRange = (patch: Partial<ViscaCfg>) => edit((x) => setVisca(x, { ...viscaOf(x), ...patch }));
  // Driven only once switched on and saved.
  const driven = !!target(saved);
  if (!cover) return null;
  // The cell the camera looks at.
  const col = cam ? Math.floor(((cover.left - cam.pan) / (cover.left - cover.right)) * cover.cols) : -1;
  const row = cam ? Math.floor(((cover.top - cam.tilt) / (cover.top - cover.bottom)) * cover.rows) : -1;
  const here = col >= 0 && col < cover.cols && row >= 0 && row < cover.rows ? row * cover.cols + col : -1;
  return (
    <div className="tk2-plate">
      <div className="tk2-grid" style={{ gridTemplateColumns: `repeat(${cover.cols}, 1fr)` }}>
        {cover.cells.map((c, k) => (
          <i key={k} className={`${c >= 0.95 ? 'ok' : c > 0 ? 'part' : ''} ${k === here ? 'here' : ''}`} />
        ))}
      </div>
      {sweep && auto && (
        <div className="tk2-progress" role="progressbar" aria-valuemin={0} aria-valuemax={sweep.total} aria-valuenow={sweep.done}>
          <i style={{ width: `${sweep.total ? (100 * sweep.done) / sweep.total : 0}%` }} />
        </div>
      )}
      <div className="tk2-sweep-row">
        <button type="button" className={`btn small tk2-sweep ${cover.capturing ? 'on' : ''}`} disabled={auto} onClick={() => act(cover.capturing ? 'stop' : 'start')}>
          <ScanLine size={13} />
          {cover.capturing ? `${t('Sweeping…')} ${cover.coverage != null ? `${num(cover.coverage * 100, 0)} %` : ''}` : driven ? tc('plate', 'Sweep') : t('Sweep the empty set')}
        </button>
        {driven &&
          (auto ? (
            <button type="button" className="btn small tk2-sweep on" onClick={() => drive('stop')}>
              <Square size={12} />
              {sweep.phase === 'returning' ? tc('sweep', 'Back to start') : sweep.total ? `${t('Stop')} · ${sweep.done}/${sweep.total}` : t('Stop')}
            </button>
          ) : (
            <button type="button" className="btn small tk2-sweep" disabled={cover.capturing} onClick={() => drive('start')}>
              <Move3d size={13} />
              {t('Sweep automatically')}
            </button>
          ))}
        {!!cover.views && (
          <button type="button" className="icon-btn ghost" disabled={auto} title={`${t('Clear')} · ${tn(cover.views, '{n} view', '{n} views')}`} onClick={() => act('clear')}>
            <Trash2 size={13} />
          </button>
        )}
      </div>
      {driven && !auto && (
        <div className="tk2-range">
          <NumberField label="Pan ±" value={v.pan} min={0} max={170} suffix="°" onChange={(x) => setRange({ pan: Math.max(0, Math.min(170, Math.round(x))) })} />
          <NumberField label="Tilt ±" value={v.tilt} min={0} max={60} suffix="°" onChange={(x) => setRange({ tilt: Math.max(0, Math.min(60, Math.round(x))) })} />
          <NumberField label="Zoom" value={v.zoom} min={1} max={10} step={0.5} precision={1} suffix="×" onChange={(x) => setRange({ zoom: Math.max(1, Math.min(10, x)) })} />
        </div>
      )}
      {sweep && <SweepLog sweep={sweep} />}
    </div>
  );
}

/** The last lines of the sweep by the head: what it did, why it stopped. */
function SweepLog({ sweep }: { sweep: Sweep }) {
  const lines = sweep.log.slice(-4);
  return (
    <ol className="tk2-log">
      {lines.map((l, k) => (
        <li key={`${l.at}-${k}`} className={l.what === sweep.error ? 'warn' : ''}>
          <span>{num(l.at, 1)} s</span>
          {tc('sweep', l.what)}
          {l.pan != null && l.tilt != null && <small>{`${deg(l.pan)} · ${deg(l.tilt)}`}</small>}
        </li>
      ))}
    </ol>
  );
}

/** Points of a stroke closer than this to the last one kept are dropped (a fraction of the width). */
const SPACING = 0.003;
const round = (v: number) => Math.round(v * 10000) / 10000;

/** Painting over the picture: the cursor, the stroke being painted, and the paint where the camera sees it now (`shown`). */
function Paint({ id, strokes, shown, tool, add }: { id: string; strokes: Stroke[]; shown: boolean; tool: Tool; add: (s: Stroke) => void }) {
  const box = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const cursor = useRef<HTMLElement>(null);
  const cam = useCameras((x) => x.samples[id]);
  const [drawing, setDrawing] = useState<Stroke | null>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setSize({ w: Math.round(el.clientWidth * devicePixelRatio), h: Math.round(el.clientHeight * devicePixelRatio) }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    const c = canvas.current;
    const g = c?.getContext('2d');
    if (!c || !g) return;
    const { w, h } = size;
    c.width = w;
    c.height = h;
    g.clearRect(0, 0, w, h);
    g.lineCap = 'round';
    g.lineJoin = 'round';
    g.strokeStyle = g.fillStyle = '#34d399';
    for (const st of [...(shown ? strokes : []), ...(drawing ? [drawing] : [])]) {
      // Where the camera sees it now (as painted without a camera).
      const pts: [number, number, number][] = [];
      for (const [u, v] of st.points) {
        const m = st.anchor && cam ? follow(st.anchor, cam, w, h, u * w, v * h) : [0, 0, 1];
        if (m) pts.push([u * w + m[0], v * h + m[1], m[2]]);
      }
      if (!pts.length) continue;
      g.globalCompositeOperation = st.erase ? 'destination-out' : 'source-over';
      g.lineWidth = st.size * w * pts[0][2];
      g.beginPath();
      if (pts.length === 1) {
        g.arc(pts[0][0], pts[0][1], g.lineWidth / 2, 0, Math.PI * 2);
        g.fill();
        continue;
      }
      g.moveTo(pts[0][0], pts[0][1]);
      for (const [x, y] of pts.slice(1)) g.lineTo(x, y);
      g.stroke();
    }
  }, [size, strokes, drawing, shown, cam]);

  const at = (e: React.PointerEvent): [number, number] => {
    const r = box.current!.getBoundingClientRect();
    return [Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)), Math.min(1, Math.max(0, (e.clientY - r.top) / r.height))];
  };
  const moveCursor = (e: React.PointerEvent) => {
    const r = box.current!.getBoundingClientRect();
    const c = cursor.current;
    if (!c) return;
    const d = tool.size * r.width;
    Object.assign(c.style, { display: 'block', left: `${e.clientX - r.left}px`, top: `${e.clientY - r.top}px`, width: `${d}px`, height: `${d}px` });
  };
  const down = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    // The camera now: the paint stays on the set.
    const sample = useCameras.getState().samples[id];
    setDrawing({ ...(tool.erase ? { erase: true } : {}), size: round(tool.size), points: [at(e).map(round) as [number, number]], ...(sample ? { anchor: anchorFrom(sample) } : {}) });
  };
  const move = (e: React.PointerEvent) => {
    moveCursor(e);
    if (!drawing) return;
    const [u, v] = at(e);
    const [lu, lv] = drawing.points[drawing.points.length - 1];
    const r = box.current!.getBoundingClientRect();
    if (Math.hypot(u - lu, ((v - lv) * r.height) / r.width) < SPACING) return;
    setDrawing({ ...drawing, points: [...drawing.points, [round(u), round(v)]] });
  };
  const up = () => {
    if (drawing) add(drawing);
    setDrawing(null);
  };
  return (
    <div className="tk-brush" ref={box} onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={up} onPointerLeave={() => cursor.current && (cursor.current.style.display = 'none')}>
      <canvas ref={canvas} />
      <i ref={cursor} className={`tk-cursor ${tool.erase ? 'erase' : ''}`} />
    </div>
  );
}


