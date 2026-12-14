import { AlertTriangle, Crosshair, Eye, EyeOff, Users, Video, VideoOff } from 'lucide-react';
import { useEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { cameraAt, cameraOf, isBehind, lagOf, useCameras } from '../engine/tracking';
import { can, useApp, type Live } from '../store';
import { t, tc, tn } from '../i18n';
import { busItems } from '../engine/buses';
import { navigate } from '../router';
import { usePicture } from '../designer/StageSet';
import type { CameraSample, ChannelInfo, Command, Project } from '../engine/types';
import type { InputInfo } from '../outputs/types';

/*
 * The camera in the Operator: the project's (Designer › All templates ›
 * Tracking; its tracking off: nothing of it here), how it goes (its tracking, its
 * picture, its cut out, the delay set at the mixer), the tracking and the
 * cut out cut or put back (a state of the channel, never the delay), and
 * one alert at a time. No camera is chosen here.
 */

// ---------------------------------------------------------------- status --

let status: InputInfo[] = [];
let statusText = '';
let users = 0;
let timer: ReturnType<typeof setInterval> | null = null;
const subs = new Set<() => void>();

async function poll() {
  try {
    const r = await fetch('/api/inputs', { credentials: 'same-origin' });
    if (!r.ok) return;
    const text = await r.text();
    if (text === statusText) return;
    statusText = text;
    status = JSON.parse(text) as InputInfo[];
    subs.forEach((f) => f());
  } catch {
    /* offline */
  }
}

/** The inputs, tracked cameras included (every 2 s while shown, one request for the whole page). */
function useStatus(): InputInfo[] {
  useEffect(() => {
    if (users++ === 0) {
      void poll();
      timer = setInterval(() => document.hidden || void poll(), 2000);
    }
    return () => {
      if (--users === 0 && timer) {
        clearInterval(timer);
        timer = null;
      }
    };
  }, []);
  return useSyncExternalStore(
    (f) => (subs.add(f), () => subs.delete(f)),
    () => status,
  );
}

// ----------------------------------------------------------------- state --

/** On, failing, cut by the operator, waiting (nothing to do now). */
type Tone = 'ok' | 'warn' | 'off' | 'idle';

export interface CamState {
  name: string;
  image: Tone;
  tracking: Tone;
  /** None: no layer behind the people in the templates of this camera (no cut out to drive). */
  cut?: Tone;
  method?: string;
  delay?: number;
  need?: number;
  /** The worst, alone. */
  alert?: string;
  /** No people now (cut by the operator, or its picture lost): the layers behind them do as each says. */
  cutOff: boolean;
}

const methodLabel = (m?: string) => (m === 'fine' ? tc('cut', 'Fine AI') : m === 'plate' ? tc('cut', 'Plate') : m === 'none' ? tc('cut', 'None') : m ? t('Automatic') : undefined);

/** The camera a template follows: the project's (Designer › All templates), or its own; none while the project's tracking is off. */
export const cameraOfTemplate = (project: Project | null | undefined, templateId: string) => cameraOf(project, project?.templates.find((x) => x.id === templateId));

/**
 * The camera of the graphics on air (the antenne): the project's, while
 * one is on air (none while the project's tracking is off).
 */
export function camerasOnAir(project: Project | null | undefined, live: Live | undefined): string[] {
  const items = busItems(live?.state.layers ?? {}, 0).sort(([la, a], [lb, b]) => (a.age ?? 0) - (b.age ?? 0) || Number(lb) - Number(la));
  return [...new Set(items.map(([, it]) => cameraOfTemplate(project, it.templateId)).filter((c): c is string => !!c))];
}

export function camState(id: string, all: InputInfo[], live: Live | undefined, project: Project | null | undefined): CamState {
  const info = all.find((i) => i.id === id);
  const alerts = info?.alerts ?? [];
  const pic = info?.image ? all.find((i) => i.id === info.image) : undefined;
  const st = live?.state;
  const image: Tone = !info?.image ? 'idle' : pic?.live && !alerts.includes('picture') ? 'ok' : 'warn';
  const tracking: Tone = st?.trackingOff ? 'off' : alerts.includes('tracking') ? 'warn' : info?.live ? 'ok' : 'idle';
  // The cut out only matters to the layers behind the people of the templates of this camera: in the project, then on air.
  const mine = project?.templates.filter((x) => cameraOf(project, x) === id) ?? [];
  const hasBehind = mine.some((x) => x.layers.some(isBehind));
  const onAir = busItems(st?.layers ?? {}, 0).some(([, item]) => mine.some((x) => x.id === item.templateId && x.layers.some(isBehind)));
  // Without a picture, nobody to find: waiting too.
  // The camera's cut out (Cameras › Mask); none: no key.
  const cutting = !!info?.cut && info.cut !== 'none';
  const cut: Tone | undefined = !cutting ? undefined : !hasBehind ? 'idle' : st?.cutOff ? 'off' : !onAir || image === 'idle' ? 'idle' : image === 'warn' || alerts.includes('cut') ? 'warn' : 'ok';
  const delay = info?.mixerDelay;
  const need = info?.mixerNeed;
  const short = delay != null && need != null && delay < need;
  const alert =
    image === 'warn' ? t('Picture lost')
    : tracking === 'warn' ? t('Tracking lost')
    : short ? t('Delay {set} < {need}', { set: delay, need })
    : cut === 'warn' ? t('Cut out fallback')
    : undefined;
  return { name: info?.name ?? id, image, tracking, cut, method: methodLabel(info?.cut), delay, need, alert, cutOff: !!st?.cutOff || image === 'warn' || info?.cut === 'none' };
}

/**
 * The cameras of the channel now: those of its graphics on air (`ids`, the
 * last taken first), the one its monitor shows (that one, else the camera
 * of the graphic about to be taken, `next`), how it goes, and by camera the
 * pose its graphics stay at while the tracking is cut and whether its cut
 * out is off.
 */
export function useChannelCamera(live: Live | undefined, project: Project | null | undefined, next?: string): { id?: string; ids: string[]; state?: CamState; frozen: Record<string, CameraSample> | null; cutOff: Record<string, boolean> } {
  const all = useStatus();
  const ids = camerasOnAir(project, live);
  const id = ids[0] ?? (next ? cameraOfTemplate(project, next) : undefined);
  const frozen = useFrozen(ids, !!live?.state.trackingOff);
  const cutOff = Object.fromEntries((project?.templates ?? []).map((x) => cameraOf(project, x)).filter((c): c is string => !!c).map((c) => [c, camState(c, all, live, project).cutOff]));
  return { id, ids, state: id ? camState(id, all, live, project) : undefined, frozen, cutOff };
}

/** The alert of each channel with a camera on air (the list of outputs; drawn again with the cameras' status, not on each frame). */
export function useCameraAlerts(channels: ChannelInfo[]): Record<string, string> {
  const all = useStatus();
  const { live, full } = useApp.getState();
  const out: Record<string, string> = {};
  for (const c of channels) {
    const project = c.projectId ? full[c.projectId] : undefined;
    for (const id of camerasOnAir(project, live[c.id])) {
      const a = camState(id, all, live[c.id], project).alert;
      if (a) {
        out[c.id] = a;
        break;
      }
    }
  }
  return out;
}

// ------------------------------------------------------------------- bar --

const TONE: Record<Tone, string> = { ok: 'On', warn: 'Fault', off: 'Cut', idle: 'Waiting' };
const toneText = (tone: Tone) => tc('opcam', TONE[tone]);

/**
 * Under a monitor. « On air »: the camera of the graphics on air, the
 * tracking and the cut out cut or put back on the antenne, the delay, one
 * alert. Both monitors: « Display », the camera, its tracking and its cut
 * out shown in this monitor or not (the antenne does not change).
 */
export function MonitorKeys({ live, project, ids, next, shown: display, onShown, onAir, operate = false, command }: { live: Live | undefined; project: Project; ids: string[]; next?: string; shown: boolean; onShown: (v: boolean) => void; onAir?: boolean; operate?: boolean; command?: (c: Command) => void }) {
  const all = useStatus();
  const admin = useApp((s) => can.admin(s.auth?.user));
  const nextCam = next ? cameraOfTemplate(project, next) : undefined;
  const shown = ids.length ? ids : nextCam ? [nextCam] : [];
  const waiting = !ids.length;
  const id = shown[0];
  const s = id ? camState(id, all, live, project) : undefined;
  const alerted = onAir ? ids.map((c) => ({ id: c, alert: camState(c, all, live, project).alert })).find((x) => x.alert) : undefined;
  const states = ids.map((c) => camState(c, all, live, project));
  const tracking: Tone = !s ? 'idle' : live?.state.trackingOff ? 'off' : waiting ? 'idle' : states.some((x) => x.tracking === 'warn') ? 'warn' : 'ok';
  const cuts = states.map((x) => x.cut).filter((x): x is Tone => !!x);
  // The cut out key: only when a camera shown cuts the people out.
  const anyCut = !!s?.cut || cuts.length > 0;
  const cut: Tone | undefined = !anyCut ? undefined : live?.state.cutOff ? 'off' : cuts.includes('warn') ? 'warn' : cuts.includes('ok') ? 'ok' : 'idle';
  return (
    <div className="opc-keys">
      {onAir && command && (
        <>
          <span className={`opc-cam opc-one ${waiting || !s ? 'idle' : ''}`}>
            {s ? <Video size={14} className={`opc-ico ${waiting ? 'idle' : s.image}`} /> : <VideoOff size={14} className="opc-ico idle" />}
            {s ? s.name : t('No camera')}
            {shown.length > 1 && <em className="opc-key-more">+{shown.length - 1}</em>}
          </span>
          <ControlKey tone={tracking} pressed={tracking !== 'off'} disabled={!operate || !s} icon={<Crosshair size={14} />} label={tc('opcam', 'Tracking')} onClick={() => command({ action: 'tracking', on: tracking === 'off' })} />
          {cut && <ControlKey tone={cut} pressed={cut !== 'off'} disabled={!operate} icon={<Users size={14} />} label={tc('opcam', 'Cut out')} onClick={() => command({ action: 'cut', on: cut === 'off' })} />}
          {cut && s?.method && !waiting && shown.length < 2 && <span className="opc-note">{s.method}</span>}
        </>
      )}
      <span className="spacer" />
      {onAir && s?.delay != null && !waiting && shown.length < 2 && (
        <span className={`opc-delay ${s.need != null && s.delay < s.need ? 'warn' : ''}`} title={t('Delay at the mixer')}>
          {tn(s.delay, '{n} frame', '{n} frames')}
        </span>
      )}
      {alerted && (
        <button className="opc-alert" disabled={!admin} title={admin ? t('Camera settings') : undefined} onClick={() => navigate(`/cameras/${encodeURIComponent(alerted.id)}`)}>
          <AlertTriangle size={14} />
          {ids.length > 1 ? `${camState(alerted.id, all, live, project).name} · ${alerted.alert}` : alerted.alert}
        </button>
      )}
      <button className={`opc-show ${display ? 'on' : ''}`} aria-pressed={display} disabled={!s} title={tc('opcam', 'Display')} onClick={() => onShown(!display)}>
        {display ? <Eye size={14} /> : <EyeOff size={14} />}
        <span>{tc('opcam', 'Display')}</span>
      </button>
    </div>
  );
}

/** A control key: icon and LED on top, its name under. */
function ControlKey({ tone, pressed, disabled, icon, label, more = 0, onClick }: { tone: Tone | 'dim'; pressed: boolean; disabled?: boolean; icon: React.ReactNode; label: string; more?: number; onClick: () => void }) {
  return (
    <button className={`opc-key ${tone}`} aria-pressed={pressed} disabled={disabled} title={tone === 'dim' ? label : `${label} · ${toneText(tone)}`} onClick={onClick}>
      <span className="opc-key-top">
        {icon}
        {more > 0 && <em className="opc-key-more">+{more}</em>}
        <i className={`opc-dot ${tone === 'dim' ? 'idle' : tone}`} />
      </span>
      <span className="opc-key-label">{label}</span>
    </button>
  );
}

// --------------------------------------------------------------- monitor --

/** By camera on air, the pose its graphics stay at while the tracking is cut (taken when it is seen cut). */
function useFrozen(ids: string[], off: boolean): Record<string, CameraSample> | null {
  const offset = useApp((s) => s.serverOffset);
  const key = ids.join(',');
  return useMemo(() => {
    if (!off || !key) return null;
    const out: Record<string, CameraSample> = {};
    for (const id of key.split(',')) {
      const cam = cameraAt(useCameras.getState().history[id], Date.now() + offset - lagOf(id));
      if (cam) out[id] = cam;
    }
    return out;
  }, [key, off]); // eslint-disable-line react-hooks/exhaustive-deps
}

/** Under the graphics: what the camera films. */
export function MonitorPicture({ id, w, h }: { id: string; w: number; h: number }) {
  const url = usePicture(id, 'image', false);
  if (!url) return null;
  return <img className="opc-picture" src={url} alt="" draggable={false} style={{ width: w, height: h }} />;
}

/** Over the graphics behind them: the people, where those graphics of this camera are. */
export function MonitorPeople({ id, w, h, scene }: { id: string; w: number; h: number; scene: React.RefObject<HTMLDivElement | null> }) {
  const url = usePicture(id, 'people', false);
  const wrap = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!url) return;
    let raf = 0;
    const tick = () => {
      raf = requestAnimationFrame(tick);
      const el = wrap.current;
      const root = scene.current;
      if (!el || !root) return;
      const box = el.getBoundingClientRect();
      const k = box.width / w || 1;
      const rects: string[] = [];
      for (const n of root.querySelectorAll<HTMLElement>(`[data-cam="${CSS.escape(id)}"] [data-behind], [data-cam="${CSS.escape(id)}"] [data-behind] *`)) {
        const r = n.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) continue;
        rects.push(`M${(r.left - box.left) / k} ${(r.top - box.top) / k}h${r.width / k}v${r.height / k}h${-r.width / k}Z`);
      }
      const path = rects.join('');
      el.style.clipPath = path ? `path('${path}')` : 'inset(100%)';
    };
    tick();
    return () => cancelAnimationFrame(raf);
  }, [w, scene, url, id]);
  if (!url) return null;
  return (
    <div ref={wrap} className="opc-people" style={{ width: w, height: h }}>
      <img className="opc-picture" src={url} alt="" draggable={false} style={{ width: w, height: h }} />
    </div>
  );
}
