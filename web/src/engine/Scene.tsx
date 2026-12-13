import { SceneLayers } from './sceneLayers';
import { hasMarkup, plain, RichKeys, runs as richRuns, typedKeys } from './rich';
// HTML5 renderer: same conventions as crates/cg-render (box at x/y in parent
// space, rotate/scale around the anchor, crop as a reveal mask).
import { Boundary } from '../ui/Boundary';
import { Sparkles } from 'lucide-react';
import { t } from '../i18n';
import { withSettings } from './settings';
import { ValueMotionContext, valueTransform } from './valueMotion';
import { createContext, memo, use, useContext, useEffect, useMemo, useReducer, type CSSProperties } from 'react';
import { TimeContext, useLayerTime, type Motion } from './LiveTime';
import { col, cssColor, holdFrame, interpolateText, keepingRatios, layerDefault, num, transformText, parseHex, resolveLayer, tweakValue, type Resolved } from './evaluate';
import type { Data, FontStyle, GroupMask, Layer, LayerType, Template, TextAlign, Tweak, VerticalAlign } from './types';
import * as W from './widgets';
import { applyLogic, clockAt, targeted, logicUsesTime, measureLayer, patchedLayers, wiredLayers, withOutputs } from './logic';
import type { Clock } from './expr';
import { fitText, type Fitted } from './textFit';
import { applyMotion } from './motion';
import { expandLists, ROLL, rollClock } from './lists';
import { applyAnims, hasAnims } from './widgetAnims';
import { applyTrack, CutOff, isBehind, TemplateCamera, useTrackedCamera } from './tracking';
import { useFonts } from './fonts';
import { widgetOf } from '../widgets';
import { shownText } from '../widgets/text';

export { TimeContext } from './LiveTime';

/** Layers whose look depends on the clock: they alone are redrawn on each frame (useLayerTime). */
export const LIVE_TYPES: ReadonlySet<LayerType> = new Set(['clock', 'counter', 'progress', 'rotator', 'typewriter', 'slideshow', 'barChart']);

interface SceneProps {
  template: Template;
  frame: number;
  data: Data;
  /** Render hidden layers' ids for hit-testing in the designer. */
  interactive?: boolean;
  /** Properties a Logic changed on air (« Animate a property »), at this frame. */
  tweaks?: Tweak[];
}

export const LINE_HEIGHT = 1.2;

/** Layers changed by the template's logic graph (resolved values). */
const NO_LOGIC = new Map<string, Resolved>();
const LogicContext = createContext<Map<string, Resolved>>(NO_LOGIC);

/** How a legacy widget moves (see Motion): a clock with the wall clock, the others with their time on air. */
const legacyMotion = (l: Layer): Motion => (l.type === 'clock' ? 'wall' : LIVE_TYPES.has(l.type) ? 'age' : false);

/** How a text layer fits its box with these values (also for the Designer's and the Operator's warnings). */
export function fitLayer(layer: Layer & { type: 'text' }, r: Resolved, text: string): Fitted {
  return fitText(text, {
    fontFamily: layer.fontFamily,
    fontWeight: layer.fontWeight,
    size: num(r.fontSize),
    letterSpacing: num(r.letterSpacing),
    lineHeight: layer.lineHeight ?? LINE_HEIGHT,
    boxW: num(r.width),
    boxH: num(r.height),
    wrap: !!layer.wrap,
    overflow: layer.overflow ?? 'fit',
    squeeze: layer.squeeze ?? 0.8,
    minSize: layer.minSize ?? 0.6,
  });
}

export interface TextWarning {
  layer: Layer & { type: 'text' };
  ratio: number;
  overflows: boolean;
  /** Fields and data keys the text shows. */
  keys: string[];
}

/** Texts too long for their box with these values, at the on-air point: reduced under their warning, or not all shown. */
export function textWarnings(template: Template, data: Data): TextWarning[] {
  const hold = holdFrame(template);
  const out: TextWarning[] = [];
  for (const l of template.layers) {
    if (l.type !== 'text' || !l.visible || (l.overflow ?? 'fit') === 'visible') continue;
    const fit = fitLayer(l, resolveLayer(l, hold, data, hold), layerText(l, data, typedKeys(template)));
    if (fit.overflows || fit.ratio < (l.warnBelow ?? 0.8)) out.push({ layer: l, ratio: fit.ratio, overflows: fit.overflows, keys: [...l.text.matchAll(/\{\{(\w+)\}\}/g)].map((m) => m[1]) });
  }
  return out;
}

/** A text layer's text as shown (fields filled in, case changed). */
export const layerText = (layer: Layer & { type: 'text' }, data: Data, rich: (key: string) => boolean = () => false) => {
  const kase = (t: string) => (layer.uppercase ? t.toUpperCase() : transformText(t, layer.transform));
  // Styled parts (<b>…): the text without its tags.
  const rs = richRuns(layer.text, data, rich, kase);
  return rs ? rs.map((r) => r.text).join('') : kase(interpolateText(layer.text, data));
};

