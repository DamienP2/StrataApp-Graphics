import { Anchor, ChevronDown, ChevronRight, EyeOff, Folder, Timer, MousePointerClick, RotateCcw, ScanLine, Sparkles, Users, Video, Wand2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { create } from 'zustand';
import { api, can, useApp } from '../store';
import { navigate } from '../router';
import { t, tc, tn } from '../i18n';
import { Segmented } from '../ui/fields';
import { Dropdown } from '../ui/Dropdown';
import { anchorFrom, cameraOf, cutOn, floorDistance, follow, isBehind, useCameras } from '../engine/tracking';
import type { CameraSample, Layer, Project, ProjectCut, ProjectTracking, Template } from '../engine/types';
import type { InputInfo } from '../outputs/types';
import { Section as SpecSection } from '../widgets/kit';
import { findLayer, useDesigner } from './designerStore';
import './tracking.css';

/**
 * The set in the Designer: the project's tracking (All templates: on or
 * off, the camera every template follows, how the people are cut out and
 * what the layers behind them do without them; on air at Publish), the
 * stage showing that camera (received, or moved by hand), and a layer fixed
 * to the set, placed on its floor, behind the people. An anchor holds for
 * the camera it was placed with (kept, shown: placed with another one, it
 * moves wrong). The project's tracking off: nothing of the set on its
 * layers; its cut out off: none behind the people.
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

/** The preview turned off by hand (the project's camera is shown otherwise). */
let previewOff = false;

/** As the server makes them (cg_core::ProjectCut). */
const CUT: Required<Omit<ProjectCut, 'uncut'>> = { on: false, method: 'auto', contour: 0, edge: 40, steady: 60, shift: 0, processor: 'auto' };
const signed = (v: number, unit: string) => `${v > 0 ? '+' : v < 0 ? '−' : ''}${Math.abs(v)} ${unit}`;

/** The project's tracking, waiting for Publish (as its other settings). */
function saveTracking(project: Project, next: ProjectTracking) {
  void api('PUT', `/api/projects/${encodeURIComponent(project.id)}/tracking`, next).catch((e) => useApp.getState().toast((e as Error).message, 'error'));
}

/**
 * Designer › All templates › Tracking: on or off for the whole project, its
 * camera (its delay at the mixer, set on the camera), how the people are
 * cut out, and what the layers behind them do while they cannot be found.
 */
export function ProjectTrackingSection({ project }: { project: Project }) {
  const inputs = useTrackingInputs();
  const admin = useApp((s) => can.admin(s.auth?.user));
  const [fine, setFine] = useState(false);
  const trk: ProjectTracking = project.tracking ?? { on: false };
  const cut = { ...CUT, ...trk.cut };
  const set = (patch: Partial<ProjectTracking>) => saveTracking(project, { ...trk, ...patch });
  const setCut = (patch: Partial<ProjectCut>) => set({ cut: { ...cut, ...patch } });
  const cam = inputs.find((i) => i.id === trk.camera);
  const dot = (on: boolean) => <span className={`tpl-cam-dot ${on ? 'on' : ''}`} />;
  const toggle = (on: boolean, onClick: () => void, label: string) => (
    <button type="button" className={`wk-tog ${on ? 'on' : ''}`} aria-pressed={on} aria-label={label} onClick={onClick}>
      <i />
    </button>
  );
  const delay = cam?.mixerDelay;
  const need = cam?.mixerNeed;
  const short = delay != null && need != null && delay < need;
  const methods = [
    ['auto', tc('cut', 'Automatic'), Wand2],
    ['fine', tc('cut', 'Fine AI'), Sparkles],
    ['plate', tc('cut', 'Plate'), ScanLine],
  ] as const;
  const slider = (k: 'contour' | 'edge' | 'steady' | 'shift', label: string, min: number, max: number, show: (v: number) => string) => (
    <label className="ptk-sl">
      <span>{label}</span>
      <input type="range" min={min} max={max} step={1} value={cut[k]} aria-label={label} onChange={(e) => setCut({ [k]: Number(e.target.value) })} />
      <b>{show(cut[k])}</b>
      <button type="button" className={`ptk-reset ${cut[k] !== CUT[k] ? 'on' : ''}`} title={t('Default value')} onClick={() => setCut({ [k]: CUT[k] })}>
        <RotateCcw size={11} />
      </button>
    </label>
  );
  return (
    <section className="insp-section ptk">
      <header>
        <span>{tc('camera', 'Tracking')}</span>
        {toggle(trk.on, () => set({ on: !trk.on, ...(!trk.on && !trk.camera && inputs[0] ? { camera: inputs[0].id } : {}) }), tc('camera', 'Tracking'))}
      </header>
      {trk.on && (
        <div className="ptk-body">
          <div className="ptk-row">
            <Video size={14} />
            <span>{t('Camera')}</span>
            <Dropdown
              value={trk.camera ?? ''}
              title={t('Camera')}
              className="ptk-dd"
              options={[
                ...(trk.camera ? [] : [{ value: '', label: '—' }]),
                ...inputs.map((i) => ({ value: i.id, label: i.name, icon: dot(i.live) })),
                ...(trk.camera && !inputs.some((i) => i.id === trk.camera) ? [{ value: trk.camera, label: t('(missing: {source})', { source: trk.camera }), icon: dot(false) }] : []),
              ]}
              onChange={(v) => v && set({ camera: v })}
            />
          </div>
          {cam && (
            <div className="ptk-row">
              <Timer size={14} />
              <span>{t('Delay at the mixer')}</span>
              <button type="button" className={`ptk-ro ${short ? 'warn' : ''}`} disabled={!admin} title={t('Camera settings')} onClick={() => navigate(`/tracking/${encodeURIComponent(cam.id)}`)}>
                {delay != null ? tn(delay, '{n} frame', '{n} frames') : '—'}
                {short && need != null && <em>≥ {need}</em>}
              </button>
            </div>
          )}
          <div className="ptk-sep" />
          <div className="ptk-row">
            <Users size={14} />
            <span>{tc('trkview', 'Cut out')}</span>
            {toggle(cut.on, () => setCut({ on: !cut.on }), tc('trkview', 'Cut out'))}
          </div>
          {cut.on && (
            <>
              <div className="ptk-modes" role="radiogroup">
                {methods.map(([m, label, Icon]) => (
                  <button key={m} type="button" role="radio" aria-checked={cut.method === m} className={cut.method === m ? 'on' : ''} onClick={() => setCut({ method: m })}>
                    <Icon size={16} />
                    {label}
                  </button>
                ))}
              </div>
              <div className="ptk-row">
                <EyeOff size={14} />
                <span>{t('Without cut out')}</span>
                <Segmented
                  className="ptk-seg"
                  value={cut.uncut === 'front' ? 'front' : 'hide'}
                  options={[
                    { value: 'hide', label: t('Hide') },
                    { value: 'front', label: tc('trk', 'In front') },
                  ]}
                  onChange={(v) => setCut({ uncut: v === 'front' ? 'front' : undefined })}
                />
              </div>
              <button type="button" className="ptk-fold" aria-expanded={fine} onClick={() => setFine(!fine)}>
                {fine ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                {t('Refine')}
              </button>
              {fine && (
                <div className="ptk-fine">
                  {slider('contour', t('Contour'), -10, 10, (v) => signed(v, 'px'))}
                  {slider('edge', tc('cut', 'Edge'), 0, 100, (v) => `${v} %`)}
                  {slider('steady', t('Steadiness'), 0, 100, (v) => `${v} %`)}
                  {slider('shift', tc('cut', 'Shift'), -3, 3, (v) => signed(v, tc('frames', 'fr.')))}
                  <label className="ptk-sl">
                    <span>{t('Compute')}</span>
                    <Segmented
                      className="ptk-seg"
                      value={cut.processor}
                      options={(['auto', 'gpu', 'cpu'] as const).map((x) => ({ value: x, label: x === 'auto' ? t('Auto') : x.toUpperCase() }))}
                      onChange={(v) => setCut({ processor: v })}
                    />
                  </label>
                </div>
              )}
            </>
          )}
        </div>
      )}
    </section>
  );
}

/** Over the stage: the project's camera (direct or simulated), its pan, tilt and focal length when simulated. */
export function PreviewCamera({ template }: { template: Template }) {
  const { cam, sim, rest } = useTrackPreview();
  const project = useApp((s) => s.project);
  const id = cameraOf(project, template) ?? null;
  // The stage shows the project's camera (none: no camera).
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
  const project = useApp((s) => s.project);
  const top = topOf(template, layer);
  const inner = top.id !== layer.id;
  const edit = (fn: (l: Layer) => void) => update((tt) => fn(findLayer(tt, layer.id)!));
  const anchor = top.anchor;
  // The project's camera (or the template's own): none, nothing to fix to the set.
  const own = cameraOf(project, template);
  const cutting = cutOn(project);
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
  // The project's tracking off: nothing of the set.
  if (!own) return null;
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
          {toggle(isBehind(layer) && cutting, cutting ? undefined : t('No cut out'), () =>
            edit((l) => {
              // Fixed to the set or not: only the camera's picture is needed.
              if (isBehind(l)) {
                delete l.behind;
                if (l.anchor) delete l.anchor.behind;
              } else l.behind = true;
            }),
          )}
        </div>
      </div>
    </SpecSection>
  );
}
