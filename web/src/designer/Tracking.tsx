import { Anchor, EyeOff, Folder, MousePointerClick, Users, Video } from 'lucide-react';
import { useEffect, useState } from 'react';
import { create } from 'zustand';
import { api } from '../store';
import { t, tc } from '../i18n';
import { Dropdown } from '../ui/Dropdown';
import { anchorFrom, floorDistance, follow, isBehind, useCameras } from '../engine/tracking';
import type { CameraSample, Layer, Template } from '../engine/types';
import type { InputInfo } from '../outputs/types';
import { Section as SpecSection } from '../widgets/kit';
import { findLayer, useDesigner } from './designerStore';
import './tracking.css';

/**
 * The set in the Designer: the camera the template follows (chosen on the
 * template: on air, its layers fixed to the set move with that camera, and
 * its layers behind the people are cut where that camera sees them), the
 * stage showing that camera (received, or moved by hand), and a layer fixed
 * to the set, placed on its floor, behind the people. An anchor holds for
 * the camera it was placed with (kept, shown: placed with another one, it
 * moves wrong); a layer behind the people says what it does while they
 * cannot be found (hidden, or in front).
 */

/**
 * The camera the stage shows: none (the layers where they are drawn), one
 * received (`live`), or one moved by hand (`sim`; `rest`: where the camera
 * was then, the picture kept from then moves with it). `placing`: the layer
 * being put on the floor (a click on the stage).
 */
export const useTrackPreview = create<{ cam: string | null; sim: CameraSample | null; rest: CameraSample | null; live: boolean; placing: string | null }>(() => ({ cam: null, sim: null, rest: null, live: false, placing: null }));

const SIM: CameraSample = { pan: 0, tilt: 0, roll: 0, focal: 35, sensor: 0 };

/** An anchor of where the stage's camera looks now, said to be of that camera. */
const anchorNow = (cam: CameraSample, distance: number) => {
  const id = useTrackPreview.getState().cam;
  return { ...anchorFrom(cam, true, distance), ...(id ? { camera: id } : {}) };
};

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

/** Where the stage's camera looks now (simulated or received). */
export function useShownCamera(): CameraSample | undefined {
  const { cam, sim } = useTrackPreview();
  const received = useCameras((s) => (cam ? s.samples[cam] : undefined));
  return sim ?? received;
}

/** The preview turned off by hand (the template's camera is shown otherwise). */
let previewOff = false;

/** The template's camera: none, or one of the tracked cameras (its dot: received). */
export function TemplateCameraField({ template }: { template: Template }) {
  const update = useDesigner((s) => s.update);
  const inputs = useTrackingInputs();
  if (!inputs.length && !template.camera) return null;
  const dot = (on: boolean) => <span className={`tpl-cam-dot ${on ? 'on' : ''}`} />;
  const options = [
    { value: '', label: tc('camera', 'None') },
    ...inputs.map((i) => ({ value: i.id, label: i.name, icon: dot(i.live) })),
    ...(template.camera && !inputs.some((i) => i.id === template.camera) ? [{ value: template.camera, label: t('(missing: {source})', { source: template.camera }), icon: dot(false) }] : []),
  ];
  return (
    <div className="tpl-field">
      <span className="tpl-label">{t('Camera')}</span>
      <Dropdown value={template.camera ?? ''} title={t('Camera')} options={options} className="tpl-cam" onChange={(v) => update((tt) => void (v ? (tt.camera = v) : delete tt.camera))} />
    </div>
  );
}

