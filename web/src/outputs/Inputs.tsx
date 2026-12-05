import { Plus, Trash2, Video, VideoOff } from 'lucide-react';
import { useEffect, useState } from 'react';
import { api } from '../store';
import { t, tc, tn } from '../i18n';
import { Dropdown } from '../ui/Dropdown';
import { inputMessage as messageText, useLiveFrame } from '../engine/liveInputs';
import { fps as fpsText } from '../perf/format';
import { KIND_COLOR, type CoreSource, type InputConfig, type InputInfo, type ServerConfig } from './types';
import { coreKindLabel, useCoreSources } from './core';
import { OnSwitch } from './OnSwitch';

/*
 * The INPUTS mode of the Video streams page: sources of Strata Core shown by
 * the Video widget. Saved with the rest of the settings (the save bar of the
 * page); the server restarts only the inputs that changed.
 */

const COLOR = KIND_COLOR.input;

/** Jitter buffer, in frames. */
const BUFFERS = [0, 1, 2, 3, 5];

/** Waiting is not failing. */
const WAITING = /^(Starting…|Waiting for .*…|Connecting…|Connecting to .*…|Not started.*|Off)$/;

export type Tone = 'ok' | 'warn' | 'idle';
export type InputState = { tone: Tone; text: string; live: boolean; info?: InputInfo };

/** What the server says of every input, every 2 seconds. */
export function useInputStatus(): InputInfo[] {
  const [status, setStatus] = useState<InputInfo[]>([]);
  useEffect(() => {
    let alive = true;
    const poll = () =>
      api<InputInfo[]>('GET', '/api/inputs')
        .then((s) => alive && setStatus(s))
        .catch(() => {});
    poll();
    const h = setInterval(() => document.hidden || void poll(), 2000);
    return () => {
      alive = false;
      clearInterval(h);
    };
  }, []);
  return status;
}

/** How an input goes: off, not saved yet, receiving, waiting or failing. */
export function inputState(c: InputConfig, saved: ServerConfig, status: InputInfo[]): InputState {
  if (c.enabled === false) return { tone: 'idle', text: tc('output', 'Off'), live: false };
  const s = (saved.inputs ?? []).find((i) => i.id === c.id);
  const info = status.find((x) => x.id === c.id);
  if (info?.message === 'Off') return { tone: 'idle', text: s && s.enabled !== false ? t('Not applied yet') : tc('output', 'Off'), live: false };
  if (!s || !info) return { tone: 'idle', text: s ? t('Starting…') : t('Not applied yet'), live: false };
  if (info.live) return { tone: 'ok', text: messageText(info.message) || t('Receiving'), live: true, info };
  return { tone: WAITING.test(info.message) ? 'idle' : 'warn', text: messageText(info.message), live: false, info };
}

/** The logo of a Core source, or nothing. */
export function SourceLogo({ src, size = 18 }: { src?: CoreSource; size?: number }) {
  return src?.logo ? <img className="vs-logo" src={src.logo} width={size} height={size} alt="" draggable={false} /> : null;
}

