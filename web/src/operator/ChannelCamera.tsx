import { Crosshair, Eye, EyeOff, Users } from 'lucide-react';
import { useEffect, useRef, useSyncExternalStore } from 'react';
import { cameraOf, maskedBy, trackedBy } from '../engine/tracking';
import { useApp, type Live } from '../store';
import { t, tc } from '../i18n';
import { busItems } from '../engine/buses';
import { usePicture } from '../designer/StageSet';
import type { ChannelInfo, PlayoutItem, Project, Template } from '../engine/types';
import type { InputInfo } from '../outputs/types';

/*
 * The cameras in the Operator: each template has its own (Designer ›
 * template › Caméra), fixed to the set it films (Tracking) and cut where it
 * sees people (Masque). Each zone (Preview, On air) has those two keys: the
 * Preview's say what the graphic goes on air with, On air's act live. One
 * of them on: the zone shows the template's camera under it (the
 * interface's, never the output's), unless hidden.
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

/** A camera's trouble, the worst alone. */
function alertOf(id: string, all: InputInfo[]): string | undefined {
  const info = all.find((i) => i.id === id);
  const alerts = info?.alerts ?? [];
  const pic = info?.image ? all.find((i) => i.id === info.image) : undefined;
  const delay = info?.mixerDelay;
  const need = info?.mixerNeed;
  if (info?.image && (!pic?.live || alerts.includes('picture'))) return t('Picture lost');
  if (alerts.includes('tracking')) return t('Tracking lost');
  if (delay != null && need != null && delay < need) return t('Delay {set} < {need}', { set: delay, need });
  if (alerts.includes('cut')) return t('Cut out fallback');
  return undefined;
}

/** The cameras of the graphics on air (the last taken first). */
export function camerasOnAir(project: Project | null | undefined, live: Live | undefined): string[] {
  const items = busItems(live?.state.layers ?? {}, 0).sort(([la, a], [lb, b]) => (a.age ?? 0) - (b.age ?? 0) || Number(lb) - Number(la));
  return [...new Set(items.map(([, it]) => cameraOf(project?.templates.find((x) => x.id === it.templateId))).filter((c): c is string => !!c))];
}

/** The alert of each channel with a camera on air (the list of outputs). */
export function useCameraAlerts(channels: ChannelInfo[]): Record<string, string> {
  const all = useStatus();
  const { live, full } = useApp.getState();
  const out: Record<string, string> = {};
  for (const c of channels) {
    const project = c.projectId ? full[c.projectId] : undefined;
    for (const id of camerasOnAir(project, live[c.id])) {
      const a = alertOf(id, all);
      if (a) {
        out[c.id] = a;
        break;
      }
    }
  }
  return out;
}

// ------------------------------------------------------------------ zone --

/** A zone's graphics: their templates and what the operator cut of their cameras. */
export interface ZoneGraphic {
  template: Template;
  item: Pick<PlayoutItem, 'noTracking' | 'noMask'>;
}

/** What a zone's keys say: each used by one of its graphics or not, on (for one of them) or not; the camera it shows. */
export function zoneCamera(graphics: ZoneGraphic[]) {
  const tracked = graphics.filter((g) => trackedBy(g.template));
  const masked = graphics.filter((g) => maskedBy(g.template));
  const tracking = tracked.some((g) => !g.item.noTracking);
  const mask = masked.some((g) => !g.item.noMask);
  const on = graphics.find((g) => (trackedBy(g.template) && !g.item.noTracking) || (maskedBy(g.template) && !g.item.noMask));
  return { usesTracking: tracked.length > 0, usesMask: masked.length > 0, tracking, mask, camera: on ? cameraOf(on.template) : undefined };
}

/** Under a zone's monitor: Tracking, Masque, and the camera shown or not. */
export function ZoneKeys({ graphics, onTracking, onMask, shown, onShown, disabled }: { graphics: ZoneGraphic[]; onTracking: (on: boolean) => void; onMask: (on: boolean) => void; shown: boolean; onShown: (on: boolean) => void; disabled?: boolean }) {
  const all = useStatus();
  const z = zoneCamera(graphics);
  const alert = z.camera ? alertOf(z.camera, all) : undefined;
  const key = (on: boolean, uses: boolean, icon: React.ReactNode, label: string, flip: () => void) => (
    <button className={`opc-key ${uses && on ? (alert ? 'warn' : 'ok') : 'off'}`} aria-pressed={uses && on} disabled={!uses || disabled} title={uses && on && alert ? alert : undefined} onClick={flip}>
      <span className="opc-key-top">
        {icon}
        <i className={`opc-dot ${uses && on ? (alert ? 'warn' : 'ok') : 'idle'}`} />
      </span>
      <span className="opc-key-label">{label}</span>
    </button>
  );
  return (
    <div className="opc-keys">
      {key(z.tracking, z.usesTracking, <Crosshair size={14} />, tc('trk', 'Tracking'), () => onTracking(!z.tracking))}
      {key(z.mask, z.usesMask, <Users size={14} />, tc('trk', 'Mask'), () => onMask(!z.mask))}
      <span className="spacer" />
      {(z.tracking || z.mask) && (
        <button className={`opc-show ${shown ? 'on' : ''}`} aria-pressed={shown} title={shown ? tc('trk', 'Hide the camera') : tc('trk', 'Show the camera')} onClick={() => onShown(!shown)}>
          {shown ? <Eye size={14} /> : <EyeOff size={14} />}
        </button>
      )}
    </div>
  );
}

// --------------------------------------------------------------- monitor --

/** Under the graphics: what the camera films. */
export function MonitorPicture({ id, w, h }: { id: string; w: number; h: number }) {
  const url = usePicture(id, 'image', false);
  if (!url) return null;
  return <img className="opc-picture" src={url} alt="" draggable={false} style={{ width: w, height: h }} />;
}

/** Over the graphics with their mask on: the people, where those graphics of this camera are. */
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
      for (const n of root.querySelectorAll<HTMLElement>(`[data-mask="${CSS.escape(id)}"] *`)) {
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
