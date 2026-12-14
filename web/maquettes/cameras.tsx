// Maquette : la page Caméras (un seul menu dans le rail), avec ses onglets en bas Image · Tracking ·
// Masque et le panneau de propriétés à droite, faite avec les vrais composants et le vrai CSS de
// Graphics. Les données sont fausses ; l'image est dessinée en direct.
// Construite par docs/maquettes/build-cameras.mjs en un seul fichier : docs/maquettes/cameras.html.
import { StrictMode, useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import '@strata/ui/media.css';
import '../src/styles.css';
import '../src/styles-light.css';
import '../src/outputs/streams.css';
import '../src/designer/tracking.css';
import { Blocks, Brush, Camera, Database, Eraser, FolderOpen, Home, Eye, Library, Minus, Plus, Radar, Workflow } from 'lucide-react';
import { setLang } from '../src/i18n';
import { Brand } from '../src/ui/Brand';
import { Dropdown } from '../src/ui/Dropdown';
import { NumberField } from '../src/ui/fields';
import { installTooltips } from '../src/ui/tooltips';
import { Field } from '../src/settings/ui';
import { OnSwitch } from '../src/outputs/OnSwitch';

setLang('fr');
installTooltips();

type Tab = 'image' | 'tracking' | 'mask';
type MaskKind = 'none' | 'auto' | 'fine' | 'plate';
type View = 'picture' | 'mask' | 'key';

interface Cam {
  id: string;
  name: string;
  on: boolean;
  source: string;
  model: string;
  visca: boolean;
  ip: string;
  port: number;
  user: string;
  pass: string;
  protocol: 'opentrackio' | 'freed';
  tracker: string;
  trackPort: number;
  delay: number;
  mask: MaskKind;
  processor: 'auto' | 'gpu' | 'cpu';
  contour: number;
  edge: number;
  steady: number;
  shift: number;
  front: 'all' | 'chosen';
  // La tête (degrés, zoom 1×…)
  pan: number;
  tilt: number;
  zoom: number;
  scene: 'set' | 'wide';
}

const START: Cam[] = [
  { id: 'c1', name: 'PTZ plateau', on: true, source: 'sdi/c0/1', model: 'am7', visca: true, ip: '10.0.3.41', port: 52381, user: 'admin', pass: 'Strata2026', protocol: 'opentrackio', tracker: 'am7-41', trackPort: 55555, delay: 3, mask: 'fine', processor: 'auto', contour: 0, edge: 40, steady: 60, shift: 0, front: 'all', pan: 4, tilt: -2, zoom: 1.4, scene: 'set' },
  { id: 'c2', name: 'Grue', on: true, source: '2110in/grue', model: 'other', visca: false, ip: '', port: 52381, user: '', pass: '', protocol: 'freed', tracker: 'mosys-1', trackPort: 40000, delay: 4, mask: 'plate', processor: 'gpu', contour: -1, edge: 30, steady: 70, shift: 1, front: 'all', pan: -12, tilt: 3, zoom: 1, scene: 'wide' },
  { id: 'c3', name: 'PTZ invités', on: false, source: 'ndi-in/ptz2', model: 'fr7', visca: true, ip: '10.0.3.42', port: 52381, user: 'admin', pass: '', protocol: 'opentrackio', tracker: '', trackPort: 55555, delay: 3, mask: 'auto', processor: 'auto', contour: 0, edge: 40, steady: 60, shift: 0, front: 'chosen', pan: 18, tilt: -4, zoom: 2.2, scene: 'set' },
];

const SOURCES = [
  { value: 'sdi/c0/1', label: 'Caméra 1', group: 'SDI', note: 'Carte 1 · SDI 1' },
  { value: 'sdi/c0/2', label: 'Caméra 2', group: 'SDI', note: 'Carte 1 · SDI 2' },
  { value: '2110in/grue', label: 'Grue', group: '2110', note: '1080p50' },
  { value: 'ndi-in/ptz2', label: 'PTZ studio', group: 'NDI', note: 'STUDIO-A' },
  { value: 'stream-in/duplex', label: 'Duplex Lyon', group: 'IP', note: 'SRT' },
];
const MODELS = [
  { value: 'am7', label: 'Sony BRC-AM7', group: 'PTZ' },
  { value: 'fr7', label: 'Sony ILME-FR7', group: 'PTZ' },
  { value: 'ue150', label: 'Panasonic AW-UE150', group: 'PTZ' },
  { value: 'other', label: 'Caméra sur tête / grue', group: 'Autre' },
  { value: 'fixed', label: 'Fixe', group: 'Autre' },
];
const TRACKERS: Record<string, { label: string; note: string; protocol: Cam['protocol']; hz: number }> = {
  'am7-41': { label: 'BRC-AM7 · 10.0.3.41', note: 'source 1', protocol: 'opentrackio', hz: 50 },
  'mosys-1': { label: 'Mo-Sys StarTracker · 10.0.3.60', note: 'caméra 1', protocol: 'freed', hz: 50 },
  'stype-2': { label: 'stYpe RedSpy · 10.0.3.61', note: 'caméra 2', protocol: 'freed', hz: 60 },
};
const PTZ = (c: Cam) => c.model === 'am7' || c.model === 'fr7' || c.model === 'ue150';

// ---------- L'image, dessinée en direct ----------
function drawSet(g: CanvasRenderingContext2D, W: number, H: number, t: number, c: Cam, tab: Tab, view: View) {
  const k = W / 960;
  const z = c.zoom;
  const ox = -c.pan * 14 * k * z;
  const oy = c.tilt * 14 * k * z;
  g.save();
  g.translate(W / 2 + ox, H / 2 + oy);
  g.scale(z, z);
  g.translate(-W / 2, -H / 2);
  const person = (x: number, sway: number, col: string, fill: (s: string) => string) => {
    g.fillStyle = fill(col);
    g.beginPath();
    g.ellipse(x + sway, H * 0.42, W * 0.035, H * 0.075, 0, 0, Math.PI * 2);
    g.fill();
    g.beginPath();
    g.moveTo(x - W * 0.075 + sway, H * 0.86);
    g.quadraticCurveTo(x - W * 0.08 + sway, H * 0.53, x + sway, H * 0.51);
    g.quadraticCurveTo(x + W * 0.08 + sway, H * 0.53, x + W * 0.075 + sway, H * 0.86);
    g.fill();
  };
  const sway = Math.sin(t / 900) * 6 * k;
  if (tab === 'mask' && view === 'mask') {
    g.fillStyle = '#000';
    g.fillRect(-W, -H, W * 3, H * 3);
    const soft = c.mask === 'none' ? '#000' : '#fff';
    g.filter = `blur(${(c.edge / 100) * 4 * k}px)`;
    person(W * 0.5, sway, soft, (x) => x);
    if (c.front === 'all') person(W * (c.scene === 'wide' ? 0.27 : 0.72), -sway, soft, (x) => x);
    g.filter = 'none';
    g.restore();
    return;
  }
  // Le décor
  const wall = g.createLinearGradient(0, 0, 0, H);
  wall.addColorStop(0, c.scene === 'wide' ? '#1a2234' : '#1d2230');
  wall.addColorStop(1, '#2c3246');
  g.fillStyle = wall;
  g.fillRect(-W, -H, W * 3, H * 3);
  const green = tab === 'mask' && view === 'picture';
  g.fillStyle = '#122';
  g.fillRect(-W, H * 0.78, W * 3, H);
  // L'écran du fond
  g.fillStyle = '#2350c8';
  g.fillRect(W * 0.1, H * 0.16, W * 0.34, H * 0.36);
  g.fillStyle = '#dfe6ff';
  g.font = `700 ${H * 0.07}px Inter, sans-serif`;
  g.textBaseline = 'alphabetic';
  g.textAlign = 'left';
  g.fillText('JOURNAL', W * 0.135, H * 0.37);
  // Le bureau
  g.fillStyle = '#3b2d22';
  g.fillRect(W * 0.3, H * 0.72, W * 0.45, H * 0.07);
  person(W * 0.5, sway, '#7a5a46', (x) => x);
  if (c.scene === 'wide') person(W * 0.27, -sway, '#5c4636', (x) => x);
  else person(W * 0.72, -sway, '#5c4636', (x) => x);
  g.restore();
  // L'incrustation : un habillage par-dessus, coupé par les personnes.
  if (tab === 'mask' && view === 'key' && c.mask !== 'none') {
    g.fillStyle = 'rgba(196, 30, 58, .92)';
    g.fillRect(W * 0.06, H * 0.74, W * 0.62, H * 0.11);
    g.fillStyle = '#fff';
    g.font = `700 ${H * 0.05}px Inter, sans-serif`;
    g.fillText('ÉLECTIONS · RÉSULTATS EN DIRECT', W * 0.08, H * 0.815);
    g.save();
    g.translate(W / 2 + ox, H / 2 + oy);
    g.scale(z, z);
    g.translate(-W / 2, -H / 2);
    person(W * 0.5, sway, '#7a5a46', (x) => x);
    g.restore();
  }
  if (green) {
    /* rien de plus : l'image telle qu'elle arrive */
  }
  // Le tracking : le sol suivi et les axes.
  if (tab === 'tracking') {
    g.save();
    g.strokeStyle = 'rgba(120, 220, 255, .55)';
    g.lineWidth = 1;
    const hz = H * 0.62 + oy * 0.6;
    for (let i = -10; i <= 10; i++) {
      g.beginPath();
      g.moveTo(W / 2 + ox * 0.6 + i * 30 * k * z, hz);
      g.lineTo(W / 2 + ox * 1.6 + i * 140 * k * z, H * 1.1);
      g.stroke();
    }
    for (let j = 0; j < 8; j++) {
      const y = hz + (H * 1.1 - hz) * Math.pow(j / 8, 1.8);
      g.beginPath();
      g.moveTo(0, y);
      g.lineTo(W, y);
      g.stroke();
    }
    const cx = W / 2 + ox * 0.6;
    const cy = hz + 30 * k;
    g.lineWidth = 3;
    [['#ff5b5b', 60, 0], ['#5bff8a', 0, -60], ['#5bb4ff', -36, 24]].forEach(([col, dx, dy]) => {
      g.strokeStyle = col as string;
      g.beginPath();
      g.moveTo(cx, cy);
      g.lineTo(cx + (dx as number) * k * z, cy + (dy as number) * k * z);
      g.stroke();
    });
    g.restore();
  }
}

function Picture({ cam, tab, view }: { cam: Cam; tab: Tab; view: View }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const cur = useRef({ cam, tab, view });
  cur.current = { cam, tab, view };
  useEffect(() => {
    let raf = 0;
    const draw = (t: number) => {
      const c = ref.current;
      if (c) {
        const r = c.getBoundingClientRect();
        const W = Math.max(320, Math.round(r.width * devicePixelRatio));
        const H = Math.round((W * 9) / 16);
        if (c.width !== W) [c.width, c.height] = [W, H];
        const g = c.getContext('2d')!;
        const { cam, tab, view } = cur.current;
        if (!cam.on) {
          g.fillStyle = '#05060a';
          g.fillRect(0, 0, W, H);
        } else drawSet(g, W, H, t, cam, tab, view);
      }
      raf = requestAnimationFrame(draw);
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, []);
  return <canvas ref={ref} className="mq-pic" />;
}

// ---------- Le joystick : la vitesse, la tête bouge tant qu'on le tient ----------
function Joystick({ onMove }: { onMove: (dx: number, dy: number) => void }) {
  const pad = useRef<HTMLDivElement>(null);
  const [k, setK] = useState({ x: 0, y: 0 });
  const held = useRef({ x: 0, y: 0, on: false });
  useEffect(() => {
    const id = setInterval(() => held.current.on && onMove(held.current.x, held.current.y), 40);
    return () => clearInterval(id);
  }, [onMove]);
  const at = (e: React.PointerEvent) => {
    const r = pad.current!.getBoundingClientRect();
    let x = ((e.clientX - r.left) / r.width) * 2 - 1;
    let y = ((e.clientY - r.top) / r.height) * 2 - 1;
    const d = Math.hypot(x, y);
    if (d > 1) [x, y] = [x / d, y / d];
    held.current = { x, y, on: true };
    setK({ x, y });
  };
  const stop = () => {
    held.current = { x: 0, y: 0, on: false };
    setK({ x: 0, y: 0 });
  };
  return (
    <div
      ref={pad}
      className="mq-joy"
      onPointerDown={(e) => (e.currentTarget.setPointerCapture(e.pointerId), at(e))}
      onPointerMove={(e) => held.current.on && at(e)}
      onPointerUp={stop}
      onPointerCancel={stop}
    >
      <span className="mq-joy-cross" />
      <span className="mq-joy-knob" style={{ left: `${50 + k.x * 38}%`, top: `${50 + k.y * 38}%` }} />
    </div>
  );
}

const fmt = (n: number, d = 1) => n.toFixed(d).replace('.', ',').replace('-', '−');

// ---------- La page ----------
function App() {
  const [cams, setCams] = useState<Cam[]>(START);
  const [sel, setSel] = useState('c1');
  const [tab, setTab] = useState<Tab>('image');
  const [view, setView] = useState<View>('key');
  const [showPass, setShowPass] = useState(false);
  const cam = cams.find((c) => c.id === sel)!;
  const edit = (fn: (c: Cam) => Partial<Cam>) => setCams((l) => l.map((c) => (c.id === sel ? { ...c, ...fn(c) } : c)));
  const move = useRef((dx: number, dy: number) => edit((c) => ({ pan: Math.max(-170, Math.min(170, c.pan + dx * 1.2)), tilt: Math.max(-30, Math.min(90, c.tilt - dy * 0.8)) })));
  move.current = (dx, dy) => edit((c) => ({ pan: Math.max(-170, Math.min(170, c.pan + dx * 1.2)), tilt: Math.max(-30, Math.min(90, c.tilt - dy * 0.8)) }));
  const [tick, setTick] = useState(0);
  useEffect(() => {
    const id = setInterval(() => setTick((n) => n + 1), 200);
    return () => clearInterval(id);
  }, []);
  const tr = TRACKERS[cam.tracker];
  const live = cam.on && !!tr;
  const jitter = (a: number) => (live ? Math.sin(tick * 1.7 + a) * 0.02 : 0);
  const focal = 9.3 * cam.zoom;
  const state = !cam.on ? { tone: '', text: 'Coupée' } : !tr && tab === 'tracking' ? { tone: 'warn', text: 'Pas de tracking' } : { tone: 'ok', text: '1080p50' };

  return (
    <div className="app">
      <nav className="topbar">
        <Brand />
        <div className="spacer" />
      </nav>
      <div className="gx-body">
        <aside className="gx-rail" aria-label="Pages">
          {[
            [FolderOpen, 'Projets'],
            [Blocks, 'Widget Builder'],
            [Library, 'Bibliothèque'],
            [Database, 'Données'],
          ].map(([I, l]) => {
            const Icon = I as typeof Home;
            return (
              <button key={l as string} type="button" aria-label={l as string} data-tip={l as string}>
                <Icon size={19} />
              </button>
            );
          })}
          <span className="gx-rail-sep" />
          <button type="button" className="on" aria-label="Caméras" data-tip="Caméras">
            <Camera size={19} />
          </button>
          <span className="gx-rail-sep" />
          <button type="button" aria-label="Automatisation" data-tip="Automatisation">
            <Workflow size={19} />
          </button>
          <span className="spacer" />
        </aside>
        <div className="content">
          <div className="vs-page">
            <main className="oc-main">
              <div className="oc-body">
                <aside className="mq-cams">
                  <div className="lib-nav-section">
                    <span className="grow">Caméras</span>
                    <button type="button" className="icon-btn ghost" title="Ajouter une caméra">
                      <Plus size={15} />
                    </button>
                  </div>
                  {cams.map((c) => (
                    <div key={c.id} className={`mq-cam ${c.id === sel ? 'on' : ''} ${c.on ? '' : 'off'}`} onClick={() => setSel(c.id)}>
                      <span className="mq-cam-thumb">
                        <Picture cam={c} tab="image" view="picture" />
                      </span>
                      <span className="mq-cam-meta">
                        <b>{c.name}</b>
                        <small>
                          <span className={`oc-dot ${!c.on ? '' : TRACKERS[c.tracker] ? 'ok' : 'warn'}`} />
                          {!c.on ? 'Coupée' : TRACKERS[c.tracker] ? `${c.protocol === 'freed' ? 'FreeD' : 'OpenTrackIO'} · ${TRACKERS[c.tracker].hz} Hz` : 'Pas de tracking'}
                        </small>
                      </span>
                    </div>
                  ))}
                </aside>
                <div className="mq-stage">
                  <div className="mq-frame">
                    <Picture cam={cam} tab={tab} view={view} />
                    <span className="mq-badge">{state.text}</span>
                    {tab === 'mask' && (
                      <div className="segmented mq-views">
                        {(
                          [
                            ['picture', 'Image'],
                            ['mask', 'Masque'],
                            ['key', 'Incrustation'],
                          ] as const
                        ).map(([v, l]) => (
                          <button key={v} type="button" className={view === v ? 'on' : ''} onClick={() => setView(v)}>
                            {l}
                          </button>
                        ))}
                      </div>
                    )}
                    {tab === 'mask' && cam.front === 'chosen' && (
                      <div className="segmented mq-tools">
                        <button type="button" className="on" title="Peindre">
                          <Brush size={14} />
                        </button>
                        <button type="button" title="Gommer">
                          <Eraser size={14} />
                        </button>
                      </div>
                    )}
                  </div>
                </div>
                <aside className="oc-inspector">
                  <div className="oc-ins-head" style={{ ['--k' as string]: 'var(--accent-2)' }}>
                    <span className="oc-swatch" />
                    <div className="grow">
                      <small>{tab === 'image' ? 'Image' : tab === 'tracking' ? 'Tracking' : 'Masque'}</small>
                      <strong>{cam.name}</strong>
                    </div>
                    <OnSwitch on={cam.on} onChange={(on) => edit(() => ({ on }))} />
                  </div>

                  {tab === 'image' && (
                    <>
                      <Field label="Source">
                        <Dropdown value={cam.source} options={SOURCES} onChange={(v) => edit(() => ({ source: v }))} />
                      </Field>
                      <Field label="Type de caméra">
                        <Dropdown value={cam.model} options={MODELS} onChange={(v) => edit(() => ({ model: v, visca: v === 'am7' || v === 'fr7' || v === 'ue150' ? cam.visca : false }))} />
                      </Field>
                      {PTZ(cam) && (
                        <>
                          <div className="mq-sep" />
                          <div className="mq-row">
                            <span className="set-label">Contrôle VISCA</span>
                            <OnSwitch on={cam.visca} onChange={(v) => edit(() => ({ visca: v }))} />
                          </div>
                          {cam.visca && (
                            <>
                              <div className="mq-two">
                                <Field label="Adresse IP">
                                  <input className="mono" value={cam.ip} onChange={(e) => edit(() => ({ ip: e.target.value }))} />
                                </Field>
                                <Field label="Port">
                                  <input className="mono" value={cam.port} onChange={(e) => edit(() => ({ port: Number(e.target.value) || 0 }))} />
                                </Field>
                              </div>
                              <div className="mq-two">
                                <Field label="Identifiant">
                                  <input value={cam.user} autoComplete="off" onChange={(e) => edit(() => ({ user: e.target.value }))} />
                                </Field>
                                <Field label="Mot de passe">
                                  <span className="mq-pass">
                                    <input type={showPass ? 'text' : 'password'} value={cam.pass} autoComplete="new-password" onChange={(e) => edit(() => ({ pass: e.target.value }))} />
                                    <button type="button" className="icon-btn ghost" title={showPass ? 'Masquer' : 'Afficher'} onClick={() => setShowPass(!showPass)}>
                                      <Eye size={14} />
                                    </button>
                                  </span>
                                </Field>
                              </div>
                              <div className="mq-state">
                                <span className={`oc-dot ${cam.on && cam.ip ? (cam.pass ? 'ok' : 'warn') : ''}`} />
                                {!cam.on ? 'Coupée' : !cam.ip ? '—' : cam.pass ? 'Connectée' : 'Identifiants refusés'}
                              </div>
                              <div className="mq-ptz">
                                <Joystick onMove={(dx, dy) => move.current(dx, dy)} />
                                <div className="mq-zoom">
                                  <button type="button" className="icon-btn" title="Zoom avant" onClick={() => edit((c) => ({ zoom: Math.min(8, +(c.zoom + 0.2).toFixed(2)) }))}>
                                    <Plus size={14} />
                                  </button>
                                  <input type="range" min={1} max={8} step={0.05} value={cam.zoom} onChange={(e) => edit(() => ({ zoom: Number(e.target.value) }))} />
                                  <button type="button" className="icon-btn" title="Zoom arrière" onClick={() => edit((c) => ({ zoom: Math.max(1, +(c.zoom - 0.2).toFixed(2)) }))}>
                                    <Minus size={14} />
                                  </button>
                                </div>
                              </div>
                              <div className="mq-read">
                                <span>Pan</span>
                                <b>{fmt(cam.pan)}°</b>
                                <span>Tilt</span>
                                <b>{fmt(cam.tilt)}°</b>
                                <span>Zoom</span>
                                <b>{fmt(cam.zoom)}×</b>
                              </div>
                              <button type="button" className="btn small" onClick={() => edit(() => ({ pan: 0, tilt: 0, zoom: 1 }))}>
                                <Home size={13} /> Position de repos
                              </button>
                            </>
                          )}
                        </>
                      )}
                    </>
                  )}

                  {tab === 'tracking' && (
                    <>
                      <Field label="Protocole">
                        <div className="segmented mq-wide">
                          {(
                            [
                              ['opentrackio', 'OpenTrackIO'],
                              ['freed', 'FreeD'],
                            ] as const
                          ).map(([v, l]) => (
                            <button key={v} type="button" className={cam.protocol === v ? 'on' : ''} onClick={() => edit(() => ({ protocol: v, trackPort: v === 'freed' ? 40000 : 55555, tracker: '' }))}>
                              {l}
                            </button>
                          ))}
                        </div>
                      </Field>
                      <Field label="Système de tracking">
                        <Dropdown
                          value={cam.tracker}
                          placeholder="Aucun"
                          options={[{ value: '', label: 'Aucun' }, ...Object.entries(TRACKERS).filter(([, x]) => x.protocol === cam.protocol).map(([value, x]) => ({ value, label: x.label, note: x.note }))]}
                          onChange={(v) => edit(() => ({ tracker: v }))}
                        />
                      </Field>
                      <div className="mq-two">
                        <Field label="Port">
                          <input className="mono" value={cam.trackPort} onChange={(e) => edit(() => ({ trackPort: Number(e.target.value) || 0 }))} />
                        </Field>
                        <NumberField label="Retard" suffix="img" value={cam.delay} min={0} max={12} onChange={(v) => edit(() => ({ delay: v }))} />
                      </div>
                      <div className="mq-sep" />
                      <div className="mq-row">
                        <span className="set-label">Retour</span>
                        <span className="mq-state">
                          <span className={`oc-dot ${live ? 'ok' : cam.on ? 'warn' : ''}`} />
                          {live ? `${tr.hz} Hz · ${8 + (tick % 3)} ms` : cam.on ? 'Rien reçu' : 'Coupée'}
                        </span>
                      </div>
                      <div className="mq-read two">
                        <span>Pan</span>
                        <b>{live ? `${fmt(cam.pan + jitter(1), 2)}°` : '—'}</b>
                        <span>Tilt</span>
                        <b>{live ? `${fmt(cam.tilt + jitter(2), 2)}°` : '—'}</b>
                        <span>Roll</span>
                        <b>{live ? `${fmt(jitter(3), 2)}°` : '—'}</b>
                        <span>X</span>
                        <b>{live ? `${fmt(1.204 + jitter(4) / 10, 3)} m` : '—'}</b>
                        <span>Y</span>
                        <b>{live ? `${fmt(-3.512 + jitter(5) / 10, 3)} m` : '—'}</b>
                        <span>Z</span>
                        <b>{live ? `${fmt(1.62 + jitter(6) / 10, 3)} m` : '—'}</b>
                        <span>Focale</span>
                        <b>{live ? `${fmt(focal)} mm` : '—'}</b>
                        <span>Mise au point</span>
                        <b>{live ? `${fmt(3.2 + jitter(7), 2)} m` : '—'}</b>
                        <span>Paquets</span>
                        <b>{live ? '0 perdu' : '—'}</b>
                      </div>
                    </>
                  )}

                  {tab === 'mask' && (
                    <>
                      <Field label="Type">
                        <div className="segmented mq-wide">
                          {(
                            [
                              ['none', 'Aucun'],
                              ['auto', 'Auto'],
                              ['fine', 'IA'],
                              ['plate', 'Plateau'],
                            ] as const
                          ).map(([v, l]) => (
                            <button key={v} type="button" className={cam.mask === v ? 'on' : ''} onClick={() => edit(() => ({ mask: v }))}>
                              {l}
                            </button>
                          ))}
                        </div>
                      </Field>
                      {cam.mask !== 'none' && (
                        <>
                          <Field label="Calcul">
                            <div className="segmented mq-wide">
                              {(
                                [
                                  ['auto', 'Auto'],
                                  ['gpu', 'GPU'],
                                  ['cpu', 'CPU'],
                                ] as const
                              ).map(([v, l]) => (
                                <button key={v} type="button" className={cam.processor === v ? 'on' : ''} onClick={() => edit(() => ({ processor: v }))}>
                                  {l}
                                </button>
                              ))}
                            </div>
                          </Field>
                          {cam.mask === 'plate' && (
                            <div className="mq-plate">
                              <div className="mq-plate-grid">
                                {Array.from({ length: 24 }, (_, i) => (
                                  <i key={i} className={i % 7 === 5 || i === 17 ? '' : 'ok'} />
                                ))}
                              </div>
                              <button type="button" className="btn small">
                                <Radar size={13} /> Balayer le plateau
                              </button>
                            </div>
                          )}
                          <div className="mq-sep" />
                          <div className="mq-two">
                            <NumberField label="Contour" value={cam.contour} min={-10} max={10} onChange={(v) => edit(() => ({ contour: v }))} />
                            <NumberField label="Bord" value={cam.edge} min={0} max={100} suffix="%" onChange={(v) => edit(() => ({ edge: v }))} />
                            <NumberField label="Stabilité" value={cam.steady} min={0} max={100} suffix="%" onChange={(v) => edit(() => ({ steady: v }))} />
                            <NumberField label="Décalage" suffix="img" value={cam.shift} min={-3} max={3} onChange={(v) => edit(() => ({ shift: v }))} />
                          </div>
                          <Field label="Devant les graphiques">
                            <div className="segmented mq-wide">
                              {(
                                [
                                  ['all', 'Toutes les personnes'],
                                  ['chosen', 'Zones peintes'],
                                ] as const
                              ).map(([v, l]) => (
                                <button key={v} type="button" className={cam.front === v ? 'on' : ''} onClick={() => edit(() => ({ front: v }))}>
                                  {l}
                                </button>
                              ))}
                            </div>
                          </Field>
                        </>
                      )}
                    </>
                  )}
                </aside>
              </div>
              <nav className="oc-tabs" aria-label="Réglages de la caméra">
                {(
                  [
                    ['image', 'Image'],
                    ['tracking', 'Tracking'],
                    ['mask', 'Masque'],
                  ] as const
                ).map(([v, l]) => (
                  <button key={v} type="button" className={tab === v ? 'on' : ''} onClick={() => setTab(v)}>
                    {l}
                  </button>
                ))}
                <span className="oc-tabs-info">
                  {cam.name} · {SOURCES.find((s) => s.value === cam.source)?.label} · {tr ? (cam.protocol === 'freed' ? 'FreeD' : 'OpenTrackIO') : 'sans tracking'} · masque {({ none: 'aucun', auto: 'auto', fine: 'IA', plate: 'plateau' } as const)[cam.mask]}
                </span>
              </nav>
            </main>
          </div>
        </div>
      </div>
    </div>
  );
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
