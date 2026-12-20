// A channel's frames on their way out (GET /api/channels/{channel}/status, `health.frames`):
// render time (and its histogram), frames rendered late, sent, repeated, slipped, skipped, the queue
// rendered ahead, how late they are written; and the test pattern over its outputs.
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
  slipped: number;
  queue: number;
  renderHistogramMs: number[];
  renderHistogram: number[];
  writeOffset: number | null;
  writeOffsetMax: number | null;
  testPattern: boolean;
}

const ms = (us: number | null) => (us == null ? '–' : `${num(us / 1000, 1)} ms`);
const pair = (a: number | null, b: number | null) => `p50 ${ms(a)} · p99 ${ms(b)}`;

export function FrameCounts({ channel, admin }: { channel: string; admin?: boolean }) {
  const [f, setF] = useState<Frames | null>(null);
  const [again, setAgain] = useState(0);
  useEffect(() => {
    let on = true;
    const poll = () =>
      api<{ health: { frames: Frames } }>('GET', `/api/channels/${encodeURIComponent(channel)}/status`)
        .then((s) => on && setF(s.health.frames))
        .catch(() => {});
    void poll();
    const h = setInterval(() => document.hidden || void poll(), 2000);
    return () => {
      on = false;
      clearInterval(h);
    };
  }, [channel, again]);
  if (!f) return null;
  const most = Math.max(1, ...(f.renderHistogram ?? []));
  const pattern = (on: boolean) =>
    api('POST', `/api/channels/${encodeURIComponent(channel)}/test-pattern`, { on })
      .catch(() => {})
      .then(() => setAgain((n) => n + 1));
  const rows: [string, string][] = [
    [t('Render time'), pair(f.renderP50Us, f.renderP99Us)],
    [t('Frames rendered'), `${num(f.rendered)} · ${t('{n} late', { n: num(f.renderedLate) })}`],
    [t('Frames sent'), num(f.sent)],
    [t('Frames repeated'), num(f.repeated)],
    [t('Frames slipped'), num(f.slipped ?? 0)],
    [t('Frames skipped'), num(f.skipped)],
    [t('Frames ahead'), num(f.queue ?? 0)],
    [t('Output delay'), pair(f.outLateP50Us, f.outLateP99Us)],
    [t('Write offset'), f.writeOffset == null ? '–' : `${f.writeOffset} · max ${f.writeOffsetMax ?? 0}`],
  ];
  return (
    <>
      {rows.map(([k, v]) => (
        <div key={k} className="set-field">
          <span className="set-label">{k}</span>
          <span style={{ fontVariantNumeric: 'tabular-nums' }}>{v}</span>
        </div>
      ))}
      {!!f.renderHistogram?.length && (
        <div className="set-field">
          <span className="set-label">{t('Render time')}</span>
          <span style={{ display: 'flex', alignItems: 'flex-end', gap: 2, height: 28 }}>
            {f.renderHistogram.map((n, i) => (
              <span
                key={i}
                title={`${i < f.renderHistogramMs.length ? `≤ ${f.renderHistogramMs[i]}` : `> ${f.renderHistogramMs[f.renderHistogramMs.length - 1]}`} ms · ${num(n)}`}
                style={{ width: 10, height: Math.max(n ? 2 : 1, Math.round((28 * Math.log1p(n)) / Math.log1p(most))), background: 'currentColor', opacity: n ? 0.55 : 0.15 }}
              />
            ))}
          </span>
        </div>
      )}
      {admin && (
        <div className="set-field">
          <span className="set-label">{t('Test pattern')}</span>
          <label className="switch">
            <input type="checkbox" checked={!!f.testPattern} onChange={(e) => void pattern(e.target.checked)} />
            <span>{f.testPattern ? t('On') : t('Off')}</span>
          </label>
        </div>
      )}
    </>
  );
}
