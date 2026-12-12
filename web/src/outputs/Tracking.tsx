import { Ban, Box, Brush, ChevronDown, ChevronRight, Crosshair, Eraser, Move3d, Plus, RotateCcw, ScanLine, Sparkles, Square, Trash2, User, VideoOff, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { api, useApp } from '../store';
import { t, tc, tn } from '../i18n';
import { Dropdown } from '../ui/Dropdown';
import { confirmDialog } from '../ui/dialogs';
import { NumberField } from '../ui/fields';
import { anchorFrom, follow, useCameras } from '../engine/tracking';
import { useLiveFrame } from '../engine/liveInputs';
import { num } from '../perf/format';
import { CUT_DEFAULTS, TRACK_PORTS, VISCA_DEFAULTS, ZOOM_DEFAULTS, type CamAlert, type Cut, type FoundTracker, type InputConfig, type InputInfo, type PlateCover, type ServerConfig, type Stroke, type Sweep, type TrackProtocol, type ViscaCfg, type ZoomCal } from './types';
import { OnSwitch } from './OnSwitch';
import { inputState, useInputStatus, type Tone } from './Inputs';
import { parseRoute } from '../router';
import './tracking.css';

/*
 * Cameras: the tracked cameras on the left; the chosen one in the middle
 * (its picture, its cut out, the graphics over it); on the right, what it
 * takes, in order: its picture, its position (a tracking system heard on
 * the network), how its people are cut out, the channels whose graphics
 * follow it (one camera a channel, the others its operators may switch to). Saved with the rest of the settings
 * (the save bar); the cut out is tried at once (the saved one back when
 * the camera is left). What changes the antenne (picture, method, delays,
 * on/off, channels) is confirmed while a channel of the camera has
 * graphics on air.
 */

type Edit = (fn: (x: InputConfig) => void) => void;

/** Done once confirmed while `channels` (of the camera) have graphics on air. */
async function guarded(channels: string[] | undefined, fn: () => void, line?: string) {
  if (channels?.length || line) {
    const title = channels?.length ? t('Graphics on air. Change anyway?') : line!;
    if (!(await confirmDialog({ title, message: channels?.length ? line : undefined, confirm: t('Change') }))) return;
  }
  fn();
}

/** A channel's graphics on air now (those of a channel following no camera too). */
const airingNow = (id: string, airing: Set<string>) => airing.has(id) || Object.keys(useApp.getState().live[id]?.state.layers ?? {}).length > 0;

/** Camera `id` off channel `ch`: the next one allowed follows (none: no camera). */
function dropCamera(ch: ServerConfig['channels'][number], id: string) {
  const rest = (ch.cameras ?? []).filter((x) => x !== id && x !== ch.camera);
  if (ch.camera === id) {
    const next = rest.shift();
    if (next) ch.camera = next;
    else delete ch.camera;
  }
  if (rest.length) ch.cameras = rest;
  else delete ch.cameras;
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
const HEADS: Record<ViscaCfg['model'], string> = { auto: '', am7: 'BRC-AM7', fr7: 'ILME-FR7' };

/** Three ways to cut the people out: none, the AI (the finer model, else the built-in one), the empty set. */
type Mode = 'none' | 'ai' | 'plate';
const modeOf = (c: Cut): Mode => (c.method === 'none' ? 'none' : c.method === 'plate' ? 'plate' : 'ai');
const METHOD_OF: Record<Mode, Cut['method']> = { none: 'none', ai: 'fine', plate: 'plate' };
/** The model each takes, and its licence. */
const MODELS: Partial<Record<Mode, string>> = { ai: 'MODNet · Apache-2.0', plate: 'BGMv2 · MIT' };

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

/** The three lights of a camera: its picture, its position, its cut out. */
interface Lights {
  image: Tone;
  position: Tone;
  cut: Tone;
}

function lightsOf(i: InputConfig, cfg: ServerConfig, saved: ServerConfig, status: InputInfo[]): Lights {
  const pic = (cfg.inputs ?? []).find((x) => x.id === i.image);
  const picState = pic && inputState(pic, saved, status);
  const own = status.find((x) => x.id === i.id);
  const cut = cutOf(i);
  const p = own?.people;
  return {
    image: !i.image ? 'idle' : picState?.live ? 'ok' : 'warn',
    position: own?.live ? 'ok' : own && i.enabled !== false ? 'warn' : 'idle',
    cut: cut.method === 'none' || !i.image ? 'idle' : p?.fallback || p?.fetch || own?.alerts?.includes('cut') ? 'warn' : 'ok',
  };
}

const cutLabel = (m: Mode) => (m === 'ai' ? tc('cut', 'AI') : m === 'plate' ? tc('cut', 'Plate') : t('No cut out'));

export function TrackingMode({ cfg, saved, edit }: { cfg: ServerConfig; saved: ServerConfig; edit: (fn: (c: ServerConfig) => void) => void }) {
  const cams = (cfg.inputs ?? []).filter((i) => i.kind === 'tracking');
  // Opened on a camera (/tracking/<id>, an alert of the Operator): that one.
  const [sel, setSel] = useState<string | null>(() => {
    const r = parseRoute();
    return r.page === 'tracking' ? (r.camera ?? null) : null;
  });
  const status = useInputStatus();
  const found = useFound();
  const current = cams.find((i) => i.id === sel) ?? cams[0];
  const editInput = (id: string, fn: (i: InputConfig) => void) =>
    edit((c) => {
      const i = (c.inputs ?? []).find((x) => x.id === id);
      if (i) fn(i);
    });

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
  const remove = (id: string) =>
    guarded(status.find((x) => x.id === id)?.onAir, () => {
      const at = cams.findIndex((c) => c.id === id);
      edit((c) => {
        c.inputs = (c.inputs ?? []).filter((i) => i.id !== id);
        // Its channels follow it no more.
        for (const ch of c.channels) dropCamera(ch, id);
      });
      setSel(cams[at + 1]?.id ?? cams[at - 1]?.id ?? null);
    });
  // The channels with graphics on air (those following a camera).
  const airing = new Set(status.flatMap((x) => x.onAir ?? []));

  return (
    <div className="tk2-page">
      <aside className="tk2-list">
        {cams.map((i) => {
          const l = lightsOf(i, cfg, saved, status);
          return (
            <button key={i.id} type="button" className={`tk2-cam ${i.id === current?.id ? 'on' : ''} ${i.enabled === false ? 'off' : ''}`} onClick={() => setSel(i.id)}>
              <Thumb input={i.image} />
              <span className="tk2-cam-name">{i.name || i.id}</span>
              <span className="tk2-lights">
                <Light tone={l.image} label={t('Picture')} />
                <Light tone={l.position} label={t('Position')} />
                <Light tone={l.cut} label={cutLabel(modeOf(cutOf(i)))} />
              </span>
            </button>
          );
        })}
        <button type="button" className="tk2-add" onClick={add}>
          <Plus size={14} /> {t('Camera')}
        </button>
      </aside>
      {current ? (
        <Camera
          key={current.id}
          input={current}
          info={status.find((x) => x.id === current.id)}
          lights={lightsOf(current, cfg, saved, status)}
          savedCut={cutOf((saved.inputs ?? []).find((x) => x.id === current.id) ?? current)}
          savedInput={(saved.inputs ?? []).find((x) => x.id === current.id)}
          edit={(fn) => editInput(current.id, fn)}
          editAll={edit}
          remove={() => remove(current.id)}
          pictures={(cfg.inputs ?? []).filter((x) => x.kind === 'core').map((x) => ({ id: x.id, name: x.name || x.id }))}
          found={found}
          others={cams.filter((c) => c.id !== current.id)}
          channels={cfg.channels}
          airing={airing}
        />
      ) : (
        <div className="vs-empty tk-empty">
          <Crosshair size={28} />
          <button className="btn" onClick={add}>
            <Plus size={14} /> {t('Camera')}
          </button>
        </div>
      )}
    </div>
  );
}

function Light({ tone, label }: { tone: Tone; label: string }) {
  return (
    <span className={`tk2-light ${tone}`}>
      <i />
      {label}
    </span>
  );
}

/** A camera's picture, small (the video input it takes). */
function Thumb({ input }: { input?: string }) {
  const { url } = useLiveFrame(input ?? '', 'tile');
  return <span className="tk2-thumb">{input && url ? <img src={url} alt="" draggable={false} /> : <VideoOff size={16} />}</span>;
}

type View = 'image' | 'cut' | 'result' | 'plate';

/** The brush or the eraser, and its width (a fraction of the picture's). */
interface Tool {
  erase: boolean;
  size: number;
}

function Camera({
  input: i,
  info,
  lights,
  savedCut,
  savedInput,
  edit,
  editAll,
  remove,
  pictures,
  found,
  others,
  channels,
  airing,
}: {
  input: InputConfig;
  info?: InputInfo;
  lights: Lights;
  savedCut: Cut;
  savedInput?: InputConfig;
  edit: Edit;
  editAll: (fn: (c: ServerConfig) => void) => void;
  remove: () => void;
  pictures: { id: string; name: string }[];
  found: FoundTracker[] | null;
  others: InputConfig[];
  channels: ServerConfig['channels'];
  airing: Set<string>;
}) {
  const [view, setView] = useState<View>('result');
  // A change the antenne sees: confirmed while on air.
  const onAir = info?.onAir;
  const guard = (fn: (x: InputConfig) => void) => void guarded(onAir, () => edit(fn));
  const [tool, setTool] = useState<Tool>({ erase: false, size: 0.03 });
  const cut = cutOf(i);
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

  const views: [View, string][] = [
    ['image', tc('trkview', 'Picture')],
    ['cut', tc('trkview', 'Cut out')],
    ['result', tc('trkview', 'Result')],
    ...(cut.method === 'plate' ? ([['plate', tc('trkview', 'Empty set')]] as [View, string][]) : []),
  ];
  const shown = views.some(([v]) => v === view) ? view : 'result';
  const hz = info?.live && info.fps ? Math.round(info.fps) : null;
  const need = info?.mixerNeed ?? 0;
  const mixer = i.mixer ?? info?.mixerDelay;
  const short = mixer != null && need > mixer;
  return (
    <>
      <main className="tk2-center">
        <header className="tk2-head">
          <OnSwitch on={i.enabled !== false} onChange={(v) => guard((x) => void (v ? delete x.enabled : (x.enabled = false)))} />
          <input className="tk-name" value={i.name} spellCheck={false} aria-label={t('Name')} onChange={(e) => edit((x) => void (x.name = e.target.value))} />
          <span className="spacer" />
          <div className="segmented tk-views">
            {views.map(([v, label]) => (
              <button key={v} className={shown === v ? 'on' : ''} onClick={() => setView(v)}>
                {label}
              </button>
            ))}
          </div>
          <button className="icon-btn ghost" title={t('Remove the camera')} onClick={remove}>
            <Trash2 size={15} />
          </button>
        </header>
        <div className={`tk-screen tk2-screen ${chosen ? 'tk-paint' : ''}`}>
          {i.image ? (
            <PeopleImage id={i.id} view={shown} />
          ) : (
            <span className="tk-none">
              <VideoOff size={22} />
            </span>
          )}
          {chosen && i.image && <Paint id={i.id} strokes={cut.strokes} shown={shown !== 'image'} tool={tool} add={(st) => setCut({ strokes: [...cut.strokes, st] })} />}
        </div>
        <footer className="tk2-foot">
          <label className="tk2-mixer">
            <span>{t('Delay at the mixer')}</span>
            <Dropdown
              value={mixer == null ? '' : String(mixer)}
              title={t('Delay at the mixer')}
              options={[...(mixer == null ? [{ value: '', label: '—' }] : []), ...[...new Set([...MIXER, ...(mixer == null ? [] : [mixer])])].sort((a, b) => a - b).map((d) => ({ value: String(d), label: tn(d, '{n} frame', '{n} frames') }))]}
              onChange={(v) => v !== '' && guard((x) => void (x.mixer = Number(v)))}
            />
          </label>
          {short && (
            <span className="tk2-light warn" title={t('Delay at the mixer')}>
              <i />
              {t('Too short')} · ≥ {need}
            </span>
          )}
          {(info?.alerts ?? [])
            .filter((a): a is Exclude<CamAlert, 'delay'> => a !== 'delay')
            .map((a) => (
              <span key={a} className="tk2-light warn">
                <i />
                {ALERTS[a]()}
              </span>
            ))}
          <span className="spacer" />
          <Movement id={i.id} live={lights.position === 'ok'} hz={hz} />
        </footer>
      </main>
      <aside className="tk2-steps">
        <Step n={1} title={t('Picture')} tone={lights.image}>
          <Dropdown
            value={i.image ?? ''}
            title={t('Picture')}
            options={[
              { value: '', label: tc('picture', 'None') },
              ...pictures.map((p) => ({ value: p.id, label: p.name })),
              ...(i.image && !pictures.some((p) => p.id === i.image) ? [{ value: i.image, label: t('(missing: {source})', { source: i.image }) }] : []),
            ]}
            onChange={(v) => guard((x) => void (v ? (x.image = v) : delete x.image))}
          />
        </Step>
        <Step n={2} title={t('Position')} tone={lights.position} aside={hz ? `${hz} Hz` : undefined}>
          <Position input={i} info={info} edit={edit} guard={guard} found={found} others={others} />
        </Step>
        <Step n={3} title={tc('trkview', 'Cut out')}>
          <CutStep input={i} saved={savedInput} edit={edit} cut={cut} setCut={setCut} setMethod={(m) => void guarded(onAir, () => setCut({ method: m }))} info={info} tool={tool} setTool={setTool} />
        </Step>
        <Step n={4} title={t('Channels')}>
          <div className="tk2-chips">
            {channels.map((c) => {
              // Its camera, or one its operators may switch it to.
              const main = c.camera === i.id;
              const also = !main && !!c.cameras?.includes(i.id);
              const other = !main && c.camera ? (others.find((o) => o.id === c.camera)?.name ?? c.camera) : undefined;
              const next = main ? c.cameras?.find((x) => x !== i.id) : undefined;
              const nextName = next ? (others.find((o) => o.id === next)?.name ?? next) : undefined;
              // What the antenne sees changes: its camera put or taken off, or the one its operator chose.
              const live = useApp.getState().live[c.id]?.state.camera;
              const changes = !c.camera || main || (also && live === i.id);
              return (
                <button
                  key={c.id}
                  type="button"
                  className={`tk2-chip ${main ? 'on' : also ? 'also' : ''} ${other && !also ? 'used' : ''}`}
                  aria-pressed={main || also}
                  title={other}
                  onClick={() =>
                    void guarded(
                      changes && airingNow(c.id, airing) ? [c.id] : undefined,
                      () =>
                        editAll((cfg) => {
                          const ch = cfg.channels.find((x) => x.id === c.id);
                          if (!ch) return;
                          if (main || also) dropCamera(ch, i.id);
                          else if (!ch.camera) ch.camera = i.id;
                          else ch.cameras = [...(ch.cameras ?? []), i.id];
                        }),
                      // Another camera follows: its layers fixed to the set were placed with this one.
                      nextName ? t('Layers fixed to the set were placed with {camera}.', { camera: i.name || i.id }) : undefined,
                    )
                  }
                >
                  {c.name}
                  {other && !also && <small>{other}</small>}
                </button>
              );
            })}
          </div>
        </Step>
      </aside>
    </>
  );
}

function Step({ n, title, tone, aside, children }: { n: number; title: string; tone?: Tone; aside?: string; children: React.ReactNode }) {
  return (
    <section className="tk2-step">
      <h3>
        <span className="tk2-n">{n}</span>
        {title}
        <span className="spacer" />
        {(tone || aside) && (
          <span className={`tk2-light ${tone ?? 'idle'}`}>
            <i />
            {aside}
          </span>
        )}
      </h3>
      {children}
    </section>
  );
}

/** The camera's picture, its cut out or the people over a band, five times a second (looking keeps them found). */
function PeopleImage({ id, view }: { id: string; view: View }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    const abort = new AbortController();
    let after: string | null = null;
    let shown: string | null = null;
    void (async () => {
      while (!abort.signal.aborted) {
        try {
          const q = new URLSearchParams({ view, ...(after ? { after } : {}) });
          const r: Response = await fetch(`/api/inputs/${encodeURIComponent(id)}/people.jpg?${q}`, { credentials: 'same-origin', signal: abort.signal, cache: 'no-store' });
          if (r.status === 200) {
            after = r.headers.get('x-frame');
            const next = URL.createObjectURL(await r.blob());
            const old = shown;
            shown = next;
            setUrl(next);
            if (old) setTimeout(() => URL.revokeObjectURL(old), 500);
          }
        } catch {
          if (abort.signal.aborted) break;
        }
        await new Promise((res) => setTimeout(res, document.hidden ? 1000 : 150));
      }
    })();
    return () => {
      abort.abort();
      if (shown) URL.revokeObjectURL(shown);
    };
  }, [id, view]);
  return url ? <img src={url} alt="" draggable={false} /> : <span className="tk-none" />;
}

