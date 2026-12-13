// A channel's frames on their way out (GET /api/v1/{channel}/status, `health.frames`):
// render time, frames rendered late, sent, repeated, skipped, how late they are written.
import { useEffect, useState } from 'react';
import { api } from '../store';
import { t } from '../i18n';
import { num } from '../perf/format';

interface Frames {
  rendered: number;
  renderedLate: number;
  renderP50Us: number | null;
  renderP99Us: number | null;
  sent: number;
  repeated: number;
  skipped: number;
  outLateP50Us: number | null;
  outLateP99Us: number | null;
}

const ms = (us: number | null) => (us == null ? '–' : `${num(us / 1000, 1)} ms`);
const pair = (a: number | null, b: number | null) => `p50 ${ms(a)} · p99 ${ms(b)}`;

export function FrameCounts({ channel }: { channel: string }) {
  const [f, setF] = useState<Frames | null>(null);
  useEffect(() => {
    let on = true;
    const poll = () =>
      api<{ health: { frames: Frames } }>('GET', `/api/v1/${encodeURIComponent(channel)}/status`)
        .then((s) => on && setF(s.health.frames))
        .catch(() => {});
    void poll();
    const h = setInterval(() => document.hidden || void poll(), 2000);
    return () => {
      on = false;
      clearInterval(h);
    };
  }, [channel]);
  if (!f) return null;
  const rows: [string, string][] = [
    [t('Render time'), pair(f.renderP50Us, f.renderP99Us)],
    [t('Frames rendered'), `${num(f.rendered)} · ${t('{n} late', { n: num(f.renderedLate) })}`],
    [t('Frames sent'), num(f.sent)],
    [t('Frames repeated'), num(f.repeated)],
    [t('Frames skipped'), num(f.skipped)],
    [t('Output delay'), pair(f.outLateP50Us, f.outLateP99Us)],
  ];
  return (
    <>
      {rows.map(([k, v]) => (
        <div key={k} className="set-field">
          <span className="set-label">{k}</span>
          <span style={{ fontVariantNumeric: 'tabular-nums' }}>{v}</span>
        </div>
      ))}
    </>
  );
}
