import { Crosshair, Eye, Move, RotateCcw, Users, Video } from 'lucide-react';
import { useEffect, useState } from 'react';
import { create } from 'zustand';
import { api } from '../store';
import { t, tc } from '../i18n';
import { NumberField } from '../ui/fields';
import { Dropdown } from '../ui/Dropdown';
import { anchorFrom, useCameras } from '../engine/tracking';
import type { Pose, Template, TemplateTrack } from '../engine/types';
import type { InputInfo } from '../outputs/types';
import { useDesigner } from './designerStore';
import './tracking.css';

/*
 * A template's camera (Designer › template › Caméra): one camera for its
 * tracking (fixed to the set it films) and its mask (the whole template cut
 * where it sees people). Its pose (Positionnement): where it starts on the
 * camera's picture, moved and scaled without changing its design, seen by
 * the camera as it was then. All of it waits for Publish, as the template.
 */

/**
 * The Designer's view of the template's camera: shown under the stage
 * (Caméra en fond, by template), the pose being placed, and the box of the
 * template as designed (read from the stage, design pixels).
 */
export const useTemplateCam = create<{ shown: Record<string, boolean>; placing: boolean; box: { x: number; y: number; w: number; h: number } | null }>(() => ({ shown: {}, placing: false, box: null }));

const REST: Pose = { x: 0, y: 0, s: 1 };

