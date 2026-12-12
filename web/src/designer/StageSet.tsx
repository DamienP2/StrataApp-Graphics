import { useEffect, useRef, useState } from 'react';
import { cameraAt, floorPoint, isBehind, lagOf, useCameras } from '../engine/tracking';
import { useFrameNow } from '../engine/frameClock';
import { useApp } from '../store';
import { t } from '../i18n';
import type { CameraSample, Template } from '../engine/types';
import { pictureShift, placeOnFloor, useTrackPreview } from './Tracking';

/*
 * The set on the Designer's stage: the camera's picture under the layers,
 * its people over the layers behind them, and the floor to click when a
 * layer is put on it. The pictures are the server's (`people.jpg`): the
 * camera's, and its people cut out; while the camera is simulated, the last
 * ones stay and move with it.
 */

/** The stage's camera on each frame: the simulated one, or the one received as the layers see it. */
function useStageCamera(id: string): CameraSample | undefined {
  const sim = useTrackPreview((s) => s.sim);
  const now = useFrameNow(!sim);
  const offset = useApp((s) => s.serverOffset);
  useCameras((s) => s.samples[id]);
  return sim ?? cameraAt(useCameras.getState().history[id], now + offset - lagOf(id));
}

/** A picture of the camera (`view`: its picture, or its people alone), asked again and again until `still`. */
export function usePicture(id: string, view: 'image' | 'people', still: boolean): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    if (still) return;
    const abort = new AbortController();
    let after: string | null = null;
    let shown: string | null = null;
    void (async () => {
      while (!abort.signal.aborted) {
        // Nothing to show there (no picture, nobody cut out): asked again later.
        let wait = document.hidden ? 1000 : 150;
        try {
          const q: URLSearchParams = new URLSearchParams({ view, ...(after ? { after } : {}) });
          const r: Response = await fetch(`/api/inputs/${encodeURIComponent(id)}/people.jpg?${q}`, { credentials: 'same-origin', signal: abort.signal, cache: 'no-store' });
          if (r.status === 200) {
            after = r.headers.get('x-frame');
            const next = URL.createObjectURL(await r.blob());
            const old = shown;
            shown = next;
            setUrl(next);
            if (old) setTimeout(() => URL.revokeObjectURL(old), 500);
          } else if (r.status !== 204) {
            setUrl(null);
            wait = 2000;
          }
        } catch {
          if (abort.signal.aborted) break;
        }
        await new Promise((res) => setTimeout(res, wait));
      }
    })();
    return () => abort.abort();
  }, [id, view, still]);
  return url;
}

/** While simulated: the picture kept moves as the simulated camera turns from where the real one was. */
function useShift(w: number, h: number, cam: CameraSample | undefined): React.CSSProperties {
  const rest = useTrackPreview((s) => s.rest);
  const sim = useTrackPreview((s) => s.sim);
  const m = sim && rest && cam ? pictureShift(rest, cam, w, h) : null;
  return m ? { transform: `translate(${m[0]}px, ${m[1]}px) scale(${m[2]})` } : {};
}

/** Under the layers: what the camera films (in the picture's pixels). */
export function StageCamera({ id, w, h }: { id: string; w: number; h: number }) {
  const sim = useTrackPreview((s) => !!s.sim);
  const url = usePicture(id, 'image', sim);
  const cam = useStageCamera(id);
  const shift = useShift(w, h, cam);
  if (!url) return null;
  return <img className="tpv-picture" src={url} alt="" draggable={false} style={{ width: w, height: h, ...shift }} />;
}