function layerStyle(layer: Layer, frame: number, data: Data, hold: number, logic?: Resolved): { style: CSSProperties; text?: string; src?: string; squeeze?: number; fit?: string } {
  const r = logic ?? resolveLayer(layer, frame, data, hold);
  const w = num(r.width);
  const h = num(r.height);
  // The position is a transform, not left/top: moving does not lay the page out again each
  // frame, and goes by fractions of a pixel. A layer that moves gets a layer of its own (rows going
  // by too: drawn once, carried along; cg-render: geometry_moving).
  const moves = layer.motion?.kind === 'crawl' || layer.motion?.kind === 'step' || (['x', 'y', 'rotation', 'scaleX', 'scaleY'] as const).some((p) => (layer.tracks[p]?.length ?? 0) > 1);
  const style: CSSProperties = {
    position: 'absolute',
    left: 0,
    top: 0,
    width: w,
    height: h,
    opacity: num(r.opacity),
    transformOrigin: `${num(r.anchorX) * 100}% ${num(r.anchorY) * 100}%`,
    transform: layerTransform(r),
    ...(moves ? { willChange: 'transform' } : {}),
    boxSizing: 'border-box',
  };
  const cl = num(r.cropLeft);
  const cr = num(r.cropRight);
  const ct = num(r.cropTop);
  const cb = num(r.cropBottom);
  if (cl > 0 || cr > 0 || ct > 0 || cb > 0) {
    const p = (v: number) => `${Math.min(1, Math.max(0, v)) * 100}%`;
    style.clipPath = `inset(${p(ct)} ${p(cr)} ${p(cb)} ${p(cl)})`;
  }
  // Drop shadow of the layer and its children, in its own space (cg-render draws the same); a Text has its own.
  // Its thickness first, then its drop shadow (cg-render: the same order).
  const filter = [layerDepth(layer, r), layerShadow(layer, r)].filter(Boolean).join(' ');
  if (filter) style.filter = filter;
  // The spec widgets draw everything inside their box (SpecWidget).
  if (widgetOf(layer)?.Render) return { style };
  const fill = cssColor(col(r.fill));
  const strokeW = num(r.strokeWidth);
  const stroke = cssColor(col(r.stroke));
  const strokeCss = (s: CSSProperties) => {
    if (strokeW > 0) {
      s.outline = `${strokeW}px solid ${stroke}`;
      s.outlineOffset = -strokeW / 2;
    }
  };
  switch (layer.type) {
    case 'group':
      if (layer.props.fill !== undefined || layer.tracks.fill) style.background = fill;
      if (layer.clip) style.overflow = 'hidden';
      style.borderRadius = num(r.cornerRadius);
      // A scrolling folder (lists.ts): faded at both ends of its axis.
      Object.assign(style, rollFade(layer, w, h));
      return { style };
    case 'rect':
      style.background = fill;
      style.borderRadius = num(r.cornerRadius);
      strokeCss(style);
      return { style };
    case 'ellipse':
      style.background = fill;
      style.borderRadius = '50%';
      strokeCss(style);
      return { style };
    case 'text': {
      // Too long for its box: narrower and smaller, "…", or cut.
      const fit = fitLayer(layer, r, layerText(layer, data));
      const text = fit.text;
      Object.assign(style, {
        display: 'flex',
        flexDirection: 'column',
        justifyContent: layer.verticalAlign === 'top' ? 'flex-start' : layer.verticalAlign === 'bottom' ? 'flex-end' : 'center',
        textAlign: layer.align,
        color: fill,
        fontFamily: `"${layer.fontFamily}", Inter, system-ui, sans-serif`,
        fontWeight: layer.fontWeight,
        fontSize: fit.size,
        letterSpacing: num(r.letterSpacing),
        lineHeight: layer.lineHeight ?? LINE_HEIGHT,
        textDecoration: layer.decoration === 'underline' ? 'underline' : layer.decoration === 'lineThrough' ? 'line-through' : undefined,
        textDecorationThickness: layer.decoration && layer.decoration !== 'none' ? `${Math.max(1, num(r.fontSize) * 0.06)}px` : undefined,
        textUnderlineOffset: layer.decoration === 'underline' ? `${num(r.fontSize) * 0.1}px` : undefined,
        // Wrapped already, as the Rust renderer does.
        whiteSpace: 'pre',
        overflow: fit.clip ? 'hidden' : 'visible',
        fontKerning: 'normal',
      } satisfies CSSProperties);
      if (strokeW > 0) (style as Record<string, unknown>).WebkitTextStroke = `${strokeW}px ${stroke}`;
      const warn = fit.overflows ? (layer.overflow === 'visible' ? 'overflows' : 'too long') : fit.ratio < (layer.warnBelow ?? 0.8) ? `${Math.round(fit.ratio * 100)} %` : undefined;
      return { style, text, squeeze: fit.squeeze, fit: warn };
    }
    case 'image':
      return { style, src: interpolateText(layer.src, data) };
    default:
      // Widgets draw their own content (see WidgetContent), inside their box.
      if (layer.type !== 'progress' && layer.type !== 'qrCode') style.overflow = 'hidden';
      return { style };
  }
}

/** The CSS filter of a layer's drop shadow (Layer.dropShadow), if it has one. */
/** Position, rotation, pseudo-3D turn, skew and scale round the anchor (cg-render: local_transform, draw_projected). */
export function layerTransform(r: Resolved): string {
  const rx = num(r.rotateX);
  const ry = num(r.rotateY);
  const turn = rx || ry ? ` perspective(${Math.max(1, num(r.perspective))}px) rotateX(${rx}deg) rotateY(${ry}deg)` : '';
  const kx = num(r.skewX);
  const ky = num(r.skewY);
  const skew = kx || ky ? ` skew(${kx}deg, ${ky}deg)` : '';
  return `translate(${num(r.x)}px, ${num(r.y)}px) rotate(${num(r.rotation)}deg)${turn}${skew} scale(${num(r.scaleX)}, ${num(r.scaleY)})`;
}

