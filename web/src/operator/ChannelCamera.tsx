import { AlertTriangle, Crosshair, Users, Video } from 'lucide-react';
import { useEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { cameraAt, isBehind, lagOf, useCameras } from '../engine/tracking';
import { can, useApp, type Live } from '../store';
import { t, tc, tn } from '../i18n';
import { Dropdown, type DropOption } from '../ui/Dropdown';
import { confirmDialog } from '../ui/dialogs';
import { navigate } from '../router';
import { usePicture } from '../designer/StageSet';
import type { CameraSample, ChannelInfo, Command, Project } from '../engine/types';
import type { InputInfo } from '../outputs/types';

/*
 * The channel's camera in the Operator: which one, how it goes (its
 * tracking, its picture, its cut out, the delay set at the mixer), its
 * tracking and its cut out cut or put back (a state of the channel, never
 * the delay), another camera among those allowed, and one alert at a time.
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
  /** None: no layer behind the people in the project (no cut out to drive). */
  cut?: Tone;
  method?: string;
  delay?: number;
  need?: number;
  /** The worst, alone. */
  alert?: string;
  /** No people now (cut by the operator, or its picture lost): the layers behind them do as each says. */
  cutOff: boolean;
}

const methodLabel = (m?: string) => (m === 'fine' ? tc('cut', 'AI') : m === 'plate' ? tc('cut', 'Plate') : m === 'none' ? tc('cut', 'None') : m ? t('Auto') : undefined);

/** The channel's camera now: the one the operator chose among those allowed, else the one set. */
export const cameraOf = (info: ChannelInfo | undefined, live: Live | undefined) => {
  const chosen = live?.state.camera;
  return chosen && (chosen === info?.camera || info?.cameras?.includes(chosen)) ? chosen : info?.camera;
};

/** The cameras the operator may choose for the channel. */
const allowedOf = (info: ChannelInfo, now: string) => [...new Set([...(info.camera ? [info.camera] : []), ...(info.cameras ?? []), now])];

export function camState(id: string, all: InputInfo[], live: Live | undefined, project: Project | null | undefined): CamState {
  const info = all.find((i) => i.id === id);
  const alerts = info?.alerts ?? [];
  const pic = info?.image ? all.find((i) => i.id === info.image) : undefined;
  const st = live?.state;
  const image: Tone = !info?.image ? 'idle' : pic?.live && !alerts.includes('picture') ? 'ok' : 'warn';
  const tracking: Tone = st?.trackingOff ? 'off' : alerts.includes('tracking') ? 'warn' : info?.live ? 'ok' : 'idle';
  const behindIn = (tid: string) => !!project?.templates.find((x) => x.id === tid)?.layers.some(isBehind);
  // The cut out only matters to the layers behind the people: in the project, then on air.
  const hasBehind = !!project?.templates.some((x) => x.layers.some(isBehind));
  const onAir = Object.values(st?.layers ?? {}).some((item) => behindIn(item.templateId));
  // Without a picture, nobody to find: waiting too.
  const cut: Tone | undefined = !hasBehind ? undefined : st?.cutOff ? 'off' : !onAir || image === 'idle' ? 'idle' : image === 'warn' || alerts.includes('cut') ? 'warn' : 'ok';
  const delay = info?.mixerDelay;
  const need = info?.mixerNeed;
  const short = delay != null && need != null && delay < need;
  const alert =
    image === 'warn' ? t('Picture lost')
    : tracking === 'warn' ? t('Tracking lost')
    : short ? t('Delay {set} < {need}', { set: delay, need })
    : cut === 'warn' ? t('Cut out fallback')
    : undefined;
  return { name: info?.name ?? id, image, tracking, cut, method: methodLabel(info?.people?.method), delay, need, alert, cutOff: !!st?.cutOff || image === 'warn' };
}

/** The channel's camera, how it goes, and the pose its graphics stay at while its tracking is cut. */
export function useChannelCamera(channel: ChannelInfo | undefined, live: Live | undefined, project: Project | null | undefined): { id?: string; state?: CamState; frozen: CameraSample | null } {
  const all = useStatus();
  const id = cameraOf(channel, live);
  const frozen = useFrozen(id, !!live?.state.trackingOff);
  return { id, state: id ? camState(id, all, live, project) : undefined, frozen };
}

/** The alert of each channel with a camera (the list of outputs; drawn again with the cameras' status, not on each frame). */
export function useCameraAlerts(channels: ChannelInfo[]): Record<string, string> {
  const all = useStatus();
  const live = useApp.getState().live;
  const out: Record<string, string> = {};
  for (const c of channels) {
    const id = cameraOf(c, live[c.id]);
    if (!id) continue;
    const a = camState(id, all, live[c.id], null).alert;
    if (a) out[c.id] = a;
  }
  return out;
}

// ------------------------------------------------------------------- bar --

const TONE: Record<Tone, string> = { ok: 'On', warn: 'Fault', off: 'Cut', idle: 'Waiting' };
const toneText = (tone: Tone) => tc('opcam', TONE[tone]);

