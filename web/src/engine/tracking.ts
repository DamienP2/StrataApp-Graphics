import type React from 'react';
import { clientNow, useApp } from '../store';
import { useFrameNow } from './frameClock';
import { create } from 'zustand';
import type { CameraSample, Distortion, Template, TemplateTrack, Track } from './types';

/**
 * Camera tracking (mirror of cg_core::tracking): a template fixed to the set
 * keeps the direction its point was seen in when it was placed, and goes
 * where the camera sees that direction now. OpenTrackIO: Z up, Y forward, X
 * to the camera's right; pan, tilt, roll in degrees, intrinsic about Z, X
 * then Y.
 */

/** The FR7's full-frame sensor width (16:9 area), when the camera does not tell it. */
export const SENSOR_MM = 35.6;
/** The focal length assumed when the camera does not tell it. */
export const FOCAL_MM = 35;

type M3 = number[][];
const mul = (a: M3, b: M3): M3 => a.map((row) => [0, 1, 2].map((j) => row.reduce((s, v, k) => s + v * b[k][j], 0)));

function rotation(pan: number, tilt: number, roll: number): M3 {
  const [p, t, r] = [pan, tilt, roll].map((d) => (d * Math.PI) / 180);
  const z = [
    [Math.cos(p), -Math.sin(p), 0],
    [Math.sin(p), Math.cos(p), 0],
    [0, 0, 1],
  ];
  const x = [
    [1, 0, 0],
    [0, Math.cos(t), -Math.sin(t)],
    [0, Math.sin(t), Math.cos(t)],
  ];
  const y = [
    [Math.cos(r), 0, Math.sin(r)],
    [0, 1, 0],
    [-Math.sin(r), 0, Math.cos(r)],
  ];
  return mul(mul(z, x), y);
}

const focalPx = (focal: number | undefined, sensor: number | undefined, width: number) => ((focal || FOCAL_MM) / (sensor || SENSOR_MM)) * width;

/** The polynomial of a lens distortion. */
function poly(d: Distortion, x: number, y: number): [number, number] {
  const r2 = x * x + y * y;
  const k = 1 + r2 * ((d.k1 ?? 0) + r2 * ((d.k2 ?? 0) + r2 * (d.k3 ?? 0)));
  const [p1, p2] = [d.p1 ?? 0, d.p2 ?? 0];
  return [x * k + 2 * p1 * x * y + p2 * (r2 + 2 * x * x), y * k + p1 * (r2 + 2 * y * y) + 2 * p2 * x * y];
}

/** The point the polynomial takes to (x, y). */
function solve(d: Distortion, x: number, y: number): [number, number] {
  let [u, v] = [x, y];
  for (let i = 0; i < 20; i++) {
    const [a, b] = poly(d, u, v);
    u += x - a;
    v += y - b;
  }
  return [u, v];
}

const undistort = (d: Distortion, x: number, y: number) => (d.toUndistorted ? poly(d, x, y) : solve(d, x, y));
const distort = (d: Distortion, x: number, y: number) => (d.toUndistorted ? solve(d, x, y) : poly(d, x, y));

const apply3 = (m: M3, v: number[]) => [0, 1, 2].map((i) => m[i].reduce((s, x, k) => s + x * v[k], 0));
const back3 = (m: M3, v: number[]) => [0, 1, 2].map((i) => [0, 1, 2].reduce((s, k) => s + m[k][i] * v[k], 0));

/** How far the point (px, py) of a w × h picture moved, and how much bigger it looks; null when the camera looks away (mirror of cg_core::tracking::follow). */
export function follow(track: Track, cam: CameraSample, w: number, h: number, px: number, py: number): [number, number, number] | null {
  const fa = focalPx(track.focal, track.sensor, w);
  const fc = focalPx(cam.focal, cam.sensor || track.sensor, w);
  // The anchor's direction on the stage, the lens distortion of then taken out.
  let [x, y] = [(px - w / 2) / fa, (py - h / 2) / fa];
  if (track.distortion) [x, y] = undistort(track.distortion, x, y);
  const local = [x, 1, -y];
  const ra = rotation(track.pan, track.tilt, track.roll ?? 0);
  const rc = rotation(cam.pan, cam.tilt, cam.roll);
  const world = apply3(ra, local);
  // Near: a point of the scene, seen from where the optical centre is now.
  const near = (track.distance ?? 0) > 0;
  const depth = (track.distance ?? 0) / Math.hypot(...local);
  let d: number[];
  if (near) {
    const then = apply3(ra, [0, cam.pupil ?? 0, 0]);
    const now = apply3(rc, [0, cam.pupil ?? 0, 0]);
    d = back3(rc, [0, 1, 2].map((i) => then[i] + world[i] * depth - now[i]));
  } else d = back3(rc, world);
  if (d[1] <= 1e-6) return null;
  [x, y] = [d[0] / d[1], -d[2] / d[1]];
  if (cam.distortion) [x, y] = distort(cam.distortion, x, y);
  const u = fc * x + w / 2;
  const v = fc * y + h / 2;
  const scale = !track.zoom ? 1 : near ? ((fc / fa) * depth) / d[1] : fc / fa;
  return [u - px, v - py, scale];
}