const SHAPED = new Set(['rect', 'ellipse', 'polygon', 'pen', 'text']);

/** The colour of a layer's thickness: its fill darker (shapes, texts), else a dark blue (cg-render: depth_color). */
function depthColor(layer: Layer, r: Resolved): string {
  if (!SHAPED.has(layer.type)) return 'rgb(58, 68, 118)';
  const c = col(r.fill);
  const v = (x: number) => Math.round(Math.min(1, Math.max(0, x * 0.45)) * 255);
  return `rgb(${v(c[0])}, ${v(c[1])}, ${v(c[2])})`;
}

/**
 * The thickness: the layer's shape stacked behind it one pixel further each time, away from the
 * eye (down right when it faces it). Each drop-shadow doubles the copies: n of them in log2 n
 * filters (cg-render: extrude).
 */
export function layerDepth(layer: Layer, r: Resolved): string | undefined {
  const n = Math.round(Math.min(400, num(r.depth)));
  if (n < 1) return undefined;
  let dx = -Math.sin((num(r.rotateY) * Math.PI) / 180);
  let dy = Math.sin((num(r.rotateX) * Math.PI) / 180);
  const len = Math.hypot(dx, dy);
  [dx, dy] = len < 1e-3 ? [Math.SQRT1_2, Math.SQRT1_2] : [dx / len, dy / len];
  const color = depthColor(layer, r);
  const steps: string[] = [];
  let covered = 0;
  for (let s = 1; covered < n; s *= 2) {
    const step = Math.min(s, n - covered);
    steps.push(`drop-shadow(${(dx * step).toFixed(3)}px ${(dy * step).toFixed(3)}px 0 ${color})`);
    covered += step;
  }
  return steps.join(' ');
}

export function layerShadow(layer: Layer, r: Resolved): string | undefined {
  if (!layer.dropShadow || layer.type === 'text') return undefined;
  const c = col(r.shadowColor);
  if (c[3] <= 0) return undefined;
  return `drop-shadow(${num(r.shadowX)}px ${num(r.shadowY)}px ${Math.max(0, num(r.shadowBlur))}px ${cssColor(c)})`;
}

const hexColor = (s: string, fallback = 'transparent') => {
  const c = parseHex(s);
  return c ? cssColor(c) : fallback;
};

const justify = (v: VerticalAlign) => (v === 'top' ? 'flex-start' : v === 'bottom' ? 'flex-end' : 'center');

/** A block of text in a box, laid out like the Rust text engine. */
function TextBox({ text, font, r, align, valign, box, color, stroke = true, opacity = 1 }: { text: string; font: FontStyle; r: Resolved; align: TextAlign; valign: VerticalAlign; box: [number, number, number, number]; color?: string; stroke?: boolean; opacity?: number }) {
  if (!text) return null;
  const strokeW = num(r.strokeWidth);
  const style: CSSProperties = {
    position: 'absolute',
    left: box[0],
    top: box[1],
    width: box[2],
    height: box[3],
    opacity,
    display: 'flex',
    flexDirection: 'column',
    justifyContent: justify(valign),
    textAlign: align,
    color: color ?? cssColor(col(r.fill)),
    fontFamily: `"${font.fontFamily}", Inter, system-ui, sans-serif`,
    fontWeight: font.fontWeight,
    fontSize: num(r.fontSize),
    letterSpacing: num(r.letterSpacing),
    lineHeight: LINE_HEIGHT,
    whiteSpace: 'pre',
    fontKerning: 'normal',
  };
  if (stroke && strokeW > 0) (style as Record<string, unknown>).WebkitTextStroke = `${strokeW}px ${cssColor(col(r.stroke))}`;
  return (
    <div style={style}>
      {text.split('\n').map((line, i) => (
        <div key={i} style={{ width: '100%' }}>
          {line || ' '}
        </div>
      ))}
    </div>
  );
}

function QrCode({ content, w, h, fill, background }: { content: string; w: number; h: number; fill: string; background: string }) {
  const [, rerender] = useReducer((x: number) => x + 1, 0);
  useEffect(() => W.onQrLoaded(rerender), []);
  const side = Math.min(w, h);
  const qr = content ? W.qrModules(content) : null;
  const rects: React.ReactNode[] = [];
  if (qr) {
    for (let i = 0; i < qr.modules.length; i++) {
      if (qr.modules[i] === '1') rects.push(<rect key={i} x={(i % qr.size) + 4} y={Math.floor(i / qr.size) + 4} width={1.02} height={1.02} />);
    }
  }
  const n = (qr?.size ?? 21) + 8;
  return (
    <svg style={{ position: 'absolute', left: (w - side) / 2, top: (h - side) / 2, width: side, height: side }} viewBox={`0 0 ${n} ${n}`} shapeRendering="crispEdges">
      <rect width={n} height={n} fill={background} />
      <g fill={fill}>{rects}</g>
    </svg>
  );
}