/** Over the stage: the template's camera (direct or simulated), its pan, tilt and focal length when simulated. */
export function PreviewCamera({ template }: { template: Template }) {
  const { cam, sim, rest } = useTrackPreview();
  const id = template.camera ?? null;
  // The stage shows the template's camera (none: no camera).
  useEffect(() => {
    if (useTrackPreview.getState().cam === (previewOff ? null : id)) return;
    useTrackPreview.setState({ cam: previewOff ? null : id, live: !!id && !previewOff, sim: null, rest: null, placing: null });
  }, [id]);
  if (!id) return null;
  const value = !cam ? '' : sim ? 'sim' : 'live';
  const options = [
    { value: '', label: t('No camera preview') },
    { value: 'live', label: tc('cam', 'Live') },
    { value: 'sim', label: tc('cam', 'Simulated') },
  ];
  const pick = (how: string) => {
    previewOff = !how;
    if (!how) return useTrackPreview.setState({ cam: null, sim: null, rest: null, live: false, placing: null });
    const now = useCameras.getState().samples[id];
    useTrackPreview.setState({ cam: id, live: how === 'live', sim: how === 'sim' ? { ...SIM, ...now } : null, rest: how === 'sim' ? (now ?? SIM) : null });
  };
  const set = (k: keyof CameraSample, v: number) => useTrackPreview.setState((s) => ({ sim: { ...(s.sim ?? SIM), [k]: v } }));
  const slider = (k: 'pan' | 'tilt' | 'focal', label: string, min: number, max: number, step: number) => (
    <label className="tpv-sl">
      <span>{label}</span>
      <input type="range" min={min} max={max} step={step} value={(sim?.[k] as number) ?? 0} onChange={(e) => set(k, Number(e.target.value))} />
    </label>
  );
  return (
    <div className="tpv">
      <Video size={15} className="tpv-label" aria-hidden />
      <Dropdown value={value} title={t('Preview')} options={options} onChange={pick} className="tpv-dd" />
      {sim && (
        <>
          {slider('pan', 'Pan', (rest?.pan ?? 0) - 30, (rest?.pan ?? 0) + 30, 0.1)}
          {slider('tilt', 'Tilt', -30, 30, 0.1)}
          {slider('focal', t('Focal length'), 12, 120, 1)}
        </>
      )}
    </div>
  );
}

/**
 * A layer put where the floor was clicked (`x`, `y`: the picture's pixels,
 * seen by `cam`): its foot there, fixed to the set as far away as that
 * point of the floor (the ray through it meets the floor there). False
 * above the horizon.
 */
export function placeOnFloor(layerId: string, cam: CameraSample, x: number, y: number, w: number, h: number): boolean {
  const distance = floorDistance(cam, w, h, x, y);
  if (distance === null) return false;
  useDesigner.getState().update((tt) => {
    const l = findLayer(tt, layerId);
    if (!l) return;
    const lw = Number(l.props.width ?? 0);
    const lh = Number(l.props.height ?? 0);
    l.props = { ...l.props, x: Math.round(x - lw / 2), y: Math.round(y - lh) };
    l.anchor = { ...anchorNow(cam, distance), ...(l.anchor?.behind ? { behind: true } : {}) };
  });
  return true;
}

/** How far the picture kept when the camera was at `rest` moves for `cam` (the simulated camera): [dx, dy, scale]. */
export const pictureShift = (rest: CameraSample, cam: CameraSample, w: number, h: number) => follow({ pan: rest.pan, tilt: rest.tilt, roll: rest.roll, focal: rest.focal, sensor: rest.sensor, zoom: true }, cam, w, h, w / 2, h / 2);

/** The top-level layer a layer is in (itself at the top). */
function topOf(template: Template, layer: Layer): Layer {
  let at = layer;
  for (let i = 0; i < 64 && at.parent; i++) {
    const up = template.layers.find((l) => l.id === at.parent);
    if (!up) break;
    at = up;
  }
  return at;
}

/**
 * Layer › Set: fixed to the set, put on its floor, behind the people. Only
 * a top-level layer is (a folder there carries its layers); a layer in a
 * folder shows its top folder's, and goes to it.
 */