/** The camera `cam` as an anchor (its lens kept), `distance` m away (0: far away). */
export const anchorFrom = (cam: CameraSample, zoom = true, distance = 0): Track => ({ pan: cam.pan, tilt: cam.tilt, roll: cam.roll, focal: cam.focal, sensor: cam.sensor, zoom, ...(distance > 0 ? { distance } : {}), ...(cam.distortion ? { distortion: cam.distortion } : {}) });

/** A camera's sample and when it is to be shown (server clock, ms; its delay added). */
export type TimedSample = CameraSample & { t: number };

/** Samples kept by camera (half a second at 50 a second). */
const KEPT = 25;
/** How far past the last sample a camera goes on at the same pace, in samples. */
const AHEAD = 3;

/** Where the tracked cameras look, by tracking input: the last samples, and the latest (what the pages show). */
export const useCameras = create<{ history: Record<string, TimedSample[]>; samples: Record<string, CameraSample> }>(() => ({ history: {}, samples: {} }));

/** How late each camera's newest samples came, ms (behind their time). */
const lateness: Record<string, number[]> = {};
/** How far behind its time a camera is shown, ms: as late as its samples come (nine in ten), so that it moves between samples received, not guessed ones. */
export function lagOf(id: string): number {
  const l = lateness[id];
  if (!l || l.length < 10) return 0;
  const sorted = [...l].sort((a, b) => a - b);
  return Math.min(60, Math.max(0, sorted[Math.floor(sorted.length * 0.9)]));
}

/** The samples the server sent (each with the ones before it) added to those kept. */
export function receiveCameras(sent: Record<string, TimedSample[]>) {
  const { history } = useCameras.getState();
  const now = clientNow() + (useApp.getState().serverOffset ?? 0);
  for (const [id, list] of Object.entries(sent)) {
    if (!list.length) continue;
    const l = (lateness[id] ??= []);
    l.push(now - list[list.length - 1].t);
    if (l.length > 100) l.shift();
  }
  const next: Record<string, TimedSample[]> = {};
  const samples: Record<string, CameraSample> = {};
  for (const [id, list] of Object.entries(sent)) {
    const kept = history[id] ?? [];
    const last = kept.length ? kept[kept.length - 1].t : -Infinity;
    // A camera started again: its clock too.
    const fresh = list.length && list[0].t < last - 1000 ? list : [...kept, ...list.filter((x) => x.t > last)];
    next[id] = fresh.slice(-KEPT);
    if (next[id].length) samples[id] = next[id][next[id].length - 1];
  }
  useCameras.setState({ history: next, samples });
}

/** The camera `k` of the way from `a` to `b` (mirror of cg_core::tracking::mix). */
export function mix(a: CameraSample, b: CameraSample, k: number): CameraSample {
  const lin = (x: number, y: number) => x + (y - x) * k;
  const ang = (x: number, y: number) => x + ((((y - x + 540) % 360) + 360) % 360 - 180) * k;
  return { ...b, pan: ang(a.pan, b.pan), tilt: ang(a.tilt, b.tilt), roll: ang(a.roll, b.roll), focal: lin(a.focal, b.focal), sensor: b.sensor, focus: lin(a.focus ?? 0, b.focus ?? 0), iris: lin(a.iris ?? 0, b.iris ?? 0), x: lin(a.x ?? 0, b.x ?? 0), y: lin(a.y ?? 0, b.y ?? 0), z: lin(a.z ?? 0, b.z ?? 0) };
}