/** The tracking inputs of the server. */
function useTrackingInputs(): InputInfo[] {
  const [list, setList] = useState<InputInfo[]>([]);
  useEffect(() => {
    let alive = true;
    api<InputInfo[]>('GET', '/api/inputs')
      .then((all) => alive && setList(all.filter((i) => i.kind === 'tracking')))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);
  return list;
}

/** The template's camera changed (waits for Publish). */
function setTrack(patch: Partial<TemplateTrack>, key?: string) {
  useDesigner.getState().update((tt) => {
    const next: TemplateTrack = { ...tt.track, ...patch };
    if (!next.camera && !next.tracking && !next.mask && !next.pose) delete tt.track;
    else tt.track = next;
  }, key);
}

/**
 * Its pose moved or scaled (`key`: one step for a drag): held by the
 * camera as it looks now, by the middle of the template as placed.
 */
export function setPose(template: Template, pose: Pose, key?: string) {
  const id = template.track?.camera;
  const cam = id ? useCameras.getState().samples[id] : undefined;
  const box = useTemplateCam.getState().box;
  const rest = pose.x === 0 && pose.y === 0 && pose.s === 1;
  const at: [number, number] | undefined = box ? [Math.round(box.x * pose.s + pose.x + (box.w * pose.s) / 2), Math.round(box.y * pose.s + pose.y + (box.h * pose.s) / 2)] : undefined;
  const next: Pose | undefined = rest && !cam ? undefined : { x: pose.x, y: pose.y, s: pose.s, ...(cam ? { anchor: anchorFrom(cam) } : {}), ...(at ? { at } : {}) };
  setTrack({ pose: next }, key);
}

const toggle = (on: boolean, label: string, onClick: () => void) => (
  <button type="button" className={`wk-tog ${on ? 'on' : ''}`} aria-pressed={on} aria-label={label} onClick={onClick}>
    <i />
  </button>
);

/** Designer › template: its camera, Tracking, Masque, and the camera under the stage. */
export function TemplateCameraSection({ template }: { template: Template }) {
  const inputs = useTrackingInputs();
  const trk = template.track ?? {};
  const shown = useTemplateCam((s) => !!s.shown[template.id]);
  const dot = (on: boolean) => <span className={`tpl-cam-dot ${on ? 'on' : ''}`} />;
  const camera = trk.camera ?? '';
  // On with no camera: the first one.
  const first = !trk.camera && inputs[0] ? { camera: inputs[0].id } : {};
  /** Its pose held by camera `id` as it looks now (none received: not held yet). */
  const held = (id: string | undefined, pose: Pose | undefined): Pose | undefined => {
    const cam = id ? useCameras.getState().samples[id] : undefined;
    const p = pose ?? REST;
    const { anchor: _, ...rest } = p;
    return cam ? { ...rest, anchor: anchorFrom(cam) } : pose && rest;
  };
  return (
    <section className="insp-section ptk" data-testid="camera-section">
      <header>
        <span>{tc('trk', 'Camera')}</span>
      </header>
      <div className="ptk-body">
        <div className="ptk-row">
          <Video size={14} />
          <span>{tc('trk', 'Camera')}</span>
          <Dropdown
            value={camera}
            title={tc('trk', 'Camera')}
            className="ptk-dd"
            options={[
              ...(camera ? [] : [{ value: '', label: '—' }]),
              ...inputs.map((i) => ({ value: i.id, label: i.name, icon: dot(i.live) })),
              ...(camera && !inputs.some((i) => i.id === camera) ? [{ value: camera, label: t('(missing: {source})', { source: camera }), icon: dot(false) }] : []),
            ]}
            onChange={(v) => v && setTrack({ camera: v, ...(trk.pose ? { pose: held(v, trk.pose) } : {}) })}
          />
        </div>
        <div className="ptk-row">
          <Crosshair size={14} />
          <span>{tc('trk', 'Tracking')}</span>
          {toggle(!!trk.tracking, tc('trk', 'Tracking'), () =>
            setTrack({ tracking: !trk.tracking, ...first, ...(!trk.tracking && !trk.pose?.anchor ? { pose: held(trk.camera ?? first.camera, trk.pose) } : {}) }),
          )}
        </div>
        <div className="ptk-row">
          <Users size={14} />
          <span>{tc('trk', 'Mask')}</span>
          {toggle(!!trk.mask, tc('trk', 'Mask'), () => setTrack({ mask: !trk.mask, ...first }))}
        </div>
        {(trk.tracking || trk.mask) && (
          <div className="ptk-row">
            <Eye size={14} />
            <span>{tc('trk', 'Camera in background')}</span>
            {toggle(shown, tc('trk', 'Camera in background'), () => useTemplateCam.setState((s) => ({ shown: { ...s.shown, [template.id]: !shown } })))}
          </div>
        )}
      </div>
    </section>
  );
}

/** Designer › template › Positionnement (its tracking on): its pose placed on the camera's picture. */
export function PoseSection({ template }: { template: Template }) {
  const placing = useTemplateCam((s) => s.placing);
  const box = useTemplateCam((s) => s.box);
  const pose = template.track?.pose ?? REST;
  const moved = pose.x !== 0 || pose.y !== 0 || pose.s !== 1;
  // Another template, its tracking off: done.
  useEffect(() => () => useTemplateCam.setState({ placing: false }), [template.id]);
  if (!template.track?.tracking) return null;
  const bx = box?.x ?? 0;
  const by = box?.y ?? 0;
  const place = () => {
    const on = !placing;
    if (on) useDesigner.getState().select([]);
    useTemplateCam.setState((s) => ({ placing: on, ...(on ? { shown: { ...s.shown, [template.id]: true } } : {}) }));
  };
  return (
    <section className="insp-section ptk">
      <header>
        <span>{tc('trk', 'Positioning')}</span>
        {placing && (
          <button className="icon-btn ghost ptk-reset" title={tc('trk', 'Reset')} disabled={!moved} onClick={() => setPose(template, REST)} data-testid="pose-reset">
            <RotateCcw size={13} />
          </button>
        )}
        <button className={`btn small ptk-place ${placing ? 'on' : ''}`} aria-pressed={placing} onClick={place} data-testid="pose-place">
          <Move size={13} /> {placing ? tc('trk', 'Done') : tc('trk', 'Place')}
        </button>
      </header>
      {placing && (
        <div className="ptk-body">
          <div className="ptk-stack">
            <NumberField label="X" value={Math.round(bx * pose.s + pose.x)} suffix="px" onChange={(v) => setPose(template, { ...pose, x: Math.round(v - bx * pose.s) }, 'pose-x')} />
            <NumberField label="Y" value={Math.round(by * pose.s + pose.y)} suffix="px" onChange={(v) => setPose(template, { ...pose, y: Math.round(v - by * pose.s) }, 'pose-y')} />
            <NumberField
              label={tc('trk', 'Scale')}
              value={Math.round(pose.s * 100)}
              suffix="%"
              min={20}
              max={400}
              onChange={(v) => {
                // Scaled from the box's top left (it stays where it is).
                const s = Math.max(0.2, Math.min(4, v / 100));
                setPose(template, { ...pose, s, x: Math.round(bx * pose.s + pose.x - bx * s), y: Math.round(by * pose.s + pose.y - by * s) }, 'pose-s');
              }}
            />
          </div>
        </div>
      )}
    </section>
  );
}

/**
 * Over the stage while placing: the template as designed (dashed) and its
 * pose, moved by a drag, scaled by its corners (`scale`: the stage's).
 */
export function PoseOverlay({ template, scale }: { template: Template; scale: number }) {
  const box = useTemplateCam((s) => s.box);
  if (!box) return null;
  const pose = template.track?.pose ?? REST;
  const k = scale;
  const left = (box.x * pose.s + pose.x) * k;
  const top = (box.y * pose.s + pose.y) * k;
  const drag = (e: React.PointerEvent, h: 'move' | 'nw' | 'ne' | 'sw' | 'se') => {
    e.preventDefault();
    e.stopPropagation();
    const start = { cx: e.clientX, cy: e.clientY, ...pose };
    // The box's corners as placed (design pixels).
    const bx0 = box.x * start.s + start.x;
    const by0 = box.y * start.s + start.y;
    const west = h === 'nw' || h === 'sw';
    const north = h === 'nw' || h === 'ne';
    // The corner that stays.
    const fx = west ? bx0 + box.w * start.s : bx0;
    const fy = north ? by0 + box.h * start.s : by0;
    const key = `pose-${Date.now()}`;
    const move = (ev: PointerEvent) => {
      const dx = (ev.clientX - start.cx) / k;
      const dy = (ev.clientY - start.cy) / k;
      if (h === 'move') return setPose(template, { ...start, x: Math.round(start.x + dx), y: Math.round(start.y + dy) }, key);
      const cx = (west ? bx0 : bx0 + box.w * start.s) + dx;
      const s = Math.round(Math.max(0.2, Math.min(4, Math.abs(cx - fx) / Math.max(1, box.w))) * 100) / 100;
      const nx = west ? fx - box.w * s : fx;
      const ny = north ? fy - box.h * s : fy;
      setPose(template, { ...start, s, x: Math.round(nx - box.x * s), y: Math.round(ny - box.y * s) }, key);
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };
  return (
    <>
      <div className="ptk-ghost" style={{ left: box.x * k, top: box.y * k, width: box.w * k, height: box.h * k }} />
      <div className="ptk-pose" data-testid="pose" style={{ left, top, width: box.w * pose.s * k, height: box.h * pose.s * k }} onPointerDown={(e) => drag(e, 'move')}>
        {(['nw', 'ne', 'sw', 'se'] as const).map((h) => (
          <span key={h} className={`ptk-h ${h}`} onPointerDown={(e) => drag(e, h)} />
        ))}
      </div>
    </>
  );
}