export function LayerAnchor({ layer, template }: { layer: Layer; template: Template }) {
  const update = useDesigner((s) => s.update);
  const select = useDesigner((s) => s.select);
  const cam = useShownCamera();
  const placing = useTrackPreview((s) => s.placing);
  const top = topOf(template, layer);
  const inner = top.id !== layer.id;
  const edit = (fn: (l: Layer) => void) => update((tt) => fn(findLayer(tt, layer.id)!));
  const anchor = top.anchor;
  // The template's camera: none, nothing to fix to the set.
  const own = template.camera;
  const none = !own ? t('No camera') : cam ? undefined : t('Nothing received from the camera');
  // The camera it was placed with; another than the template's: said.
  const inputs = useTrackingInputs();
  const placed = anchor?.camera;
  const ownName = own ? (inputs.find((i) => i.id === own)?.name ?? own) : null;
  const placedName = placed ? (inputs.find((i) => i.id === placed)?.name ?? placed) : null;
  const elsewhere = !!placed && !!own && placed !== own;
  const focus = cam?.focus && cam.focus > 0 ? cam.focus : 0;
  const toggle = (on: boolean, disabled: string | undefined, onClick: () => void) => (
    <button className={`wk-tog ${on ? 'on' : ''}`} disabled={!!disabled} title={disabled} aria-pressed={on} onClick={onClick}>
      <i />
    </button>
  );
  if (inner)
    return (
      <SpecSection id="layer-tracking" title={tc('layer', 'Set')}>
        <div className="tpv-rows">
          <button className="btn small tpv-place tpv-group" title={t('Fixed to the set with its group')} onClick={() => select([top.id])}>
            <Folder size={13} /> {top.name}
          </button>
          <div className="tpv-row">
            <Anchor size={14} />
            <span>{t('Fixed to the set')}</span>
            {toggle(!!anchor, top.name, () => {})}
          </div>
          <div className="tpv-row">
            <Users size={14} />
            <span>{t('Behind the people')}</span>
            {toggle(isBehind(top), top.name, () => {})}
          </div>
        </div>
      </SpecSection>
    );
  return (
    <SpecSection id="layer-tracking" title={tc('layer', 'Set')}>
      <div className="tpv-rows">
        <div className="tpv-row">
          <Anchor size={14} />
          <span>{t('Fixed to the set')}</span>
          {(ownName || placedName) && (
            <button type="button" className={`tpv-cam ${elsewhere ? 'warn' : ''}`} title={elsewhere ? t('Placed with {camera}', { camera: placedName ?? '' }) : t('Camera')} onClick={() => select([])}>
              {ownName ?? placedName}
            </button>
          )}
          {toggle(!!anchor, !anchor ? none : undefined, () =>
            edit((l) => {
              if (!l.anchor) return void (cam && (l.anchor = anchorNow(cam, focus)));
              // Behind the people still (older versions said it on the anchor).
              if (l.anchor.behind) l.behind = true;
              delete l.anchor;
            }),
          )}
        </div>
        <button className={`btn small tpv-place ${placing === layer.id ? 'on' : ''}`} disabled={!cam} title={none} onClick={() => useTrackPreview.setState({ placing: placing === layer.id ? null : layer.id })}>
          <MousePointerClick size={13} /> {t('Place on the set')}
        </button>
        <div className="tpv-row">
          <Users size={14} />
          <span>{t('Behind the people')}</span>
          {toggle(isBehind(layer), undefined, () =>
            edit((l) => {
              // Fixed to the set or not: only the camera's picture is needed.
              if (isBehind(l)) {
                delete l.behind;
                delete l.uncut;
                if (l.anchor) delete l.anchor.behind;
              } else l.behind = true;
            }),
          )}
        </div>
        {isBehind(layer) && (
          <div className="tpv-row">
            <EyeOff size={14} />
            <span>{t('Without cut out')}</span>
            <Dropdown
              value={layer.uncut ?? 'hide'}
              title={t('Without cut out')}
              className="tpv-dd"
              options={[
                { value: 'hide', label: t('Hide the layer') },
                { value: 'front', label: t('Show in front') },
              ]}
              onChange={(v) => edit((l) => void (v === 'front' ? (l.uncut = 'front') : delete l.uncut))}
            />
          </div>
        )}
      </div>
    </SpecSection>
  );
}