export function InputsMode({ cfg, saved, edit }: { cfg: ServerConfig; saved: ServerConfig; edit: (fn: (c: ServerConfig) => void) => void }) {
  const inputs = (cfg.inputs ?? []).filter((i) => i.kind !== 'tracking');
  const [sel, setSel] = useState<string | null>(null);
  const status = useInputStatus();
  const core = useCoreSources();
  const sourceOf = (i: InputConfig) => core.list?.find((s) => s.key === i.coreSource);

  const current = inputs.find((i) => i.id === sel) ?? inputs[0];
  const stateOf = (c: InputConfig) => inputState(c, saved, status);

  const editInput = (fn: (i: InputConfig) => void, id = current?.id) =>
    edit((c) => {
      const i = (c.inputs ?? []).find((x) => x.id === id);
      if (i) fn(i);
    });
  const setOn = (id: string, on: boolean) => editInput((i) => void (i.enabled = on), id);

  /** A new input, on the first source of the Core no input reads yet. */
  const add = () => {
    const ids = new Set((cfg.inputs ?? []).map((i) => i.id));
    let n = 1;
    while (ids.has(`input-${n}`)) n++;
    const id = `input-${n}`;
    const used = new Set(inputs.map((i) => i.coreSource));
    const src = core.list?.find((s) => !used.has(s.key));
    edit((c) => void (c.inputs ??= []).push({ id, name: src?.label ?? t('Input {n}', { n }), kind: 'core', coreSource: src?.key ?? '', url: '', width: 1920, height: 1080, fps: 25, buffer: 2 }));
    setSel(id);
  };

  const remove = () => {
    if (!current) return;
    const at = inputs.indexOf(current);
    edit((c) => void (c.inputs = (c.inputs ?? []).filter((i) => i.id !== current.id)));
    setSel(inputs[at + 1]?.id ?? inputs[at - 1]?.id ?? null);
  };

  const liveCount = inputs.filter((i) => stateOf(i).live).length;
  const badge = (i: InputConfig) => (i.kind === 'core' ? coreKindLabel(sourceOf(i)?.kind ?? 'core') : '—');

  return (
    <div className="outputs-page">
      <aside className="lib-nav">
        <div className="lib-nav-section">
          <span className="grow">{t('Inputs')}</span>
          <button className="icon-btn ghost" title={t('Add an input')} onClick={add}>
            <Plus size={14} />
          </button>
        </div>
        {inputs.map((i) => {
          const st = stateOf(i);
          return (
            <div key={i.id} role="button" tabIndex={0} className={`oc-channel vs-item ${i.id === current?.id ? 'on' : ''} ${i.enabled === false ? 'off' : ''}`} onClick={() => setSel(i.id)} onKeyDown={(e) => e.key === 'Enter' && setSel(i.id)}>
              <OnSwitch on={i.enabled !== false} mini onChange={(v) => setOn(i.id, v)} />
              <span className={`oc-dot ${st.tone}`} />
              <span className="grow">
                <span>{i.name || i.id}</span>
                <small title={st.text}>{st.text}</small>
              </span>
              <SourceLogo src={sourceOf(i)} />
              <span className="vs-badge">{badge(i)}</span>
            </div>
          );
        })}
      </aside>

      <main className="oc-main">
        <header className="oc-head">
          <div>
            <h1>{t('Inputs')}</h1>
            <span className="muted small">
              {tn(inputs.length, '{n} input', '{n} inputs')} · {t('{n} receiving', { n: liveCount })}
            </span>
          </div>
          <div className="spacer" />
          <div className="oc-tools">
            <button className="oc-tool" onClick={add}>
              <Video size={15} color={COLOR} /> {t('Add an input')}
            </button>
          </div>
        </header>

        <div className="oc-body">
          <div className="vs-grid-wrap">
            {inputs.length === 0 ? (
              <div className="vs-empty">
                <VideoOff size={28} />
                <p>{t('No input')}</p>
              </div>
            ) : (
              <div className="vs-grid">
                {inputs.map((i) => {
                  const st = stateOf(i);
                  return (
                    <div key={i.id} role="button" tabIndex={0} className={`vs-tile ${i.id === current?.id ? 'sel' : ''} ${i.enabled === false ? 'off' : ''}`} onClick={() => setSel(i.id)} onKeyDown={(e) => e.key === 'Enter' && setSel(i.id)}>
                      <Preview id={i.id} live={st.live} />
                      <span className="vs-tile-head">
                        <OnSwitch on={i.enabled !== false} mini onChange={(v) => setOn(i.id, v)} />
                        <strong>{i.name || i.id}</strong>
                        <SourceLogo src={sourceOf(i)} />
                        <span className="vs-badge">{badge(i)}</span>
                      </span>
                      <span className="vs-tile-status" title={st.text}>
                        <span className={`oc-dot ${st.tone}`} />
                        <span className="grow">{st.text}</span>
                        <span className="vs-res">{detected(st.info) || '—'}</span>
                      </span>
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          <aside className="oc-inspector">
            {current && <Inspector input={current} state={stateOf(current)} sources={core.list} coreError={core.error} taken={new Set(inputs.filter((x) => x.id !== current.id).map((x) => x.coreSource))} editInput={editInput} setOn={(v) => setOn(current.id, v)} remove={remove} />}
          </aside>
        </div>
      </main>
    </div>
  );
}

function Inspector({
  input: i,
  state,
  sources,
  coreError,
  taken,
  editInput,
  setOn,
  remove,
}: {
  input: InputConfig;
  state: InputState;
  sources: CoreSource[] | null;
  coreError: string | null;
  taken: Set<string>;
  editInput: (fn: (i: InputConfig) => void) => void;
  setOn: (on: boolean) => void;
  remove: () => void;
}) {
  const list = sources ?? [];
  const known = list.some((s) => s.key === i.coreSource);
  const options = [
    ...(i.kind === 'core' && i.coreSource && !known ? [{ value: i.coreSource, label: i.coreSource, note: sources ? t('not found') : undefined }] : []),
    ...(!i.coreSource || i.kind !== 'core' ? [{ value: '', label: t('— choose —') }] : []),
    ...list.map((s) => ({
      value: s.key,
      label: s.label,
      group: coreKindLabel(s.kind),
      icon: s.logo ? <img className="vs-logo" src={s.logo} width={18} height={18} alt="" /> : undefined,
      note: taken.has(s.key) ? t('in use') : s.disconnected ? t('Disconnected') : undefined,
    })),
  ];
  return (
    <>
      <div className="oc-ins-head" style={{ ['--k' as string]: COLOR }}>
        <span className="oc-swatch" />
        <div className="grow">
          <small>{t('Input')}</small>
          <strong>{i.name || i.id}</strong>
        </div>
        <OnSwitch on={i.enabled !== false} onChange={setOn} label={i.enabled !== false ? tc('output', 'On') : tc('output', 'Off')} />
        <button className="icon-btn ghost" title={t('Remove')} onClick={remove}>
          <Trash2 size={15} />
        </button>
      </div>

      <div className={`oc-state ${state.tone}`}>
        <span className={`oc-dot ${state.tone}`} />
        <span className="grow">{state.text}</span>
        {!!state.info?.width && <span className="vs-res">{detected(state.info)}</span>}
      </div>

      <Field label={t('Name')}>
        <input value={i.name} onChange={(e) => editInput((x) => void (x.name = e.target.value))} />
      </Field>
      <Field label={t('Source')}>
        <Dropdown
          value={i.kind === 'core' ? i.coreSource : ''}
          title={t('Source')}
          options={options}
          onChange={(v) =>
            editInput((x) => {
              const prev = list.find((s) => s.key === x.coreSource);
              const next = list.find((s) => s.key === v);
              // A name still the source's (or the default one) follows it.
              if (next && (!x.name.trim() || x.name === prev?.label || /^(Input|Entrée) \d+$/.test(x.name))) x.name = next.label;
              x.kind = 'core';
              x.coreSource = v;
            })
          }
        />
        {coreError && <span className="set-error">{t('Strata Core unreachable')}</span>}
      </Field>
      <Field label={t('Jitter buffer')}>
        <Dropdown
          value={String(i.buffer ?? 2)}
          title={t('Jitter buffer')}
          options={[...(BUFFERS.includes(i.buffer ?? 2) ? [] : [i.buffer ?? 2]), ...BUFFERS].map((b) => ({
            value: String(b),
            label: b === 0 ? t('0 (lowest latency)') : tn(b, '{n} frame', '{n} frames'),
            note: b > 0 && (state.info?.fps ?? 0) > 0 ? `${Math.round((b * 1000) / state.info!.fps!)} ms` : undefined,
          }))}
          onChange={(v) => editInput((x) => void (x.buffer = Number(v)))}
        />
      </Field>

      <button className="btn small danger" onClick={remove}>
        <Trash2 size={13} /> {t('Remove the input')}
      </button>
    </>
  );
}

/** "1920×1080 · 25 fps", as the server detects it. */
const detected = (info?: InputInfo) => (info?.width ? `${info.width}×${info.height}${info.fps ? ` · ${fpsText(info.fps)} fps` : ''}` : '');

/** The newest picture, five times a second; the last one stays, dimmed, when the signal goes. */
function Preview({ id, live }: { id: string; live: boolean }) {
  const pic = useLiveFrame(id, 'tile');
  return (
    <span className={`vs-preview ${live ? '' : 'stale'}`}>
      {pic.url && <img src={pic.url} alt="" draggable={false} />}
      {(!live || !pic.url) && (
        <span className="vs-nosignal">
          <VideoOff size={20} />
          {live ? t('Waiting for a picture…') : t('No signal')}
        </span>
      )}
    </span>
  );
}

export function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <label className="set-field">
      <span className="set-label">{label}</span>
      {children}
    </label>
  );
}

/** A field holding buttons (a `<label>` would click the first one). */
export function Group({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="set-field">
      <span className="set-label">{label}</span>
      {children}
    </div>
  );
}
