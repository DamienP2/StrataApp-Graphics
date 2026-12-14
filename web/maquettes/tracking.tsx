// Maquette : le tracking et le masque par template. Designer : la caméra, le tracking et le masque dans
// les propriétés du template, l'image de la caméra derrière la scène et la pose de départ placée sur
// l'image. Opérateur : les zones Aperçu et À l'antenne, chacune avec Tracking et Masque. Faite avec les
// vrais composants et le vrai CSS de Graphics ; les données et l'image de la caméra sont fausses.
// Construite par docs/maquettes/build-tracking.mjs en un seul fichier : docs/maquettes/tracking.html.
import { StrictMode, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import '@strata/ui/media.css';
import '../src/styles.css';
import '../src/styles-light.css';
import '../src/outputs/streams.css';
import '../src/designer/tracking.css';
import {
  ChevronLeft,
  ChevronRight,
  CircleStop,
  Copy,
  Crosshair,
  Database,
  Eye,
  EyeOff,
  FolderOpen,
  GripVertical,
  History,
  LayoutTemplate,
  Library,
  Link2,
  MessagesSquare,
  Move,
  PenTool,
  Play,
  Plus,
  Radio,
  Redo2,
  Repeat,
  RotateCcw,
  Settings2,
  SkipBack,
  SkipForward,
  Square,
  Trash2,
  Type,
  Undo2,
  Upload,
  Users,
  Video,
  Image as ImageIcon,
  Pencil,
  BookmarkPlus,
  Check,
  SlidersHorizontal,
} from 'lucide-react';
import { setLang, t } from '../src/i18n';
import { Brand } from '../src/ui/Brand';
import { Dropdown } from '../src/ui/Dropdown';
import { NumberField } from '../src/ui/fields';
import { installTooltips } from '../src/ui/tooltips';

setLang('fr');
installTooltips();

const W = 1920;
const H = 1080;

// ---------- Les données ----------
type Kind = 'lower' | 'panel' | 'logo' | 'clock' | 'weather';
interface Pose {
  x: number;
  y: number;
  s: number;
}
interface Setup {
  camera: string;
  tracking: boolean;
  mask: boolean;
  pose: Pose;
}
interface Tpl {
  id: string;
  name: string;
  kind: Kind;
  zone: string;
  box: { x: number; y: number; w: number; h: number };
  layers: string[];
}
const ZONES: Record<string, { name: string; color: string; layer: number }> = {
  bas: { name: 'Bas', color: '#e0a13a', layer: 20 },
  plateau: { name: 'Plateau', color: '#5b8cff', layer: 10 },
  coin: { name: 'Coin', color: '#3fbf8f', layer: 30 },
};
const TPLS: Tpl[] = [
  { id: 'lower', name: 'Bandeau nom', kind: 'lower', zone: 'bas', box: { x: 120, y: 800, w: 1040, h: 160 }, layers: ['Fond', 'Nom', 'Fonction'] },
  { id: 'panel', name: 'Résultats', kind: 'panel', zone: 'plateau', box: { x: 1130, y: 330, w: 600, h: 420 }, layers: ['Panneau', 'Titre', 'Barres', 'Valeurs'] },
  { id: 'logo', name: 'Logo plateau', kind: 'logo', zone: 'plateau', box: { x: 200, y: 150, w: 420, h: 150 }, layers: ['Logo', 'Reflet'] },
  { id: 'weather', name: 'Météo', kind: 'weather', zone: 'plateau', box: { x: 1260, y: 640, w: 520, h: 300 }, layers: ['Fond', 'Ville', 'Température', 'Icône'] },
  { id: 'clock', name: 'Horloge', kind: 'clock', zone: 'coin', box: { x: 1600, y: 60, w: 220, h: 80 }, layers: ['Fond', 'Heure'] },
];
const CAMERAS = [
  { value: 'c1', label: 'PTZ plateau' },
  { value: 'c2', label: 'Grue' },
  { value: 'c3', label: 'PTZ invités' },
];
const rest = (tpl: Tpl): Pose => ({ x: tpl.box.x, y: tpl.box.y, s: 1 });
const START: Record<string, Setup> = {
  lower: { camera: 'c1', tracking: false, mask: true, pose: rest(TPLS[0]) },
  panel: { camera: 'c1', tracking: true, mask: true, pose: { x: 1080, y: 300, s: 1.1 } },
  logo: { camera: 'c1', tracking: true, mask: false, pose: rest(TPLS[2]) },
  weather: { camera: 'c1', tracking: false, mask: false, pose: rest(TPLS[3]) },
  clock: { camera: 'c1', tracking: false, mask: false, pose: rest(TPLS[4]) },
};
const same = (a: Setup, b: Setup) => JSON.stringify(a) === JSON.stringify(b);

interface Item {
  id: string;
  name: string;
  tpl: string;
}
const RUNDOWN: Item[] = [
  { id: 'r1', name: 'Claire Martin', tpl: 'lower' },
  { id: 'r2', name: 'Résultats 1er tour', tpl: 'panel' },
  { id: 'r3', name: 'Logo', tpl: 'logo' },
  { id: 'r4', name: 'Météo Lyon', tpl: 'weather' },
  { id: 'r5', name: 'Horloge', tpl: 'clock' },
];

// ---------- Une horloge pour tout ce qui bouge (la caméra, ce qui la suit) ----------
const subs = new Set<(t: number) => void>();
let raf = 0;
const loop = (now: number) => {
  subs.forEach((f) => f(now));
  raf = requestAnimationFrame(loop);
};
function useTick(fn: (t: number) => void) {
  const cur = useRef(fn);
  cur.current = fn;
  useEffect(() => {
    const f = (t: number) => cur.current(t);
    subs.add(f);
    if (subs.size === 1) raf = requestAnimationFrame(loop);
    return () => {
      subs.delete(f);
      if (!subs.size) cancelAnimationFrame(raf);
    };
  }, []);
}

/** Où regarde la caméra (un léger panoramique) : le décalage de l'image, en pixels de l'image. */
const panAt = (t: number) => ({ x: Math.sin(t / 2600) * 90, y: Math.sin(t / 3900) * 16 });
/** Où est la personne (0…1 de la largeur, dans le décor). */
const personAt = (t: number) => 0.56 + 0.24 * Math.sin(t / 4300);

// ---------- L'image de la caméra : un plateau et une personne qui marche ----------
function drawStudio(g: CanvasRenderingContext2D, cw: number, ch: number, t: number, pan: boolean, people: boolean) {
  const k = cw / W;
  const p = pan ? panAt(t) : { x: 0, y: 0 };
  g.clearRect(0, 0, cw, ch);
  g.save();
  g.scale(k, k);
  g.translate(-p.x, -p.y);
  if (!people) {
    const wall = g.createLinearGradient(0, -100, 0, H);
    wall.addColorStop(0, '#161b29');
    wall.addColorStop(0.62, '#28304a');
    wall.addColorStop(0.62, '#1a1d26');
    wall.addColorStop(1, '#0f1117');
    g.fillStyle = wall;
    g.fillRect(-300, -200, W + 600, H + 400);
    // Les colonnes de lumière
    for (let i = 0; i < 7; i++) {
      const x = -120 + i * 330;
      const lg = g.createLinearGradient(x, 0, x + 120, 0);
      lg.addColorStop(0, 'rgba(120,150,255,0)');
      lg.addColorStop(0.5, 'rgba(120,150,255,.13)');
      lg.addColorStop(1, 'rgba(120,150,255,0)');
      g.fillStyle = lg;
      g.fillRect(x, 40, 120, 630);
    }
    // L'écran du fond
    g.fillStyle = '#0d1530';
    g.fillRect(640, 150, 640, 330);
    const scr = g.createLinearGradient(640, 150, 1280, 480);
    scr.addColorStop(0, '#2849b8');
    scr.addColorStop(1, '#122062');
    g.fillStyle = scr;
    g.fillRect(652, 162, 616, 306);
    // Le sol
    g.strokeStyle = 'rgba(255,255,255,.06)';
    g.lineWidth = 2;
    for (let i = -12; i <= 12; i++) {
      g.beginPath();
      g.moveTo(W / 2 + i * 90, 670);
      g.lineTo(W / 2 + i * 260, H + 80);
      g.stroke();
    }
    for (let j = 0; j < 6; j++) {
      const y = 670 + Math.pow(j / 6, 1.7) * 480;
      g.beginPath();
      g.moveTo(-300, y);
      g.lineTo(W + 300, y);
      g.stroke();
    }
    // Le pupitre
    g.fillStyle = '#2b2f3d';
    g.beginPath();
    g.moveTo(180, 760);
    g.lineTo(560, 760);
    g.lineTo(600, 1000);
    g.lineTo(140, 1000);
    g.closePath();
    g.fill();
  }
  // La personne
  const x = personAt(t) * W;
  const sway = Math.sin(t / 380) * 6;
  g.fillStyle = '#6f5444';
  g.beginPath();
  g.ellipse(x + sway * 0.4, 395, 62, 82, 0, 0, Math.PI * 2);
  g.fill();
  g.fillStyle = '#2d3a5c';
  g.beginPath();
  g.moveTo(x - 175, H + 40);
  g.quadraticCurveTo(x - 190, 520, x - 40 + sway, 495);
  g.lineTo(x + 40 + sway, 495);
  g.quadraticCurveTo(x + 190, 520, x + 175, H + 40);
  g.closePath();
  g.fill();
  g.fillStyle = '#e8e8ee';
  g.beginPath();
  g.moveTo(x - 34 + sway, 497);
  g.lineTo(x + 34 + sway, 497);
  g.lineTo(x + sway, 600);
  g.closePath();
  g.fill();
  g.restore();
}

/** L'image de la caméra (`people` : la personne seule, détourée). `pan` : la caméra bouge. */
function Cam({ people = false, pan }: { people?: boolean; pan: boolean }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useTick((t) => {
    const c = ref.current;
    if (!c) return;
    const g = c.getContext('2d');
    if (g) drawStudio(g, c.width, c.height, t, pan, people);
  });
  return <canvas ref={ref} width={960} height={540} className="mq-cam" />;
}

/** Ce qui suit la caméra : décalé comme le décor à chaque image. */
function Follow({ on, children }: { on: boolean; children: React.ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useTick((t) => {
    const el = ref.current;
    if (!el) return;
    const p = on ? panAt(t) : { x: 0, y: 0 };
    el.style.transform = `translate(${-p.x}px, ${-p.y}px)`;
  });
  return (
    <div ref={ref} className="mq-layer">
      {children}
    </div>
  );
}

// ---------- Les templates (leur dessin, dans l'image 1920×1080) ----------
function Design({ tpl, item }: { tpl: Tpl; item?: Item }) {
  const b = tpl.box;
  const at: React.CSSProperties = { left: b.x, top: b.y, width: b.w, height: b.h };
  if (tpl.kind === 'lower')
    return (
      <div className="g g-lower" style={at}>
        <i />
        <b>{item?.name ?? 'Claire Martin'}</b>
        <span>Envoyée spéciale · Lyon</span>
      </div>
    );
  if (tpl.kind === 'panel')
    return (
      <div className="g g-panel" style={at}>
        <b>ÉLECTIONS 2026</b>
        {[
          ['Liste A', 38, '#e2574c'],
          ['Liste B', 27, '#4c7fe2'],
          ['Liste C', 19, '#3fbf8f'],
          ['Autres', 16, '#9a9fb5'],
        ].map(([n, v, c]) => (
          <div key={n as string} className="g-bar">
            <span>{n}</span>
            <i style={{ width: `${(v as number) * 2}%`, background: c as string }} />
            <em>{v} %</em>
          </div>
        ))}
      </div>
    );
  if (tpl.kind === 'logo')
    return (
      <div className="g g-logo" style={at}>
        <b>STRATA</b>
        <span>INFO</span>
      </div>
    );
  if (tpl.kind === 'weather')
    return (
      <div className="g g-weather" style={at}>
        <span>LYON</span>
        <b>14°</b>
        <i />
      </div>
    );
  return (
    <div className="g g-clock" style={at}>
      20:42
    </div>
  );
}

/** Le template à sa pose de départ (sans changer son dessin). */
function Posed({ tpl, pose, children }: { tpl: Tpl; pose: Pose; children: React.ReactNode }) {
  const b = tpl.box;
  return (
    <div className="mq-layer" style={{ transformOrigin: `${b.x}px ${b.y}px`, transform: `translate(${pose.x - b.x}px, ${pose.y - b.y}px) scale(${pose.s})` }}>
      {children}
    </div>
  );
}

/** L'image 1920×1080 à la taille de sa boîte. */
function useFit(pad = 0) {
  const ref = useRef<HTMLDivElement>(null);
  const [k, setK] = useState(0.3);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setK(Math.max(0.05, Math.min((el.clientWidth - pad * 2) / W, (el.clientHeight - pad * 2) / H))));
    ro.observe(el);
    return () => ro.disconnect();
  }, [pad]);
  return [ref, k] as const;
}