/** Under « On air »: the camera, its two switches, its delay, its alert. */
export function CameraBar({ channel, live, project, operate, command }: { channel: ChannelInfo; live: Live | undefined; project: Project; operate: boolean; command: (c: Command) => void }) {
  const all = useStatus();
  const admin = useApp((s) => can.admin(s.auth?.user));
  const id = cameraOf(channel, live);
  if (!id) return null;
  const s = camState(id, all, live, project);
  const allowed = allowedOf(channel, id);
  const options: DropOption<string>[] = allowed.map((cid) => {
    const c = camState(cid, all, live, project);
    return {
      value: cid,
      label: c.name,
      icon: <Video size={14} className={`opc-ico ${c.image}`} />,
      sub: (cid === id ? c.alert : undefined) ?? [c.method, c.delay != null ? tn(c.delay, '{n} frame', '{n} frames') : ''].filter(Boolean).join(' · '),
    };
  });
  // Another camera with graphics on air: confirmed (its layers fixed to the set move).
  const onAir = Object.keys(live?.state.layers ?? {}).length;
  const pick = async (cid: string) => {
    if (cid === id) return;
    const name = all.find((i) => i.id === cid)?.name ?? cid;
    if (onAir && !(await confirmDialog({ title: t('Switch to {camera}?', { camera: name }), message: tn(onAir, '{n} graphic is on air.', '{n} graphics are on air.'), confirm: tc('opcam', 'Switch') }))) return;
    command({ action: 'camera', camera: cid });
  };
  const toggle = (what: 'tracking' | 'cut', tone: Tone, icon: React.ReactNode, label: string) => (
    <button className={`opc-tog ${tone}`} aria-pressed={tone !== 'off'} disabled={!operate} title={`${label} · ${toneText(tone)}`} onClick={() => command({ action: what, on: tone === 'off' })}>
      {icon}
      <span>{label}</span>
      <span className={`opc-dot ${tone}`} />
    </button>
  );
  return (
    <div className="opc-bar">
      {allowed.length > 1 && operate ? (
        <Dropdown value={id} options={options} title={`${tc('trkview', 'Picture')} · ${toneText(s.image)}`} className="opc-cam" onChange={(v) => void pick(v)} />
      ) : (
        <span className="opc-cam opc-one" title={`${tc('trkview', 'Picture')} · ${toneText(s.image)}`}>
          <Video size={14} className={`opc-ico ${s.image}`} />
          {s.name}
        </span>
      )}
      {toggle('tracking', s.tracking, <Crosshair size={14} />, tc('opcam', 'Tracking'))}
      {s.cut && toggle('cut', s.cut, <Users size={14} />, tc('opcam', 'Cut out'))}
      {s.cut && s.method && <span className="opc-note">{s.method}</span>}
      <span className="spacer" />
      {s.delay != null && (
        <span className={`opc-delay ${s.need != null && s.delay < s.need ? 'warn' : ''}`} title={t('Delay at the mixer')}>
          {tn(s.delay, '{n} frame', '{n} frames')}
        </span>
      )}
      {s.alert && (
        <button className="opc-alert" disabled={!admin} title={admin ? t('Camera settings') : undefined} onClick={() => navigate(`/tracking/${encodeURIComponent(id)}`)}>
          <AlertTriangle size={14} />
          {s.alert}
        </button>
      )}
    </div>
  );
}

// --------------------------------------------------------------- monitor --

/** The pose the graphics stay at while the tracking is cut (taken when it is seen cut). */
function useFrozen(id: string | undefined, off: boolean): CameraSample | null {
  const offset = useApp((s) => s.serverOffset);
  return useMemo(() => (off && id ? (cameraAt(useCameras.getState().history[id], Date.now() + offset - lagOf(id)) ?? null) : null), [id, off]); // eslint-disable-line react-hooks/exhaustive-deps
}

/** Under the graphics: what the camera films. */
export function MonitorPicture({ id, w, h }: { id: string; w: number; h: number }) {
  const url = usePicture(id, 'image', false);
  if (!url) return null;
  return <img className="opc-picture" src={url} alt="" draggable={false} style={{ width: w, height: h }} />;
}

/** Over the graphics behind them: the people, where those graphics are. */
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
      for (const n of root.querySelectorAll<HTMLElement>('[data-behind], [data-behind] *')) {
        const r = n.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) continue;
        rects.push(`M${(r.left - box.left) / k} ${(r.top - box.top) / k}h${r.width / k}v${r.height / k}h${-r.width / k}Z`);
      }
      const path = rects.join('');
      el.style.clipPath = path ? `path('${path}')` : 'inset(100%)';
    };
    tick();
    return () => cancelAnimationFrame(raf);
  }, [w, scene, url]);
  if (!url) return null;
  return (
    <div ref={wrap} className="opc-people" style={{ width: w, height: h }}>
      <img className="opc-picture" src={url} alt="" draggable={false} style={{ width: w, height: h }} />
    </div>
  );
}