/** Content of a widget layer; reads the time context so only it re-renders. */
function WidgetContent({ layer, frame, data, hold }: { layer: Layer; frame: number; data: Data; hold: number }) {
  const base = useLayerTime(legacyMotion(layer));
  const time = base.layerAge ? { ...base, ageSecs: base.layerAge(layer) } : base;
  // Resolved once per frame of the timeline, not on each redraw of a moving widget.
  const resolved = useMemo(() => resolveLayer(layer, frame, data, hold), [layer, frame, data, hold]);
  const r = useContext(LogicContext).get(layer.id) ?? resolved;
  const w = num(r.width);
  const h = num(r.height);
  const age = time.ageSecs;
  const up = (s: string, font: FontStyle) => (font.uppercase ? s.toUpperCase() : s);
  switch (layer.type) {
    case 'clock':
      return <TextBox text={up(W.clockText(layer.mode, layer.format, layer.timezone, layer.target, data, time), layer)} font={layer} r={r} align={layer.align} valign={layer.verticalAlign} box={[0, 0, w, h]} />;
    case 'counter':
      return <TextBox text={up(W.counterText(layer, data, age), layer)} font={layer} r={r} align={layer.align} valign={layer.verticalAlign} box={[0, 0, w, h]} />;
    case 'typewriter':
      return <TextBox text={up(W.typewriterText(layer.text, layer.speed, layer.cursor, data, age), layer)} font={layer} r={r} align={layer.align} valign={layer.verticalAlign} box={[0, 0, w, h]} />;
    case 'rotator': {
      const items = W.lines(layer.text, data);
      if (!items.length) return null;
      const [idx, alpha] = W.rotatorState(items.length, layer.interval, layer.fade, age);
      return <TextBox text={up(items[idx], layer)} font={layer} r={r} align={layer.align} valign={layer.verticalAlign} box={[0, 0, w, h]} opacity={alpha} />;
    }
    case 'progress': {
      const ratio = W.progressRatio(layer.value, layer.max, layer.duration, data, age);
      const radius = num(r.cornerRadius);
      return (
        <>
          <div style={{ position: 'absolute', inset: 0, background: hexColor(layer.track), borderRadius: radius }} />
          <div style={{ position: 'absolute', left: 0, top: 0, height: h, width: w * ratio, background: cssColor(col(r.fill)), borderRadius: Math.min(radius, (w * ratio) / 2) }} />
        </>
      );
    }
    case 'slideshow': {
      const list = W.lines(layer.images, data);
      if (!list.length) return null;
      const [cur, next, mix] = W.slideshowState(list.length, layer.interval, layer.fade, age);
      const img = (src: string, opacity: number) => <img key={src + opacity} src={src} alt="" draggable={false} style={{ position: 'absolute', inset: 0, width: '100%', height: '100%', objectFit: layer.fit === 'stretch' ? 'fill' : layer.fit, opacity }} />;
      return (
        <>
          {img(list[cur], 1 - mix)}
          {mix > 0 && img(list[next], mix)}
        </>
      );
    }
    case 'qrCode':
      return <QrCode content={interpolateText(layer.data, data)} w={w} h={h} fill={cssColor(col(r.fill))} background={hexColor(layer.background, 'white')} />;
    case 'barChart': {
      const rows = W.chartRows(layer.text, data);
      if (!rows.length) return null;
      const total = rows.reduce((a, [, v]) => a + Math.max(0, v), 0);
      const max = rows.reduce((a, [, v]) => Math.max(a, v), 0);
      const g = W.grow(layer.duration, age);
      const rowH = h / rows.length;
      const [labelW, valueW] = [w * 0.28, w * 0.16];
      const barX = labelW + w * 0.02;
      const barW = Math.max(0, w - labelW - valueW - w * 0.04);
      const color = hexColor(layer.textColor, 'white');
      return (
        <>
          {rows.map(([label, v], i) => {
            const y = i * rowH;
            const bh = rowH * 0.56;
            const by = y + (rowH - bh) / 2;
            const frac = max > 0 ? Math.min(1, Math.max(0, v / max)) : 0;
            const shown = layer.percent ? `${W.formatNumber((total > 0 ? (v / total) * 100 : 0) * g, 0, false)}%` : W.formatNumber(v * g, Number.isInteger(v) ? 0 : 1, true);
            return (
              <div key={i}>
                <div style={{ position: 'absolute', left: barX, top: by, width: barW, height: bh, background: hexColor(layer.track), borderRadius: bh / 4 }} />
                <div style={{ position: 'absolute', left: barX, top: by, width: barW * frac * g, height: bh, background: cssColor(col(r.fill)), borderRadius: bh / 4 }} />
                <TextBox text={up(label, layer)} font={layer} r={r} align="left" valign="middle" box={[0, y, labelW, rowH]} color={color} stroke={false} />
                <TextBox text={shown} font={layer} r={r} align="right" valign="middle" box={[w - valueW, y, valueW, rowH]} color={color} stroke={false} />
              </div>
            );
          })}
        </>
      );
    }
    default:
      return null;
  }
}