/** Where the camera looks at `t` (server clock, ms): between the samples around then, on from the last a little while (mirror of the server's). */
export function cameraAt(list: TimedSample[] | undefined, t: number): CameraSample | undefined {
  if (!list?.length) return undefined;
  const i = list.findIndex((x) => x.t > t);
  if (i === 0) return list[0];
  if (list.length < 2) return list[0];
  const [a, b] = i < 0 ? [list[list.length - 2], list[list.length - 1]] : [list[i - 1], list[i]];
  const span = b.t - a.t;
  if (span <= 0) return b;
  return mix(a, b, Math.min((t - a.t) / span, 1 + AHEAD));
}

/** A template's camera while it uses it (tracking or mask). */
export const cameraOf = (t: Template | null | undefined): string | undefined => (t?.track?.camera && (t.track.tracking || t.track.mask) ? t.track.camera : undefined);
/** Its camera for its tracking (on, with a camera). */
export const trackedBy = (t: Template | null | undefined): string | undefined => (t?.track?.tracking && t.track.camera ? t.track.camera : undefined);
/** Its camera for its mask (on, with a camera). */
export const maskedBy = (t: Template | null | undefined): string | undefined => (t?.track?.mask && t.track.camera ? t.track.camera : undefined);

/**
 * Where a template fixed to the set goes (mirror of
 * cg_core::tracking::TemplateTrack::place): `[s, x, y]`, a point (px, py) of
 * its w × h picture at (px · s + x, py · s + y); its pose, moved as `cam`
 * sees the set it was placed on (none: at its pose). Null: the camera looks
 * away.
 */
export function placeOf(track: TemplateTrack, cam: CameraSample | undefined, w: number, h: number): [number, number, number] | null {
  const p = track.pose ?? { x: 0, y: 0, s: 1 };
  const s = p.s > 0 ? p.s : 1;
  if (!p.anchor || !cam) return [s, p.x, p.y];
  const [cx, cy] = p.at ?? [(w / 2) * s + p.x, (h / 2) * s + p.y];
  const m = follow(p.anchor, cam, w, h, cx, cy);
  if (!m) return null;
  const [dx, dy, k] = m;
  return [s * k, cx + dx + (p.x - cx) * k, cy + dy + (p.y - cy) * k];
}

/**
 * Where the template `t` is drawn now (re-renders the caller on each frame
 * while its camera moves it): `[s, x, y]` while its tracking is on (`on`),
 * null when the camera looks away, undefined: where it was designed.
 * `maxFps`: a monitor's pace.
 */
export function usePlace(t: Template | undefined, on: boolean, w: number, h: number, maxFps?: number): [number, number, number] | null | undefined {
  const id = on ? trackedBy(t) : undefined;
  const moving = !!id && !!t?.track?.pose?.anchor;
  const now = useFrameNow(moving, maxFps);
  const offset = useApp((s) => s.serverOffset);
  if (!id || !t?.track) return undefined;
  const cam = moving ? cameraAt(useCameras.getState().history[id], now + offset - lagOf(id)) : undefined;
  return placeOf(t.track, cam, w, h);
}

/** The CSS of a place (`usePlace`): moved and scaled from the top left; hidden when null. */
export const placeStyle = (p: [number, number, number] | null | undefined): React.CSSProperties | undefined =>
  p === undefined ? undefined : p === null ? { display: 'none' } : { transform: `translate(${p[1]}px, ${p[2]}px) scale(${p[0]})`, transformOrigin: '0 0' };

/** Height of the optical centre above the floor when the camera does not send its position, m (mirror of cg_core::tracking::LENS_HEIGHT_M). */
export const LENS_HEIGHT_M = 1.5;

/** The optical centre's height above the floor, and the camera's rotation. */
function overFloor(cam: CameraSample): { r: M3; centre: number[]; height: number } {
  const r = rotation(cam.pan, cam.tilt, cam.roll);
  const centre = apply3(r, [0, cam.pupil ?? 0, 0]);
  return { r, centre, height: ((cam.z ?? 0) > 0.01 ? cam.z! : LENS_HEIGHT_M) + centre[2] };
}

/** Where the point of the floor `x`, `y` m from below the optical centre (world axes) is seen in a w × h picture; null behind the camera. */
export function floorPoint(cam: CameraSample, w: number, h: number, x: number, y: number): [number, number] | null {
  const { r, height } = overFloor(cam);
  const d = back3(r, [x, y, -height]);
  if (d[1] <= 1e-3) return null;
  let [u, v] = [d[0] / d[1], -d[2] / d[1]];
  if (cam.distortion) [u, v] = distort(cam.distortion, u, v);
  const f = focalPx(cam.focal, cam.sensor, w);
  return [f * u + w / 2, f * v + h / 2];
}