// ---------- Les deux commutateurs du Designer ----------
const Tog = ({ on, onClick, label, disabled }: { on: boolean; onClick: () => void; label: string; disabled?: boolean }) => (
  <button type="button" className={`wk-tog ${on ? 'on' : ''}`} aria-pressed={on} aria-label={label} disabled={disabled} onClick={onClick}>
    <i />
  </button>
);

// ---------- Designer ----------
function Designer({ draft, pub, setDraft, sel, setSel }: { draft: Record<string, Setup>; pub: Record<string, Setup>; setDraft: (id: string, s: Partial<Setup>) => void; sel: string; setSel: (id: string) => void }) {
  const tpl = TPLS.find((x) => x.id === sel)!;
  const s = draft[sel];
  const [showCam, setShowCam] = useState<Record<string, boolean>>({ panel: true });
  const [placing, setPlacing] = useState(false);
  const cam = !!showCam[sel] && (s.tracking || s.mask);
  useEffect(() => setPlacing(false), [sel]);
  useEffect(() => {
    if (!s.tracking) setPlacing(false);
  }, [s.tracking]);
  const [wrap, k] = useFit(28);
  const posed = s.tracking && (cam || placing);

  // Déplacer, mettre à l'échelle (la pose seulement)
  const drag = (e: React.PointerEvent, h: 'move' | 'nw' | 'ne' | 'sw' | 'se') => {
    e.preventDefault();
    e.stopPropagation();
    const start = { cx: e.clientX, cy: e.clientY, ...s.pose };
    const b = tpl.box;
    const fx = h === 'nw' || h === 'sw' ? start.x + b.w * start.s : start.x;
    const fy = h === 'nw' || h === 'ne' ? start.y + b.h * start.s : start.y;
    const move = (ev: PointerEvent) => {
      const dx = (ev.clientX - start.cx) / k;
      const dy = (ev.clientY - start.cy) / k;
      if (h === 'move') return setDraft(sel, { pose: { x: Math.round(start.x + dx), y: Math.round(start.y + dy), s: start.s } });
      const cx = (h === 'nw' || h === 'sw' ? start.x : start.x + b.w * start.s) + dx;
      const ns = Math.max(0.2, Math.min(4, Math.abs(cx - fx) / b.w));
      const r = Math.round(ns * 100) / 100;
      setDraft(sel, { pose: { s: r, x: Math.round(h === 'nw' || h === 'sw' ? fx - b.w * r : fx), y: Math.round(h === 'nw' || h === 'ne' ? fy - b.h * r : fy) } });
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };
  const moved = JSON.stringify(s.pose) !== JSON.stringify(rest(tpl));

  return (
    <div className="designer" style={{ ['--left-w' as string]: '320px', ['--right-w' as string]: '340px', ['--tl-h' as string]: '210px' }}>
      <aside className="panel left">
        <section className="project-panel">
          <header>
            <span>{t('Project')}</span>
            <button className="btn small pjp-logic">
              <Link2 size={13} /> {t('Logic · project')}
            </button>
          </header>
          <div className="pjp-body">
            <button className="pjp-name">
              <span>Journal 20h</span>
              <Pencil size={12} />
            </button>
          </div>
        </section>
        <div className="template-list">
          <header>
            <span>{t('Templates')}</span>
            <div className="header-actions">
              <button className="opx-add" title={t('New template')}>
                <Plus size={15} />
              </button>
            </div>
          </header>
          {TPLS.map((x) => {
            const d = draft[x.id];
            const z = ZONES[x.zone];
            return (
              <div key={x.id} className={`template-item ${x.id === sel ? 'selected' : ''}`} onClick={() => setSel(x.id)}>
                <span className="opx-grip">
                  <GripVertical size={13} />
                </span>
                <span className="mq-thumb">
                  <span className="mq-thumb-in" style={{ transform: `scale(${64 / W})` }}>
                    <Design tpl={x} />
                  </span>
                </span>
                <span className="tpl-text">
                  <span className="tpl-name">{x.name}</span>
                  <em className="tpl-zone" style={{ ['--zc' as string]: z.color }}>
                    {z.name}
                  </em>
                </span>
                <span className="mq-uses">
                  {d.tracking && (
                    <span title="Tracking">
                      <Crosshair size={12} />
                    </span>
                  )}
                  {d.mask && (
                    <span title="Masque">
                      <Users size={12} />
                    </span>
                  )}
                </span>
                {!same(d, pub[x.id]) && <span className="tpl-draft" title={t('Changes not in the Operator')} />}
                <div className="item-actions">
                  <button className="icon-btn ghost" title={t('Save in the library…')}>
                    <BookmarkPlus size={12} />
                  </button>
                  <button className="icon-btn ghost" title={t('Duplicate')}>
                    <Copy size={12} />
                  </button>
                  <button className="icon-btn ghost" title={t('Delete')}>
                    <Trash2 size={12} />
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      </aside>

      <main className="center">
        <div className="toolbar">
          <div className="format-bar">
            <button className="on">1080</button>
          </div>
          <div className="spacer" />
          <button className="btn small">
            <Link2 size={13} /> {t('Logic')}
          </button>
          <button className="btn small">
            <SlidersHorizontal size={13} /> {t('Display')}
          </button>
        </div>
        <div className="stage-holder">
          <div className="stage-wrap" ref={wrap}>
            <div className={`stage-frame ${cam ? 'bg-black' : 'bg-checker'}`} style={{ width: W * k, height: H * k, position: 'relative', overflow: 'hidden' }} data-testid="stage">
              <div className="mq-pic" style={{ transform: `scale(${k})` }}>
                {cam && <Cam pan={false} />}
                {posed ? (
                  <Posed tpl={tpl} pose={s.pose}>
                    <Design tpl={tpl} />
                  </Posed>
                ) : (
                  <div className="mq-layer">
                    <Design tpl={tpl} />
                  </div>
                )}
                {cam && s.mask && <Cam people pan={false} />}
              </div>
              {placing && (
                <>
                  <div className="mq-ghost" style={{ left: tpl.box.x * k, top: tpl.box.y * k, width: tpl.box.w * k, height: tpl.box.h * k }} />
                  <div className="mq-pose" data-testid="pose" style={{ left: s.pose.x * k, top: s.pose.y * k, width: tpl.box.w * s.pose.s * k, height: tpl.box.h * s.pose.s * k }} onPointerDown={(e) => drag(e, 'move')}>
                    {(['nw', 'ne', 'sw', 'se'] as const).map((h) => (
                      <span key={h} className={`mq-h ${h}`} onPointerDown={(e) => drag(e, h)} />
                    ))}
                  </div>
                </>
              )}
            </div>
            <div className="stage-info">
              {W}×{H} · {Math.round(k * 100)}%
            </div>
          </div>
        </div>
      </main>

      <aside className="panel right">
        <div className="inspector">
          <div className="pp-head">
            <span className="pp-type">
              <LayoutTemplate size={14} />
            </span>
            <input className="mq-name" value={tpl.name} readOnly />
          </div>
          {!same(s, pub[sel]) && (
            <div className="tpl-publish-row">
              <div className="publish publish-line">
                <span className="publish-draft">{t('Changes not in the Operator')}</span>
              </div>
            </div>
          )}
          <div className="tpl-props">
            <div className="tpl-field">
              <span className="tpl-label">{t('Duration')}</span>
              <span className="mq-ro">00:00:04:00</span>
            </div>
            <div className="tpl-field">
              <span className="tpl-label">
                {t('Zone')}
                <button className="icon-btn ghost tpl-zones-edit">
                  <Settings2 size={13} />
                </button>
              </span>
              <div className="tpl-zones" role="radiogroup">
                {Object.entries(ZONES).map(([id, z]) => (
                  <button key={id} role="radio" aria-checked={tpl.zone === id} className={tpl.zone === id ? 'on' : ''} style={{ ['--z' as string]: z.color }}>
                    <span className="zone-dot" />
                    <span className="tpl-zone-name">{z.name}</span>
                    <span className="tpl-zone-layer">L{z.layer}</span>
                    {tpl.zone === id && <Check size={13} />}
                  </button>
                ))}
              </div>
            </div>
          </div>

          <section className="insp-section ptk" data-testid="camera-section">
            <header>
              <span>Caméra</span>
            </header>
            <div className="ptk-body">
              <div className="ptk-row">
                <Video size={14} />
                <span>Caméra</span>
                <Dropdown value={s.camera} className="ptk-dd" options={CAMERAS} onChange={(v) => setDraft(sel, { camera: v })} />
              </div>
              <div className="ptk-row">
                <Crosshair size={14} />
                <span>Tracking</span>
                <Tog on={s.tracking} label="Tracking" onClick={() => setDraft(sel, { tracking: !s.tracking })} />
              </div>
              <div className="ptk-row">
                <Users size={14} />
                <span>Masque</span>
                <Tog on={s.mask} label="Masque" onClick={() => setDraft(sel, { mask: !s.mask })} />
              </div>
              {(s.tracking || s.mask) && (
                <div className="ptk-row">
                  <Eye size={14} />
                  <span>Caméra en fond</span>
                  <Tog on={!!showCam[sel]} label="Caméra en fond" onClick={() => setShowCam({ ...showCam, [sel]: !showCam[sel] })} />
                </div>
              )}
            </div>
          </section>

          {s.tracking && (
            <section className="insp-section ptk">
              <header>
                <span>Positionnement</span>
                {placing && (
                  <button className="icon-btn ghost mq-reset" title="Réinitialiser" disabled={!moved} onClick={() => setDraft(sel, { pose: rest(tpl) })} data-testid="reset">
                    <RotateCcw size={13} />
                  </button>
                )}
                <button className={`btn small ${placing ? 'on' : ''}`} aria-pressed={placing} data-testid="place" onClick={() => (setPlacing(!placing), !placing && setShowCam({ ...showCam, [sel]: true }))}>
                  <Move size={13} /> {placing ? 'Terminer' : 'Placer'}
                </button>
              </header>
              {placing && (
                <div className="ptk-body">
                  <div className="mq-stack">
                    <NumberField label="X" value={s.pose.x} suffix="px" onChange={(v) => setDraft(sel, { pose: { ...s.pose, x: Math.round(v) } })} />
                    <NumberField label="Y" value={s.pose.y} suffix="px" onChange={(v) => setDraft(sel, { pose: { ...s.pose, y: Math.round(v) } })} />
                    <NumberField label="Échelle" value={Math.round(s.pose.s * 100)} suffix="%" min={20} max={400} onChange={(v) => setDraft(sel, { pose: { ...s.pose, s: v / 100 } })} />
                  </div>
                </div>
              )}
            </section>
          )}
        </div>
      </aside>

      <div className="timeline-wrap">
        <div className="timeline">
          <div className="tl-toolbar">
            <div className="transport">
              <button className="icon-btn">
                <SkipBack size={15} />
              </button>
              <button className="icon-btn">
                <ChevronLeft size={15} />
              </button>
              <button className="icon-btn play">
                <Play size={16} />
              </button>
              <button className="icon-btn">
                <ChevronRight size={15} />
              </button>
              <button className="icon-btn">
                <SkipForward size={15} />
              </button>
              <span className="tp-sep" />
              <button className="icon-btn tl-loop">
                <Repeat size={14} />
              </button>
            </div>
            <div className="timecode">
              <strong>
                00:00:01:<em>12</em>
              </strong>
              <span>62 / 200</span>
            </div>
            <div className="spacer" />
          </div>
          <div className="tl-scroll">
            <div className="mq-tl">
              <div className="mq-tl-left">
                <div className="tl-corner">{t('Layers')}</div>
                {tpl.layers.map((l, i) => (
                  <div key={l} className="tl-label layer">
                    {i === 0 ? <ImageIcon size={13} className="layer-icon" /> : <Type size={13} className="layer-icon" />}
                    <span className="layer-name">{l}</span>
                  </div>
                ))}
              </div>
              <div className="mq-tl-right">
                <div className="mq-ruler">
                  {Array.from({ length: 9 }, (_, i) => (
                    <span key={i} style={{ left: `${i * 12.5}%` }}>
                      {i * 25}
                    </span>
                  ))}
                </div>
                {tpl.layers.map((l, i) => (
                  <div key={l} className="tl-row layer">
                    <div className="tl-bar" style={{ left: `${i * 4}%`, width: `${92 - i * 4}%` }} />
                  </div>
                ))}
                <span className="mq-head" style={{ left: '31%' }} />
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

// ---------- Opérateur ----------
interface Zone {
  item: string | null;
  tracking: boolean;
  mask: boolean;
  cam: boolean;
}
const zoneFor = (item: string | null, pub: Record<string, Setup>, was?: Zone): Zone => {
  const s = item ? pub[RUNDOWN.find((r) => r.id === item)!.tpl] : undefined;
  return { item, tracking: !!s?.tracking, mask: !!s?.mask, cam: was?.cam ?? true };
};

/** Une zone : son image (la caméra derrière si besoin) et ses deux commutateurs. */
function ZoneView({ title, zone, pub, onChange, testid }: { title: React.ReactNode; zone: Zone; pub: Record<string, Setup>; onChange: (z: Partial<Zone>) => void; testid: string }) {
  const item = zone.item ? RUNDOWN.find((r) => r.id === zone.item) : undefined;
  const tpl = item ? TPLS.find((x) => x.id === item.tpl) : undefined;
  const s = tpl ? pub[tpl.id] : undefined;
  const trk = !!s?.tracking && zone.tracking;
  const mask = !!s?.mask && zone.mask;
  const camOn = trk || mask;
  const cam = camOn && zone.cam;
  const [box, k] = useFit(0);
  const key = (on: boolean, uses: boolean, icon: React.ReactNode, label: string, flip: () => void) => (
    <button className={`opc-key ${uses && on ? 'ok' : 'off'}`} aria-pressed={uses && on} disabled={!uses} onClick={flip} data-testid={`${testid}-${label}`}>
      <span className="opc-key-top">
        {icon}
        <i className={`opc-dot ${uses && on ? 'ok' : 'idle'}`} />
      </span>
      <span className="opc-key-label">{label}</span>
    </button>
  );
  return (
    <section className="opx-pane mq-zone" data-testid={testid}>
      <header className="opx-head opx-mon-head">
        {title}
        {item && <span className="opx-mon-name">{item.name}</span>}
        <span className="spacer" />
      </header>
      <div className="opx-monitor">
        <div className="opx-screen" ref={box}>
          <div className="op-viewport mq-vp" style={{ width: W * k, height: H * k }}>
            <div className="mq-pic" style={{ transform: `scale(${k})` }}>
              {cam && <Cam pan />}
              {tpl && s && (
                <Follow on={trk}>
                  {s.tracking ? (
                    <Posed tpl={tpl} pose={s.pose}>
                      <Design tpl={tpl} item={item} />
                    </Posed>
                  ) : (
                    <Design tpl={tpl} item={item} />
                  )}
                </Follow>
              )}
              {cam && mask && <Cam people pan />}
            </div>
          </div>
        </div>
      </div>
      <div className="opc-keys">
        {key(zone.tracking, !!s?.tracking, <Crosshair size={14} />, 'Tracking', () => onChange({ tracking: !zone.tracking }))}
        {key(zone.mask, !!s?.mask, <Users size={14} />, 'Masque', () => onChange({ mask: !zone.mask }))}
        <span className="spacer" />
        {camOn && (
          <button className={`opc-show ${zone.cam ? 'on' : ''}`} aria-pressed={zone.cam} title={zone.cam ? 'Masquer la caméra' : 'Afficher la caméra'} data-testid={`${testid}-eye`} onClick={() => onChange({ cam: !zone.cam })}>
            {zone.cam ? <Eye size={14} /> : <EyeOff size={14} />}
          </button>
        )}
      </div>
    </section>
  );
}

function Operator({ pub }: { pub: Record<string, Setup> }) {
  const [pv, setPv] = useState<Zone>(() => zoneFor('r2', pub));
  const [air, setAir] = useState<Zone>(() => zoneFor('r1', pub));
  const cue = (id: string) => setPv(zoneFor(id, pub, pv));
  const take = (id = pv.item) => {
    if (!id) return;
    setAir(id === pv.item ? { ...pv, cam: air.cam } : zoneFor(id, pub, air));
    const i = RUNDOWN.findIndex((r) => r.id === id);
    const next = RUNDOWN[i + 1]?.id ?? null;
    if (next) setPv(zoneFor(next, pub, pv));
  };
  const nextItem = RUNDOWN.find((r) => r.id === pv.item);
  return (
    <div className="opl-page">
      <div className="opx" style={{ gridTemplateColumns: '320px 1px minmax(0, 1fr) 1px minmax(0, 1fr)' }}>
        <div className="opx-col">
          <section className="opx-pane grow">
            <header className="opx-head">
              <span className="opx-title">{t('Rundown')}</span>
              <button className="opx-add" title={t('Add a graphic from a template')}>
                <Plus size={15} />
              </button>
            </header>
            <div className="opx-scroll" data-testid="rundown">
              {RUNDOWN.map((r) => {
                const tpl = TPLS.find((x) => x.id === r.tpl)!;
                const z = ZONES[tpl.zone];
                const onAir = air.item === r.id;
                const cued = pv.item === r.id;
                return (
                  <div key={r.id} className={`opx-gr ${cued ? 'on cue' : ''} ${onAir ? 'air' : ''}`} onClick={() => cue(r.id)} data-testid={`row-${r.id}`}>
                    <span className="opx-grip">
                      <GripVertical size={14} />
                    </span>
                    <button
                      className={`opx-sq big ${onAir ? 'red' : cued ? 'cue' : ''}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        if (onAir) setAir({ ...air, item: null });
                        else take(r.id);
                      }}
                    >
                      {onAir ? <Square size={12} fill="currentColor" /> : cued ? <span className="opx-sq-cue">CUE</span> : <Play size={14} fill="currentColor" />}
                    </button>
                    <span className="opx-gr-main">
                      <strong>{r.name}</strong>
                      <span className="muted small opx-gr-line">
                        <span className="opx-zpill" style={{ ['--zc' as string]: z.color }}>
                          {z.name}
                        </span>
                        <span className="opx-gr-tpl">{tpl.name}</span>
                      </span>
                    </span>
                  </div>
                );
              })}
            </div>
          </section>
        </div>
        <div className="opx-gap" />
        <div className="opx-col">
          <ZoneView testid="preview" title={<span className="opx-title">{t('Preview')}</span>} zone={pv} pub={pub} onChange={(z) => setPv({ ...pv, ...z })} />
          <section className="opx-pane mq-values">
            {nextItem && (
              <div className="opx-tiles">
                <div className="opx-vt wide">
                  <div className="opx-vt-h">
                    <span className="opx-vt-l">Titre</span>
                  </div>
                  <input className="mq-in" value={nextItem.name} readOnly />
                </div>
              </div>
            )}
          </section>
        </div>
        <div className="opx-gap" />
        <div className="opx-col">
          <ZoneView testid="air" title={<span className={`opx-title ${air.item ? 'live' : ''}`}>● {t('On air')}</span>} zone={air} pub={pub} onChange={(z) => setAir({ ...air, ...z })} />
          <section className="opx-pane mq-values">
            {!air.item && <div className="mq-empty">{t('Nothing on air')}</div>}
          </section>
        </div>
      </div>
      <footer className="ux1-transport">
        <button className="opx-btn big red" disabled={!pv.item} onClick={() => take()} data-testid="next">
          <Play size={16} fill="currentColor" /> NEXT
          {nextItem && <span className="opx-next-name">{nextItem.name}</span>}
        </button>
        <button className="opx-btn" disabled={!air.item} onClick={() => setAir({ ...air, item: null })}>
          <CircleStop size={16} /> OUT
        </button>
        <span className="spacer" />
      </footer>
    </div>
  );
}

// ---------- La page ----------
function App() {
  const [page, setPage] = useState<'designer' | 'operator'>('designer');
  // Le logo : une modification en attente, pour la voir dès l'ouverture.
  const [draft, setDraftAll] = useState<Record<string, Setup>>(() => ({ ...START, logo: { ...START.logo, pose: { x: 240, y: 170, s: 0.9 } } }));
  const [pub, setPub] = useState<Record<string, Setup>>(START);
  const [sel, setSel] = useState('panel');
  const setDraft = (id: string, p: Partial<Setup>) => setDraftAll((d) => ({ ...d, [id]: { ...d[id], ...p } }));
  const count = TPLS.filter((x) => !same(draft[x.id], pub[x.id])).length;
  const rail = (on: boolean, Icon: typeof PenTool, label: string, go?: () => void) => (
    <button type="button" className={on ? 'on' : ''} aria-current={on ? 'page' : undefined} aria-label={label} data-tip={label} onClick={go}>
      <Icon size={19} />
    </button>
  );
  return (
    <div className="app">
      <nav className="topbar">
        <Brand />
        <div className="gx-title">Journal 20h</div>
        <div className="spacer" />
        <div className="topbar-slot">
          {page === 'designer' && (
            <>
              <button className="top-tool" disabled>
                <Undo2 size={15} />
              </button>
              <button className="top-tool" disabled>
                <Redo2 size={15} />
              </button>
              <div className="history-menu">
                <button className="top-tool">
                  <History size={15} />
                  <span className="pjp-count">v7</span>
                </button>
              </div>
              {count > 0 && (
                <button className="icon-btn ghost" title={t('Discard every unpublished change')} onClick={() => setDraftAll(pub)} data-testid="discard">
                  <RotateCcw size={14} />
                </button>
              )}
              <button className={`btn small primary ux2-publish ${count ? 'pending' : ''}`} disabled={!count} onClick={() => setPub(draft)} data-testid="publish">
                <Upload size={13} /> {t('Publish')}
              </button>
            </>
          )}
        </div>
      </nav>
      <div className="gx-body">
        <aside className="gx-rail" aria-label="Pages">
          {rail(false, FolderOpen, t('Projects'))}
          <span className="gx-rail-sep" />
          {rail(page === 'designer', PenTool, t('Designer'), () => setPage('designer'))}
          {rail(page === 'operator', Radio, t('Operator'), () => setPage('operator'))}
          {rail(false, MessagesSquare, t('Social'))}
          {rail(false, Database, t('Data'))}
          {rail(false, Library, t('Library'))}
          <span className="spacer" />
        </aside>
        <div className="content">{page === 'designer' ? <Designer draft={draft} pub={pub} setDraft={setDraft} sel={sel} setSel={setSel} /> : <Operator pub={pub} />}</div>
      </div>
    </div>
  );
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