/** A spec widget (web/src/widgets) drawing its layer; reads the time context so only it re-renders. */
function SpecWidget({ layer, frame, data, hold, interactive }: { layer: Layer; frame: number; data: Data; hold: number; interactive?: boolean }) {
  const def = widgetOf(layer)!;
  // Only a widget that moves is redrawn on each frame; one moving with its time only, without an operator state, stands still with it.
  const still = useContext(TimeContext);
  const base = useLayerTime(!def.live?.(layer as never) ? false : def.ageOnly && still.widgetState?.(layer.id) == null ? 'age' : 'wall');
  const time = base.layerAge ? { ...base, ageSecs: base.layerAge(layer) } : base;
  // Resolved once per frame of the timeline, not on each redraw of a moving widget.
  const resolved = useMemo(() => resolveLayer(layer, frame, data, hold), [layer, frame, data, hold]);
  const r = useContext(LogicContext).get(layer.id) ?? resolved;
  const Render = def.Render!;
  return (
    <Boundary resetKey={layer}>
      <Render layer={layer as never} r={r} w={num(r.width)} h={num(r.height)} data={data} time={time} state={time.widgetState?.(layer.id)} frame={frame} hold={hold} fps={time.fps ?? 50} designer={interactive} lang={time.lang || 'fr'} />
    </Boundary>
  );
}

const LayerNode = memo(function LayerNode({ layer, childrenOf, frame, data, hold, interactive }: { layer: Layer; childrenOf: Map<string | null, Layer[]>; frame: number; data: Data; hold: number; interactive?: boolean }) {
  const logic0 = useContext(LogicContext).get(layer.id);
  // A repeated movement (Layer.motion): follows the layer's age, also while it holds on air (the rest stands still).
  const lt = useLayerTime(layer.motion ? 'wall' : false);
  // A scrolling folder's moving group (`G~roll`): on the folder's clock (its Play / Pause / Reset).
  const clockOf = layer.motion && layer.id.endsWith(ROLL) ? (use(SceneLayers).find((l) => l.id === rollClock(layer.id)) ?? layer) : layer;
  const moved = layer.motion ? applyMotion(logic0 ?? resolveLayer(layer, frame, data, hold), layer.motion, frame, lt.fps ?? 50, lt.layerAge ? lt.layerAge(clockOf) : lt.ageSecs) : logic0;
  // Anchored to the scene: where its camera sees it now (redrawn on each sample).
  const tracked = useTrackedCamera(layer);
  const logic = tracked ? applyTrack(moved ?? resolveLayer(layer, frame, data, hold), layer.anchor!, tracked.cam, tracked.w, tracked.h) : moved;
  const framed = useContext(FramedContext);
  const logics = useContext(LogicContext);
  // Behind the people, the channel without its cut out: hidden, or drawn whole in front (Layer.uncut).
  const cutCtx = useContext(CutOff);
  const camId = useContext(TemplateCamera);
  const cutOff = typeof cutCtx === 'boolean' ? cutCtx : !camId || !!cutCtx[camId];
  const behind = isBehind(layer);
  const motion = useContext(ValueMotionContext);
  const moving = motion?.layers.get(layer.id);
  // The old values' pass of a value sliding or turning over: only the layers showing it.
  if (motion?.old && !moving && layer.type !== 'group') return null;
  if (behind && cutOff && layer.uncut !== 'front') return null;
  // Outside its span on the timeline: not shown (mirror of model::Layer::shown_at).
  if (layer.span && !(frame >= layer.span.from && frame < layer.span.to)) return null;
  const self = layer;
  const { style, text, src, squeeze = 1, fit } = layerStyle(layer, frame, data, hold, logic);
  const tf = moving ? valueTransform(moving[0], moving[1], motion!.old, typeof style.height === 'number' ? style.height : 0) : '';
  if (tf === null) return null;
  const kids = childrenOf.get(self.id) ?? [];
  const lines = text?.split('\n').map((line, i) => (
    <div key={i} style={{ width: '100%' }}>
      {line || ' '}
    </div>
  ));
  const body = (
    <>
      {lines && (squeeze < 1 ? <div style={{ width: `${100 / squeeze}%`, transform: `scaleX(${squeeze})`, transformOrigin: '0 0' }}>{lines}</div> : lines)}
      {src && layer.type === 'image' && <img src={src} alt="" draggable={false} style={{ width: '100%', height: '100%', objectFit: layer.fit === 'stretch' ? 'fill' : layer.fit, display: 'block' }} />}
      {widgetOf(layer)?.Render ? <SpecWidget layer={layer} frame={frame} data={data} hold={hold} interactive={interactive} /> : LIVE_TYPES.has(layer.type) || layer.type === 'qrCode' ? <WidgetContent layer={layer} frame={frame} data={data} hold={hold} /> : null}
      {layer.type === 'group' && layer.lottie !== undefined ? (
        <LottieKids group={layer} kids={kids} childrenOf={childrenOf} frame={frame} data={data} hold={hold} interactive={interactive} />
      ) : layer.type === 'group' && layer.mask && kids.some((k) => k.id === layer.mask!.layer) ? (
        // A mask folder: the others seen through its mask (mirror of cg-render's folder_cut).
        (() => {
          const gm = layer.mask!;
          const m = kids.find((k) => k.id === gm.layer)!;
          const mf = framed.has(m.id) ? frame : hold;
          const mr = logics.get(m.id) ?? resolveLayer(m, mf, data, hold);
          const ls = layerStyle(m, mf, data, hold, mr);
          const gw = typeof style.width === 'number' ? style.width : 0;
          const gh = typeof style.height === 'number' ? style.height : 0;
          const { position, left, top, width, height, transform, transformOrigin } = ls.style;
          return (
            <>
              {/* The mask, not drawn: its box only, to pick and move it in the Designer. */}
              {interactive && <div data-layer-id={m.id} style={{ position, left, top, width, height, transform, transformOrigin, pointerEvents: 'none' }} />}
            <div style={maskStyle(m, mr, gm, gw, gh, ls.src, m.type === 'text' ? shownText(m, data) : ls.text)}>
              <div style={{ position: 'absolute', left: gm.exclude ? MASK_PAD : 0, top: gm.exclude ? MASK_PAD : 0, width: gw, height: gh }}>
                {kids
                  .filter((k) => k.id !== m.id)
                  .map((k) => (
                    <LayerNode key={k.id} layer={k} childrenOf={childrenOf} frame={framed.has(k.id) ? frame : hold} data={data} hold={hold} interactive={interactive} />
                  ))}
              </div>
            </div>
            </>
          );
        })()
      ) : (
        kids.map((k) => <LayerNode key={k.id} layer={k} childrenOf={childrenOf} frame={framed.has(k.id) ? frame : hold} data={data} hold={hold} interactive={interactive} />)
      )}
      {interactive && layer.type === 'group' && layer.lottie !== undefined && !kids.length && <LottiePlaceholder />}
    </>
  );
  return (
    <div style={moving ? { ...style, overflow: 'hidden' } : style} data-layer-id={interactive ? layer.id : undefined} data-fit={interactive ? fit : undefined} data-behind={behind && !cutOff ? layer.id : undefined}>
      {moving ? (
        // Moved in its box, cut by it (mirror of the renderer's value_tf).
        <div style={{ position: 'absolute', inset: 0, display: style.display, flexDirection: style.flexDirection, justifyContent: style.justifyContent, alignItems: style.alignItems, transform: tf || undefined }}>{body}</div>
      ) : (
        body
      )}
    </div>
  );
});