/** Over the layers behind the people: the people, cut out (only where those layers are). */
export function StagePeople({ id, w, h, template, scene }: { id: string; w: number; h: number; template: Template; scene: React.RefObject<HTMLDivElement | null> }) {
  const behind = template.layers.filter(isBehind).map((l) => l.id);
  const sim = useTrackPreview((s) => !!s.sim);
  const url = usePicture(id, 'people', sim || !behind.length);
  const cam = useStageCamera(id);
  const shift = useShift(w, h, cam);
  const wrap = useRef<HTMLDivElement>(null);
  const key = behind.join(',');
  // Each frame: the boxes of the layers behind, as the clip of the people.
  useEffect(() => {
    if (!behind.length) return;
    let raf = 0;
    const tick = () => {
      raf = requestAnimationFrame(tick);
      const el = wrap.current;
      const root = scene.current;
      if (!el || !root) return;
      const box = el.getBoundingClientRect();
      const k = box.width / w || 1;
      const rects: string[] = [];
      for (const lid of behind)
        for (const n of root.querySelectorAll<HTMLElement>(`[data-layer-id="${lid}"], [data-layer-id="${lid}"] [data-layer-id]`)) {
          const r = n.getBoundingClientRect();
          if (r.width <= 0 || r.height <= 0) continue;
          const x = (r.left - box.left) / k;
          const y = (r.top - box.top) / k;
          rects.push(`M${x} ${y}h${r.width / k}v${r.height / k}h${-r.width / k}Z`);
        }
      const path = rects.join('');
      el.style.clipPath = path ? `path('${path}')` : 'inset(100%)';
    };
    tick();
    return () => cancelAnimationFrame(raf);
  }, [key, w, scene]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!url || !behind.length) return null;
  return (
    <div ref={wrap} className="tpv-people" style={{ width: w, height: h }}>
      <img className="tpv-picture" src={url} alt="" draggable={false} style={{ width: w, height: h, ...shift }} />
    </div>
  );
}

/** The floor's lines, every metre, this far around the camera (m). */
const REACH = 15;

/** The floor as the camera sees it: lines every metre (polylines, the picture's pixels). */
function floorLines(cam: CameraSample, w: number, h: number): string[] {
  const out: string[] = [];
  const line = (at: (k: number) => [number, number]) => {
    const pts: string[] = [];
    for (let i = 0; i <= 40; i++) {
      const [x, y] = at(i / 40);
      const p = floorPoint(cam, w, h, x, y);
      if (p && p[0] > -w && p[0] < 2 * w && p[1] > -h && p[1] < 2 * h) pts.push(`${p[0].toFixed(1)},${p[1].toFixed(1)}`);
      else if (pts.length > 1) {
        out.push(pts.join(' '));
        pts.length = 0;
      } else pts.length = 0;
    }
    if (pts.length > 1) out.push(pts.join(' '));
  };
  for (let m = -REACH; m <= REACH; m++) {
    line((k) => [m, -REACH + 2 * REACH * k]);
    line((k) => [-REACH + 2 * REACH * k, m]);
  }
  return out;
}

/** The floor, in perspective, to click: the layer being placed goes there. */
export function StageFloor({ id, w, h, scale }: { id: string; w: number; h: number; scale: number }) {
  const placing = useTrackPreview((s) => s.placing);
  const cam = useStageCamera(id);
  // Esc: not placed.
  useEffect(() => {
    if (!placing) return;
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && (e.preventDefault(), useTrackPreview.setState({ placing: null }));
    window.addEventListener('keydown', esc, true);
    return () => window.removeEventListener('keydown', esc, true);
  }, [placing]);
  if (!placing || !cam) return null;
  const click = (e: React.PointerEvent<HTMLDivElement>) => {
    e.stopPropagation();
    e.preventDefault();
    const r = e.currentTarget.getBoundingClientRect();
    const x = (e.clientX - r.left) / scale;
    const y = (e.clientY - r.top) / scale;
    // Where the camera looks at the click (the simulated one as it is now).
    const now = useTrackPreview.getState().sim ?? cam;
    if (placeOnFloor(placing, now, x, y, w, h)) useTrackPreview.setState({ placing: null });
  };
  return (
    <div className="tpv-floor" style={{ width: w * scale, height: h * scale }} onPointerDown={click}>
      <svg viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none">
        {floorLines(cam, w, h).map((pts, i) => (
          <polyline key={i} points={pts} />
        ))}
      </svg>
      <span className="tpv-hint">{t('Click the floor')}</span>
    </div>
  );
}