const deg = (v: number) => `${num(v, 1)}°`;

/** Where the camera looks, as it sends it. */
function Movement({ id, live, hz }: { id: string; live: boolean; hz: number | null }) {
  const s = useCameras((x) => x.samples[id]);
  if (!live || !s) return null;
  return (
    <span className="tk2-move">
      {hz && (
        <span className="tk2-light ok">
          <i />
          {hz} Hz
        </span>
      )}
      Pan {deg(s.pan)} · Tilt {deg(s.tilt)} · {num(s.focal, 0)} mm
    </span>
  );
}

/** Folded: a few settings under a word. */
function Fold({ label, open: start = false, children }: { label: string; open?: boolean; children: React.ReactNode }) {
  const [open, setOpen] = useState(start);
  return (
    <>
      <button type="button" className={`tk2-fold ${open ? 'open' : ''}`} aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        {label}
      </button>
      {open && <div className="tk2-rows">{children}</div>}
    </>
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

/** The tracking systems heard: one click. Typed by hand when none answers. */
function Position({ input: i, info, edit, guard, found, others }: { input: InputConfig; info?: InputInfo; edit: Edit; guard: Edit; found: FoundTracker[] | null; others: InputConfig[] }) {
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
  const raw = info?.rawZoom;
  return (
    <>
      {!!found?.length && (
        <div className="tk2-found">
          {found.map((f) => {
            const on = listens(i, f);
            const user = others.find((o) => listens(o, f));
            return (
              <button key={f.id} type="button" className={`tk2-sys ${on ? 'on' : ''} ${user ? 'used' : ''}`} onClick={() => pick(f)} title={`${PROTOCOLS[f.protocol]} · ${f.address}:${f.port} · ${f.source}`}>
                <span className={`tk2-light ${f.live ? 'ok' : 'idle'}`}>
                  <i />
                </span>
                <span className="grow">
                  {f.name ?? f.address}
                  <small className="tk2-src">{f.source}</small>
                </span>
                <small>{user ? user.name || user.id : PROTOCOLS[f.protocol]}</small>
              </button>
            );
          })}
        </div>
      )}
      <Fold label={t('Manual')}>
        <div className="seg vs-seg">
          {(['opentrackio', 'freed'] as const).map((p) => (
            <button
              key={p}
              type="button"
              className={proto === p ? 'on' : ''}
              onClick={() =>
                manual((x) => {
                  if (p === 'opentrackio') delete x.protocol;
                  else x.protocol = p;
                  x.port = TRACK_PORTS[p];
                  x.multicast = p === 'opentrackio';
                })
              }
            >
              {PROTOCOLS[p]}
            </button>
          ))}
        </div>
        <label>
          <span>{t('Port')}</span>
          <NumberField value={portOf(i)} min={1} max={65535} onChange={(v) => manual((x) => void (x.port = Math.max(1, Math.min(65535, Math.round(v) || 0))))} />
        </label>
        <label>
          <span>{t('Source number')}</span>
          <NumberField value={i.source ?? 1} min={0} max={255} onChange={(v) => manual((x) => void (x.source = Math.max(0, Math.min(255, Math.round(v) || 0))))} />
        </label>
      </Fold>
      <Head input={i} edit={edit} />
      <Fold label={t('Refine')}>
        <label>
          <span>{tc('camera', 'Delay')}</span>
          <Dropdown
            value={String(i.delay ?? 0)}
            title={tc('camera', 'Delay')}
            options={[...(DELAYS.includes(i.delay ?? 0) ? [] : [i.delay ?? 0]), ...DELAYS].map((d) => ({ value: String(d), label: tn(d, '{n} frame', '{n} frames') }))}
            onChange={(v) => guard((x) => void (x.delay = Number(v)))}
          />
        </label>
        <label>
          <span>{t('Sensor')}</span>
          <Dropdown
            value={String(i.sensor ?? 0)}
            title={t('Sensor')}
            options={[{ value: '0', label: t('Auto') }, ...SENSORS.map((s) => ({ value: String(s.mm), label: `${s.label()} · ${num(s.mm, 1)} mm` }))]}
            onChange={(v) => edit((x) => void (Number(v) ? (x.sensor = Number(v)) : delete x.sensor))}
          />
        </label>
        <label>
          <span>{t('Optical centre')}</span>
          <NumberField value={i.pupil ?? 0} min={0} max={1} step={0.01} precision={2} suffix="m" onChange={(v) => edit((x) => void (v > 0 ? (x.pupil = Math.min(1, v)) : delete x.pupil))} />
        </label>
        {proto === 'freed' && (
          <>
            <ZoomEnd label={t('Wide')} raw={zoom.wide} mm={zoom.wideMm} now={raw} set={(r, mm) => setZoom({ wide: r, wideMm: mm })} />
            <ZoomEnd label={t('Tele')} raw={zoom.tele} mm={zoom.teleMm} now={raw} set={(r, mm) => setZoom({ tele: r, teleMm: mm })} />
          </>
        )}
      </Fold>
    </>
  );
}

/** The head driven over VISCA over IP (the automatic sweep): off unless switched on; its address the tracking's. */
function Head({ input: i, edit }: { input: InputConfig; edit: Edit }) {
  const v = viscaOf(i);
  const set = (patch: Partial<ViscaCfg>) =>
    edit((x) => {
      const next = { ...viscaOf(x), ...patch };
      if (JSON.stringify(next) === JSON.stringify(VISCA_DEFAULTS)) delete x.visca;
      else x.visca = next;
    });
  return (
    <Fold label={t('Head control')} open={v.on}>
      <label>
        <span>VISCA</span>
        <OnSwitch on={v.on} onChange={(on) => set({ on, address: on && !v.address ? (i.from ?? '') : v.address })} />
      </label>
      {v.on && (
        <>
          <label>
            <span>{t('Address')}</span>
            <input value={v.address} placeholder={i.from} spellCheck={false} onChange={(e) => set({ address: e.target.value.trim() })} />
          </label>
          <label>
            <span>{t('Port')}</span>
            <NumberField value={v.port} min={1} max={65535} onChange={(p) => set({ port: Math.max(1, Math.min(65535, Math.round(p) || VISCA_DEFAULTS.port)) })} />
          </label>
          <label>
            <span>{t('Model')}</span>
            <Dropdown
              value={v.model}
              title={t('Model')}
              options={(Object.keys(HEADS) as ViscaCfg['model'][]).map((m) => ({ value: m, label: HEADS[m] || t('Auto') }))}
              onChange={(m) => set({ model: m as ViscaCfg['model'] })}
            />
          </label>
        </>
      )}
    </Fold>
  );
}

/** One end of a FreeD zoom: its focal length, and the raw zoom there (taken from the camera as it is now). */
function ZoomEnd({ label, raw, mm, now, set }: { label: string; raw: number; mm: number; now?: number; set: (raw: number, mm: number) => void }) {
  return (
    <label className="tk2-zoom">
      <span>{label}</span>
      <NumberField value={mm} min={1} max={2000} step={0.1} precision={1} suffix="mm" onChange={(v) => set(raw, Math.max(1, v))} />
      <button type="button" className="btn small" disabled={now == null} title={t('Take the zoom as it is now')} onClick={() => now != null && set(now, mm)}>
        {raw}
      </button>
    </label>
  );
}

const signed = (v: number, unit: string) => `${v > 0 ? '+' : v < 0 ? '−' : ''}${num(Math.abs(v))} ${unit}`;

/** What finds the people: "GPU · CUDA · 4 ms", "CPU · 2 cores · 18 ms". */
function deviceText(p?: InputInfo['people']): string | null {
  const d = p?.device;
  if (!d) return null;
  const ms = p?.ms != null ? ` · ${num(p.ms, 0)} ms` : '';
  if (d.kind === 'gpu') return `GPU · ${d.provider ?? ''}${ms}`;
  return `CPU · ${tn(d.threads ?? 1, '{n} core', '{n} cores')}${ms}`;
}

function CutStep({ input: i, saved, edit, cut, setCut, setMethod, info, tool, setTool }: { input: InputConfig; saved?: InputConfig; edit: Edit; cut: Cut; setCut: (p: Partial<Cut>) => void; setMethod: (m: Cut['method']) => void; info?: InputInfo; tool: Tool; setTool: (t: Tool) => void }) {
  const mode = modeOf(cut);
  const p = info?.people;
  const modes = [
    ['none', tc('cut', 'None'), Ban],
    ['ai', tc('cut', 'AI'), Sparkles],
    ['plate', tc('cut', 'Plate'), ScanLine],
  ] as const;
  const slider = (k: 'contour' | 'edge' | 'steady' | 'shift', label: string, min: number, max: number, show: (v: number) => string) => (
    <label className="tk2-sl">
      <span>{label}</span>
      <input type="range" min={min} max={max} step={1} value={cut[k]} aria-label={label} onChange={(e) => setCut({ [k]: Number(e.target.value) })} />
      <b>{show(cut[k])}</b>
      <button type="button" className={`tk-reset ${cut[k] !== CUT_DEFAULTS[k] ? 'on' : ''}`} title={t('Default value')} onClick={() => setCut({ [k]: CUT_DEFAULTS[k] })}>
        <RotateCcw size={11} />
      </button>
    </label>
  );
  // The one asked for cannot run: the built-in model meanwhile, and why (one line).
  const fetch = p?.fetch;
  const fallback = mode !== 'none' && p?.method === 'auto' && cut.method !== 'auto' && !!p.fallback;
  const device = i.image && mode !== 'none' ? deviceText(p) : null;
  // The built-in model by default (the finer one when AI is chosen).
  const model = cut.method === 'auto' ? 'MediaPipe · Apache-2.0' : MODELS[mode];
  return (
    <>
      <div className="tk2-modes">
        {modes.map(([m, label, Icon]) => (
          <button key={m} type="button" className={mode === m ? 'on' : ''} aria-pressed={mode === m} onClick={() => cut.method !== METHOD_OF[m] && setMethod(METHOD_OF[m])}>
            <Icon size={17} />
            {label}
          </button>
        ))}
      </div>
      {model && <div className="tk2-note">{model}</div>}
      {fetch?.state === 'coming' && <div className="tk2-note warn">{t('Downloading')} · {num(fetch.done * 100, 0)} %</div>}
      {fetch?.state === 'failed' && (
        <div className="tk2-note warn" title={fetch.error}>
          {t('Download failed')}
        </div>
      )}
      {fallback && !fetch && (
        <div className="tk2-note warn" title={t(p!.fallback!)}>
          {t('Automatic')} · {t(p!.fallback!)}
        </div>
      )}
      {mode === 'plate' && i.image && <Plate input={i} saved={saved} edit={edit} />}
      {mode !== 'none' && (
        <Fold label={t('Refine')}>
          {slider('contour', t('Contour'), -10, 10, (v) => signed(v, 'px'))}
          {slider('edge', tc('cut', 'Edge'), 0, 100, (v) => `${v} %`)}
          {slider('steady', t('Steadiness'), 0, 100, (v) => `${v} %`)}
          {slider('shift', tc('cut', 'Shift'), -3, 3, (v) => signed(v, tc('frames', 'fr.')))}
          <label>
            <span>{t('Compute')}</span>
            <div className="seg vs-seg">
              {(['auto', 'gpu', 'cpu'] as const).map((x) => (
                <button key={x} type="button" className={cut.processor === x ? 'on' : ''} title={x === 'auto' ? (device ?? undefined) : undefined} onClick={() => setCut({ processor: x })}>
                  {x === 'auto' ? t('Auto') : x.toUpperCase()}
                </button>
              ))}
            </div>
          </label>
          <Foreground cut={cut} setCut={setCut} items={p?.items ?? []} tool={tool} setTool={setTool} />
        </Fold>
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
  const setRange = (patch: Partial<ViscaCfg>) => edit((x) => void (x.visca = { ...viscaOf(x), ...patch }));
  // Driven only once switched on and saved.
  const driven = viscaOf(saved).on;
  if (!cover) return null;
  // The cell the camera looks at.
  const col = cam ? Math.floor(((cover.left - cam.pan) / (cover.left - cover.right)) * cover.cols) : -1;
  const row = cam ? Math.floor(((cover.top - cam.tilt) / (cover.top - cover.bottom)) * cover.rows) : -1;
  const here = col >= 0 && col < cover.cols && row >= 0 && row < cover.rows ? row * cover.cols + col : -1;
  return (
    <div className="tk2-plate">
      <div className="tk2-grid" style={{ gridTemplateColumns: `repeat(${cover.cols}, 1fr)` }}>
        {cover.cells.map((v, k) => (
          <i key={k} className={`${v >= 0.95 ? 'ok' : v > 0 ? 'part' : ''} ${k === here ? 'here' : ''}`} />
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

/** Who passes in front of the graphics: every person, or what was painted (the brush, the eraser, what they chose). */
function Foreground({ cut, setCut, items, tool, setTool }: { cut: Cut; setCut: (p: Partial<Cut>) => void; items: NonNullable<NonNullable<InputInfo['people']>['items']>; tool: Tool; setTool: (t: Tool) => void }) {
  const chosen = cut.foreground === 'chosen';
  const n = { person: 0, object: 0 };
  const remove = (gone: number[]) => {
    const left = cut.strokes.filter((_, k) => !gone.includes(k));
    // Only erasers left: nothing.
    setCut({ strokes: left.some((x) => !x.erase) ? left : [] });
  };
  const shown = items.filter((it) => it.strokes.some((k) => k < cut.strokes.length));
  return (
    <>
      <label>
        <span>{t('Foreground')}</span>
        <div className="seg vs-seg">
          {(['all', 'chosen'] as const).map((f) => (
            <button key={f} type="button" className={cut.foreground === f ? 'on' : ''} onClick={() => setCut({ foreground: f })}>
              {f === 'all' ? t('All the people') : t('My selection')}
            </button>
          ))}
        </div>
      </label>
      {chosen && (
        <>
          <div className="tk-tools">
            <div className="segmented tk-toolseg">
              <button className={!tool.erase ? 'on' : ''} title={`${t('Brush')} (B)`} onClick={() => setTool({ ...tool, erase: false })}>
                <Brush size={14} /> {t('Brush')}
              </button>
              <button className={tool.erase ? 'on' : ''} title={`${t('Eraser')} (E)`} onClick={() => setTool({ ...tool, erase: true })}>
                <Eraser size={14} /> {t('Eraser')}
              </button>
            </div>
            <input type="range" className="tk-size" min={10} max={120} step={1} value={Math.round(tool.size * 1280)} title={t('Size')} aria-label={t('Size')} onChange={(e) => setTool({ ...tool, size: Number(e.target.value) / 1280 })} />
          </div>
          <div className="tk-items">
            {shown.map((it) => {
              const person = it.kind === 'person';
              const k = ++n[it.kind];
              return (
                <div key={`${it.kind}-${it.strokes.join('.')}`} className="tk-zi">
                  <span>
                    {person ? <User size={13} /> : <Box size={13} />} {person ? t('Person {n}', { n: k }) : t('Object {n}', { n: k })}
                  </span>
                  <button className="icon-btn ghost" title={t('Remove')} onClick={() => remove(it.strokes)}>
                    <X size={12} />
                  </button>
                </div>
              );
            })}
          </div>
        </>
      )}
    </>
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