/**
 * The mask of a scrolling folder (a clipping group with `roll.fade`): what it draws faded over
 * `fade` px at both ends of its axis, alpha 0 at the edge, 1 at `fade` px in, at most half its
 * box (lists.ts; cg-render: faded_box).
 */
function rollFade(layer: Layer, w: number, h: number): CSSProperties | undefined {
  const fade = layer.type === 'group' && layer.clip ? (layer.roll?.fade ?? 0) : 0;
  if (!(fade > 0)) return undefined;
  const up = layer.roll!.dir === 'up';
  const len = up ? h : w;
  const f = Math.min(fade, len / 2);
  const mask = `linear-gradient(to ${up ? 'bottom' : 'right'}, transparent 0px, #000 ${f}px, #000 ${len - f}px, transparent ${len}px)`;
  return { maskImage: mask, WebkitMaskImage: mask };
}

/** A list copy's text width on one line, as the Text widget shows it (tags out, fields filled in, case changed): lists.ts's measure. */
const listMeasure =
  (data: Data) =>
  (l: Layer, s: string): number => {
    if (l.type !== 'text') return 0;
    const t = interpolateText(hasMarkup(s) ? plain(s) : s, data);
    const shown = l.uppercase ? t.toUpperCase() : transformText(t, l.transform);
    const size = num(l.props.fontSize ?? layerDefault(l, 'fontSize'));
    const ls = num(l.props.letterSpacing ?? layerDefault(l, 'letterSpacing'));
    return Math.max(0, ...shown.split('\n').map((line) => W.textWidth(line, l.fontFamily, l.fontWeight, size, ls)));
  };

/** Room around a folder that excludes: its layers seen outside its box too. */
const MASK_PAD = 400;
const svgEsc = (v: string) => v.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/"/g, '&quot;');

/**
 * The CSS mask of a mask folder's layers, from its mask layer: its shape (a
 * box, an ellipse, a text) drawn in an SVG, softened, turned round when it
 * excludes; a picture masks with its own transparency.
 */
