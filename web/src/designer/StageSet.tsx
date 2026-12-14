import { useEffect, useRef, useState } from 'react';

/*
 * The template's camera on the Designer's stage (Caméra en fond): its
 * picture under the template, its people over it when its mask is on. The
 * pictures are the server's (`people.jpg`): the camera's, and its people
 * cut out.
 */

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

/** Under the template: what its camera films. */
export function StageCamera({ id, w, h }: { id: string; w: number; h: number }) {
  const url = usePicture(id, 'image', false);
  if (!url) return null;
  return <img className="tpv-picture" src={url} alt="" draggable={false} style={{ width: w, height: h }} />;
}

/** Over the template with its mask on: the people, cut out (only where its layers are). */
export function StagePeople({ id, w, h, scene }: { id: string; w: number; h: number; scene: React.RefObject<HTMLDivElement | null> }) {
  const url = usePicture(id, 'people', false);
  const wrap = useRef<HTMLDivElement>(null);
  // Each frame: the boxes of its layers, as the clip of the people.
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
      for (const n of root.querySelectorAll<HTMLElement>('[data-layer-id]')) {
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
    <div ref={wrap} className="tpv-people" style={{ width: w, height: h }}>
      <img className="tpv-picture" src={url} alt="" draggable={false} style={{ width: w, height: h }} />
    </div>
  );
}