function maskStyle(m: Layer, r: Resolved, gm: GroupMask, gw: number, gh: number, src?: string, text?: string): CSSProperties {
  const pad = gm.exclude ? MASK_PAD : 0;
  const box: CSSProperties = { position: 'absolute', left: -pad, top: -pad, width: gw + 2 * pad, height: gh + 2 * pad };
  const w = num(r.width);
  const h = num(r.height);
  const op = gm.alpha ? num(r.opacity) * (col(r.fill)[3] ?? 1) : 1;
  // A picture: its own transparency, at its box (not turned).
  if (m.type === 'image' && src) {
    const at = `${pad + num(r.x)}px ${pad + num(r.y)}px`;
    const size = `${w}px ${h}px`;
    const img = `url("${src}")`;
    return gm.exclude
      ? { ...box, maskImage: `linear-gradient(#000, #000), ${img}`, maskSize: `100% 100%, ${size}`, maskPosition: `0 0, ${at}`, maskRepeat: 'no-repeat', maskComposite: 'exclude', WebkitMaskComposite: 'xor' }
      : { ...box, maskImage: img, maskSize: size, maskPosition: at, maskRepeat: 'no-repeat' };
  }
  const ax = num(r.anchorX) * w;
  const ay = num(r.anchorY) * h;
  const kx = Math.tan((num(r.skewX) * Math.PI) / 180);
  const ky = Math.tan((num(r.skewY) * Math.PI) / 180);
  const tf = `translate(${pad + num(r.x) + ax} ${pad + num(r.y) + ay}) rotate(${num(r.rotation)}) matrix(1 ${ky} ${kx} 1 0 0) scale(${num(r.scaleX)} ${num(r.scaleY)}) translate(${-ax} ${-ay})`;
  let shape: string;
  // A shape: its outline as it is drawn (rounded corners, star, polygon, pen…).
  const ol = widgetOf(m)?.outline?.(m as never, r, w, h);
  if (ol) shape = `<path d="${svgEsc(ol.d)}" fill-rule="${ol.rule ?? 'nonzero'}"/>`;
  else if ((m.type === 'text' || m.type === 'typewriter') && text) {
    const f = m as Layer & FontStyle;
    const size = num(r.fontSize) || 40;
    const anchor = f.align === 'center' ? 'middle' : f.align === 'right' ? 'end' : 'start';
    const x = f.align === 'center' ? w / 2 : f.align === 'right' ? w : 0;
    const lines = text.split('\n');
    const top = f.verticalAlign === 'bottom' ? h - lines.length * size * 1.2 : f.verticalAlign === 'middle' ? (h - lines.length * size * 1.2) / 2 : 0;
    shape = lines.map((line, i) => `<text x="${x}" y="${top + size * (0.95 + i * 1.2)}" font-family="${svgEsc(f.fontFamily ?? 'Inter')}, sans-serif" font-weight="${f.fontWeight ?? 700}" font-size="${size}" text-anchor="${anchor}">${svgEsc(line)}</text>`).join('');
  } else shape = `<rect width="${w}" height="${h}" rx="${num(r.cornerRadius) || 0}"/>`;
  const feather = gm.feather ?? 0;
  const blur = feather > 0 ? `<filter id="f" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="${feather / 2}"/></filter>` : '';
  const soft = feather > 0 ? ' filter="url(#f)"' : '';
  const W = gw + 2 * pad;
  const H = gh + 2 * pad;
  const svg = gm.exclude
    ? `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}"><defs>${blur}<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="${W}" height="${H}"><rect width="${W}" height="${H}" fill="#fff"/><g fill="#000" fill-opacity="${op}"${soft}><g transform="${tf}">${shape}</g></g></mask></defs><rect width="${W}" height="${H}" fill="#fff" mask="url(#m)"/></svg>`
    : `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}"><defs>${blur}</defs><g fill="#fff" fill-opacity="${op}"${soft}><g transform="${tf}">${shape}</g></g></svg>`;
  const url = `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
  return { ...box, maskImage: url, WebkitMaskImage: url, maskSize: '100% 100%', WebkitMaskSize: '100% 100%', maskRepeat: 'no-repeat', WebkitMaskRepeat: 'no-repeat' };
}

/** The layers of a Lottie group: at the group's own clock when the operator controls it (reads the time context so only it re-renders). */
function LottieKids({ group, kids, childrenOf, frame, data, hold, interactive }: { group: Layer; kids: Layer[]; childrenOf: Map<string | null, Layer[]>; frame: number; data: Data; hold: number; interactive?: boolean }) {
  // Played by its own clock (the operator controls it): redrawn on each frame while that clock runs.
  const f = W.lottieFrame(group, frame, hold, useLayerTime(useContext(TimeContext).clocked?.(group) ? 'age' : false));
  const framed = useContext(FramedContext);
  return (
    <>
      {kids.map((k) => (
        <LayerNode key={k.id} layer={k} childrenOf={childrenOf} frame={framed.has(k.id) ? f : hold} data={data} hold={hold} interactive={interactive} />
      ))}
    </>
  );
}

/** A Lottie layer with no file yet, in the Designer only (nothing goes on air). */
function LottiePlaceholder() {
  return (
    <div style={{ position: 'absolute', inset: 0, display: 'grid', placeItems: 'center', alignContent: 'center', gap: 10, border: '4px dashed rgba(255,255,255,.35)', borderRadius: 8, background: 'rgba(12,14,22,.45)', color: 'rgba(255,255,255,.7)', font: '600 26px Inter, sans-serif', textAlign: 'center', padding: 16 }}>
      <Sparkles size={44} />
      <div>{t('Animation (Lottie)')}</div>
      <div style={{ font: '500 18px Inter, sans-serif', opacity: 0.7 }}>{t('Choose a .json, .lottie or .zip file on the right')}</div>
    </div>
  );
}

/** The layers whose look changes with the playhead: animated properties, a pen drawing in, a Lottie, a logic target, or one of these inside. */
const FramedContext = createContext<ReadonlySet<string>>(new Set());

function framedLayers(layers: Layer[], childrenOf: Map<string | null, Layer[]>, logic: Template['logic']): Set<string> {
  const targets = wiredLayers(logic);
  const out = new Set<string>();
  const seen = new Set<string>();
  const visit = (l: Layer): boolean => {
    if (seen.has(l.id)) return out.has(l.id);
    seen.add(l.id);
    let on = l.type === 'pen' || (l.type === 'group' && l.lottie !== undefined) || targets.has(l.id) || !!l.span || Object.values(l.tracks ?? {}).some((t) => (t?.length ?? 0) > 0);
    for (const k of childrenOf.get(l.id) ?? []) on = visit(k) || on;
    if (on) out.add(l.id);
    return on;
  };
  layers.forEach(visit);
  return out;
}

export function childrenMap(layers: Layer[], includeHidden = false): Map<string | null, Layer[]> {
  const ids = new Set(layers.map((l) => l.id));
  const m = new Map<string | null, Layer[]>();
  for (const l of layers) {
    if (!includeHidden && !l.visible) continue;
    const parent = l.parent && ids.has(l.parent) ? l.parent : null;
    const arr = m.get(parent) ?? [];
    arr.push(l);
    m.set(parent, arr);
  }
  return m;
}

/** Renders a template at native resolution (the caller scales it). */
export const Scene = memo(function Scene(props: SceneProps) {
  // A graph reading the time (temps(), clignoter()…) follows the clock; the others the playhead only.
  return logicUsesTime(props.template.logic) ? <TimedScene {...props} /> : <SceneBody {...props} clock={clockAt(props.frame)} />;
});

function TimedScene(props: SceneProps) {
  const time = useContext(TimeContext);
  return <SceneBody {...props} clock={{ secs: time.ageSecs, nowMs: time.nowMs }} />;
}

function SceneBody({ template, frame, data, interactive, clock, tweaks }: SceneProps & { clock: Clock }) {
  // Settings exposed to the Operator, set from the data.
  template = withSettings(template, data);
  const holdAt = holdFrame(template);
  // The results of the calculations its Logic shows in texts ({{calc_…}}), the contents it sets.
  const computed = useMemo(() => withOutputs(template, frame, data, holdAt, resolveLayer, clock), [template, frame, data, clock.secs]); // eslint-disable-line react-hooks/exhaustive-deps
  data = computed;
  const patched = useMemo(() => patchedLayers(template, frame, data, holdAt, resolveLayer, clock), [template, frame, data, clock.secs]); // eslint-disable-line react-hooks/exhaustive-deps
  if (patched !== template.layers) template = { ...template, layers: patched };
  // Text measured by the logic and the lists changes when fonts finish loading.
  const fontsReady = useFonts((s) => s.ready);
  // A list folder's content once per row of its list, going by in its box (lists.ts; after the Logic, as cg-render's prepared()).
  const listed = useMemo(() => expandLists(template.layers, data, listMeasure(data)), [template.layers, data, fontsReady]); // eslint-disable-line react-hooks/exhaustive-deps
  if (listed !== template.layers) template = { ...template, layers: listed };
  // Kept from one frame to the next: the layers that do not change are not drawn again.
  const childrenOf = useMemo(() => childrenMap(template.layers), [template.layers]);
  const framed = useMemo(() => framedLayers(template.layers, childrenOf, template.logic), [template.layers, childrenOf, template.logic]);
  const hold = holdFrame(template);
  // Relations: resolve every layer, run the graph, keep the changed ones.
  const logic = useMemo(() => {
    if (!template.logic?.nodes.length && !tweaks?.length && !hasAnims(template)) return NO_LOGIC;
    const out = new Map<string, Resolved>();
    const values = new Map(template.layers.map((l) => [l.id, resolveLayer(l, frame, data, hold)]));
    if (template.logic?.nodes.length) {
      keepingRatios(template.layers, values, () => applyLogic(template.logic, values, data, measureLayer(template.layers, data, interpolateText), clock));
      for (const id of targeted(template.logic)) if (values.has(id)) out.set(id, values.get(id)!);
    }
    // Internal animations of its widgets playing now (their keyframes over the rest).
    for (const id of applyAnims(values, template, frame, clock.secs, data, hold)) out.set(id, values.get(id)!);
    // Properties a Logic changed on air (« Animate a property »).
    for (const tw of tweaks ?? []) {
      const v = values.get(tw.layer);
      if (!v) continue;
      const rec = v as unknown as Record<string, unknown>;
      rec[tw.prop] = tweakValue(tw, rec[tw.prop]);
      out.set(tw.layer, v);
    }
    return out;
  }, [template, frame, data, hold, fontsReady, clock.secs, tweaks]); // eslint-disable-line react-hooks/exhaustive-deps
  const rich = useMemo(() => typedKeys(template), [template.fields]);
  // The camera around it (the channel's on air, the Designer's preview), else the one a template of an older version chose.
  const outerCamera = useContext(TemplateCamera);
  return (
    <RichKeys.Provider value={rich}>
      <SceneLayers.Provider value={template.layers}>
      <LogicContext.Provider value={logic}>
      <FramedContext.Provider value={framed}>
      <TemplateCamera.Provider value={outerCamera ?? template.camera}>
        {(childrenOf.get(null) ?? []).map((l) => (
          // A layer that does not change with the playhead (nor anything inside it) is drawn once, not on each frame of the timeline.
          <LayerNode key={l.id} layer={l} childrenOf={childrenOf} frame={framed.has(l.id) ? frame : hold} data={data} hold={hold} interactive={interactive} />
        ))}
      </TemplateCamera.Provider>
      </FramedContext.Provider>
      </LogicContext.Provider>
      </SceneLayers.Provider>
    </RichKeys.Provider>
  );
}

/** Fixed-size canvas scaled to fit its container. */
export function Viewport({ width, height, scale, children, className, style }: { width: number; height: number; scale: number; children: React.ReactNode; className?: string; style?: CSSProperties }) {
  return (
    <div className={className} style={{ width: width * scale, height: height * scale, position: 'relative', overflow: 'hidden', ...style }}>
      <div style={{ width, height, transform: `scale(${scale})`, transformOrigin: '0 0', position: 'absolute', left: 0, top: 0 }}>{children}</div>
    </div>
  );
}
