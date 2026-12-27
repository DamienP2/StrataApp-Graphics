import { useEffect, useRef } from 'react';
import { receiveCameras, type TimedSample } from './engine/tracking';
import { locale, setLang, t } from './i18n';
import { setTheme } from './theme';
import { friendlyError } from './ui/serverError';
import { create } from 'zustand';
import { useData } from './data/dataStore';
import { designTemplates } from './engine/drafts';
import { apiUrl, PUBLIC } from './publicPage';
import { setDefaultTz } from './engine/expr';
import { designView, type ChannelInfo, type ChannelState, type Command, type DataStatus, type Project, type ProjectSummary, type RundownItem, type Template, type User, type WidgetDef, type Zone } from './engine/types';

type ServerEvent =
  | { type: 'hello'; user: User | null; serverName: string; serverTime: number; timezone: string; channels: ChannelInfo[]; projects: ProjectSummary[]; hands?: Record<string, Hand> }
  | { type: 'project'; project: Project }
  /** A project saved with only this template (or draft) changed or added. */
  | { type: 'projectTemplate'; projectId: string; draft: boolean; template: Template }
  | { type: 'projectDeleted'; id: string }
  | { type: 'channels'; channels: ChannelInfo[] }
  | { type: 'channel'; channelId: string; state: ChannelState; serverTime: number }
  | { type: 'data'; source: string; status: DataStatus }
  | { type: 'lock'; projectId: string; templateId: string; lock: EditLock | null; takenFrom: string | null }
  | { type: 'folders'; folders: Folders }
  | { type: 'changed'; what: string }
  | { type: 'presence'; present: Present[] }
  | { type: 'zoneLocks'; channelId: string; locks: ZoneLock[]; takenFrom: string | null }
  | { type: 'hand'; channelId: string; hand: Hand }
  | { type: 'error'; message: string }
  | { type: 'sessionEnded' }
  | { type: 'cameras'; cameras: Record<string, TimedSample[]>; serverTime: number };

/** Someone with the Operator open on a channel. */
export interface Present {
  userId: string;
  userName: string;
  channelId: string;
}

/** A zone of a channel held by one operator. */
export interface ZoneLock {
  zone: string;
  userId: string;
  userName: string;
  since: number;
}

/** The station that drives a channel, alone (crates/cg-server/src/hands.rs). */
export interface Hand {
  id: string;
  name: string;
}

/** Folders of the project list (one level) and the folder of each project. */
export interface Folders {
  folders: string[];
  assign: Record<string, string>;
}

interface Toast {
  id: number;
  message: string;
  kind: 'error' | 'info';
}

export interface AuthState {
  needsSetup: boolean;
  user: User | null;
  serverName: string;
  publicOutputs: boolean;
  /** Strata Core as the browser sees it (back, sign out); none outside the Core. */
  cockpit?: string | null;
  timezone?: string;
  prepares?: boolean;
}

/** The Core's address, with `?logout=1` (the Core closes its session) or as it is. */
/** Graphics' settings in the Core (Strata Core › Applications › Graphics), or one of their tabs. */
export function coreSettingsUrl(tab = ''): string {
  const path = `reglages/applis/graphics${tab ? `/${tab}` : ''}`;
  try {
    return new URL(path, new URL(cockpitUrl(), location.href)).toString();
  } catch {
    return `/${path}`;
  }
}

/** A page of the Core, at its address. */
function coreUrl(path: string): string {
  try {
    return new URL(path, new URL(cockpitUrl(), location.href)).toString();
  } catch {
    return `/${path}`;
  }
}

/** The line of an input of Graphics in Flux › Gestion des flux (its source is chosen there). */
export const inputFlowUrl = (input: string) => coreUrl(`reglages/flux/gestion/sorties/plugins#${encodeURIComponent(`in:graphics/${input}`)}`);
/** The line of an output of the Core (`ndi`, `sdi`, `2110`, `stream`) in Flux › Gestion des flux. */
export const outputFlowUrl = (id: string, kind: string) => coreUrl(`reglages/flux/gestion/sorties/${kind === 'stream' ? 'ip' : kind}#${encodeURIComponent(id)}`);
/** The sources of the Core, in Flux › Gestion des flux. */
export const sourcesFlowUrl = () => coreUrl('reglages/flux/gestion/entrees/tous');

export function cockpitUrl(logout = false): string {
  const base = useApp.getState().auth?.cockpit || '/';
  if (!logout) return base;
  try {
    const u = new URL(base, location.href);
    u.searchParams.set('logout', '1');
    return u.toString();
  } catch {
    return base;
  }
}

/** Channel state plus when it arrived, to extrapolate widget time. */
export interface Live {
  state: ChannelState;
  /** Client clock (ms) when received. */
  at: number;
}

interface AppStore {
  auth: AuthState | null;
  /** Signed out by a sign-in of the same user on another computer. */
  elsewhere: boolean;
  /** The production station this computer is (declared in Strata Core › Stations): none, the Operator drives a simulation (unknown: undefined). */
  station?: { id: string; name: string; rooms: string[] } | null;
  /** The real channels this station drives (it has access to them). */
  stationChannels: string[];
  /** The channels it prepares (null: not known yet). */
  stationPrep: string[] | null;
  /** The station that drives each channel (none: free), and who this one is among them. */
  hands: Record<string, Hand>;
  handId: string | null;
  /** Connections to the server so far (a new one: the engine may have restarted). */
  connections?: number;
  /** The Designer is open: `project` is as it designs it (settings waiting for Publish). */
  designing?: boolean;
  setDesigning: (on: boolean) => void;
  connected: boolean;
  /** Server clock − client clock, ms. */
  serverOffset: number;
  timezone: string;
  channels: ChannelInfo[];
  projects: ProjectSummary[];
  folders: Folders;
  /** Full projects received so far. */
  full: Record<string, Project>;
  live: Record<string, Live>;
  /** Project being designed, or loaded on the operated channel. */
  projectId: string | null;
  project: Project | null;
  channelId: string | null;
  toasts: Toast[];
  /** Who has the Operator open, on which channel. */
  presence: Present[];
  /** Zones held by operators, per channel. */
  zoneLocks: Record<string, ZoneLock[]>;

  init: () => Promise<void>;
  connect: (outputChannel?: string) => void;
  openProject: (id: string | null) => Promise<void>;
  selectChannel: (id: string | null) => void;
  command: (cmd: Command, channelId?: string) => void;
  /** False when refused (already toasted). */
  loadOnChannel: (channelId: string, projectId: string | null) => Promise<boolean>;
  /** False when not saved (already toasted). */
  /** Saved in `projectId` (default: the open project). */
  saveTemplate: (t: Template, projectId?: string) => Promise<boolean>;
  /** Saves a widget built with the Builder in the project. */
  saveWidget: (w: WidgetDef, projectId?: string) => Promise<boolean>;
  deleteTemplate: (id: string) => Promise<void>;
  saveRundown: (r: RundownItem[]) => Promise<void>;
  saveZones: (z: Zone[]) => Promise<boolean>;
  saveFolders: (f: Folders) => Promise<void>;
  toast: (message: string, kind?: Toast['kind']) => void;
}

let socket: WebSocket | null = null;
/** The WebSocket was connected before (a hello after it is a reconnection). */
let reconnected = false;

/** `p` with a template (or draft) replaced, or added when new: as the server
 * changed it (crates/cg-server/src/state.rs, apply_template). */
function withTemplate(p: Project | undefined, draft: boolean, t: Template): Project | undefined {
  if (!p) return undefined;
  const list = (draft ? p.drafts : p.templates) ?? [];
  const at = list.findIndex((x) => x.id === t.id);
  const next = at < 0 ? [...list, t] : list.map((x, i) => (i === at ? t : x));
  return draft ? { ...p, drafts: next } : { ...p, templates: next };
}

/** The client's clock, on the same steady scale as the animation frames. */
export const clientNow = () => performance.timeOrigin + performance.now();

/*
 * Server clock − client clock. Each message gives it minus its trip over the
 * network, which varies by a few ms from one to the next: the least delayed
 * of the last ones is kept, and it changes only by a real step, so what moves
 * by the clock (a ticker) never jumps back and forth.
 */
const offsetSamples: number[] = [];
let steadyOffset: number | null = null;
/** For the HTML5 output's diagnostics (`?debug`): messages received and how late each one came. */
export const clockStats = { arrivals: [] as { at: number; delay: number }[], offset: 0, steps: 0 };
function clockOffset(serverTime: number, now: number): number {
  const before = steadyOffset;
  clockStats.arrivals.push({ at: now, delay: now - serverTime });
  if (clockStats.arrivals.length > 400) clockStats.arrivals.splice(0, 100);
  offsetSamples.push(serverTime - now);
  if (offsetSamples.length > 64) offsetSamples.shift();
  const best = Math.max(...offsetSamples);
  if (steadyOffset === null || Math.abs(best - steadyOffset) > 30) steadyOffset = best;
  if (before !== null && before !== steadyOffset) clockStats.steps++;
  clockStats.offset = steadyOffset;
  return steadyOffset;
}
let toastId = 0;

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

/** API key used instead of the session cookie (pages embedded in other
 *  applications: newsroom MOS plugin). */
let apiKey: string | null = null;
export const setApiKey = (k: string | null) => void (apiKey = k);

/** A designer's edit lock on a template. */
export interface EditLock {
  userId: string;
  userName: string;
  client: string;
  since: number;
}

/** Lock changes pushed by the server (`detail`: the event). */
export const lockEvents = new EventTarget();

/** Other server events, by their `type` (`detail`: the event). */
export const serverEvents = new EventTarget();

/** Sends a message on the socket (dropped while disconnected). */
export function sendWs(msg: object) {
  if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(msg));
}

/** Lists changed by another client (`media`, `media:<project>`, `sources`, `config`). */
export const changeEvents = new EventTarget();

/** Calls `fn` whenever another client changes `what`. */
export function useChanged(what: string, fn: () => void) {
  const ref = useRef(fn);
  ref.current = fn;
  useEffect(() => {
    const h = () => ref.current();
    changeEvents.addEventListener(what, h);
    return () => changeEvents.removeEventListener(what, h);
  }, [what]);
}

/** This browser tab, for designer edit locks. */
export const clientId = typeof crypto !== 'undefined' && 'randomUUID' in crypto ? crypto.randomUUID() : String(Math.random()).slice(2);

export async function api<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { 'X-Strata-Client': clientId };
  // A file goes as it is; anything else as JSON.
  const raw = typeof Blob !== 'undefined' && body instanceof Blob;
  if (body !== undefined) headers['Content-Type'] = raw ? (body as Blob).type || 'application/octet-stream' : 'application/json';
  if (apiKey) headers.Authorization = `Bearer ${apiKey}`;
  const res = await fetch(path, {
    method,
    credentials: 'same-origin',
    headers,
    body: body === undefined ? undefined : raw ? (body as Blob) : JSON.stringify(body),
  });
  // No one said by the Core any more (a public address of the relay never says who it is).
  if (res.status === 401 && !path.startsWith('/api/auth/') && !PUBLIC.some((p) => path.startsWith(p))) {
    const a = useApp.getState().auth;
    if (a?.user) useApp.setState({ auth: { ...a, user: null } });
  }
  if (!res.ok) throw new ApiError(res.status, (await res.text()) || res.statusText);
  const text = await res.text();
  return (text ? JSON.parse(text) : undefined) as T;
}

const errText = (e: unknown) => friendlyError(e instanceof Error ? e.message : String(e));

/** This computer prepares the channel. */
export const preparesChannel = (s: AppStore, id: string) => !s.stationPrep || s.stationPrep.includes(id);
/** This computer prepares or drives the channel: else it is not offered. */
export const hasChannel = (s: AppStore, id: string) => preparesChannel(s, id) || s.stationChannels.includes(id);

export const useApp = create<AppStore>((set, get) => {
  /** Keeps `project` in sync with the cache and the selection. */
  // The Designer works on the settings waiting for Publish; the Operator on the published ones.
  const select = (projectId: string | null, full = get().full) => {
    const p = (projectId && full[projectId]) || null;
    return { projectId, project: p && get().designing ? designView(p) : p };
  };
  /** The production station of this computer (the Core says) and the channels it drives. */
  const loadStation = () =>
    api<{ station: AppStore['station']; channels: string[]; prep?: string[]; prepares?: boolean; hand?: string | null }>('GET', '/api/station').then(
      (r) => {
        set({ station: r.station, stationChannels: r.channels ?? [], stationPrep: r.prep ?? null, handId: r.hand ?? null });
        const { auth } = get();
        if (auth?.user && auth.user.prepares !== r.prepares) set({ auth: { ...auth, user: { ...auth.user, prepares: r.prepares } } });
      },
      () => {},
    );

  return {
    auth: null,
    elsewhere: false,
    connected: false,
    setDesigning(on) {
      if (!!get().designing === on) return;
      set({ designing: on });
      set(select(get().projectId));
    },
    serverOffset: 0,
    timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    channels: [],
    stationChannels: [],
    stationPrep: null,
    hands: {},
    handId: null,
    projects: [],
    folders: { folders: [], assign: {} },
    full: {},
    live: {},
    projectId: null,
    project: null,
    channelId: null,
    toasts: [],
    presence: [],
    zoneLocks: {},

    async init() {
      try {
        const auth = await api<AuthState>('GET', '/api/auth/state');
        if (auth.user) auth.user.prepares = auth.prepares;
        // The user's language before anything is drawn.
        setLang(auth.user?.lang);
        // …and their colour theme (the browser's copy only paints the first frame).
        if (auth.user) setTheme(auth.user.theme || 'dark');
        set({ auth });
      } catch (e) {
        get().toast(t('Cannot reach the server: {error}', { error: errText(e) }), 'error');
        setTimeout(() => get().init(), 2000);
      }
    },

    connect(outputChannel) {
      if (socket) return;
      const q = outputChannel ? `?channel=${encodeURIComponent(outputChannel)}` : '';
      const url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}${apiUrl(`/ws${q}`)}`;
      let delay = 500;
      const open = () => {
        const ws = new WebSocket(url);
        socket = ws;
        ws.onopen = () => {
          delay = 500;
          set({ connected: true });
        };
        ws.onclose = () => {
          set({ connected: false });
          if (socket === ws) socket = null;
          // Logged out: do not hammer the server.
          if (!outputChannel && !get().auth?.user) return;
          setTimeout(() => !socket && open(), delay);
          delay = Math.min(delay * 2, 5000);
        };
        ws.onmessage = (ev) => {
          const msg = JSON.parse(ev.data) as ServerEvent;
          const now = clientNow();
          switch (msg.type) {
            case 'hello': {
              setDefaultTz(msg.timezone);
              set({ channels: msg.channels, timezone: msg.timezone, serverOffset: clockOffset(msg.serverTime, now), connections: (get().connections ?? 0) + 1 });
              if (!outputChannel) {
                set({ projects: msg.projects, hands: msg.hands ?? {} });
                api<Folders>('GET', '/api/folders').then((folders) => set({ folders }), () => {});
                loadStation();
              }
              // Refresh projects edited while we were away (not on the first
              // connection: the page has just opened the project itself).
              const { projectId } = get();
              if (projectId && !outputChannel && reconnected) get().openProject(projectId);
              reconnected = true;
              break;
            }
            case 'projectTemplate':
            case 'project': {
              const project = msg.type === 'project' ? msg.project : withTemplate(get().full[msg.projectId], msg.draft, msg.template);
              // A template of a project not open here: nothing to update.
              if (!project) break;
              const full = { ...get().full, [project.id]: project };
              const { id, name, description, width, height, frameRate, rundown } = project;
              const design = designTemplates(project);
              const summary: ProjectSummary = { id, name, description: description ?? '', width, height, frameRate, templates: design.length, rundown: rundown.length, cover: design[0]?.id, modifiedAt: Date.now() };
              const projects = get().projects.some((p) => p.id === id) ? get().projects.map((p) => (p.id === id ? summary : p)) : [...get().projects, summary];
              set({ full, projects: outputChannel ? get().projects : projects, ...select(get().projectId, full) });
              break;
            }
            case 'projectDeleted': {
              const full = { ...get().full };
              delete full[msg.id];
              set({ full, projects: get().projects.filter((p) => p.id !== msg.id), ...select(get().projectId === msg.id ? null : get().projectId, full) });
              break;
            }
            case 'folders':
              set({ folders: msg.folders });
              break;
            case 'changed':
              changeEvents.dispatchEvent(new CustomEvent(msg.what));
              // The channels may have changed: what this station drives.
              if (msg.what === 'config' && !outputChannel) loadStation();
              if (msg.what === 'sources') void useData.getState().load();
              break;
            case 'channels':
              set({ channels: msg.channels });
              break;
            case 'channel': {
              // When the server made this state, on our clock: what moves on from it does not
              // take the network's and the page's uneven delays for motion.
              const offset = clockOffset(msg.serverTime, now);
              set({ live: { ...get().live, [msg.channelId]: { state: msg.state, at: Math.min(now, msg.serverTime - offset) } }, serverOffset: offset });
              break;
            }
            case 'lock':
              lockEvents.dispatchEvent(new CustomEvent('lock', { detail: msg }));
              break;
            case 'data':
              useData.getState().onStatus(msg.source, msg.status);
              break;
            case 'presence':
              set({ presence: msg.present });
              break;
            case 'zoneLocks':
              set({ zoneLocks: { ...get().zoneLocks, [msg.channelId]: msg.locks } });
              serverEvents.dispatchEvent(new CustomEvent('zoneLocks', { detail: msg }));
              break;
            case 'hand':
              set({ hands: { ...get().hands, [msg.channelId]: msg.hand } });
              break;
            case 'error':
              get().toast(friendlyError(msg.message), 'error');
              break;
            case 'cameras': {
              const offset = clockOffset(msg.serverTime, now);
              if (offset !== get().serverOffset) set({ serverOffset: offset });
              receiveCameras(msg.cameras);
              break;
            }
            case 'sessionEnded': {
              // The same user signed in on another computer: back to the sign-in, saying why.
              const a = get().auth;
              set({ elsewhere: true, ...(a ? { auth: { ...a, user: null } } : {}) });
              break;
            }
            default:
              // Events other parts of the app listen to (`asRun`, `schedule`…).
              serverEvents.dispatchEvent(new CustomEvent((msg as { type: string }).type, { detail: msg }));
          }
        };
      };
      open();
    },

    async openProject(id) {
      set(select(id));
      if (!id) return;
      try {
        const p = await api<Project>('GET', `/api/projects/${encodeURIComponent(id)}`);
        const full = { ...get().full, [id]: p };
        set({ full, ...select(get().projectId, full) });
      } catch (e) {
        get().toast(t('Cannot open the project: {error}', { error: errText(e) }), 'error');
      }
    },

    selectChannel(id) {
      set({ channelId: id });
    },

    command(cmd, channelId = get().channelId ?? undefined) {
      if (!channelId) return;
      if (socket?.readyState === WebSocket.OPEN) {
        const { buses, ...command } = cmd;
        socket.send(JSON.stringify({ type: 'command', channelId, command, buses }));
      }
      else api('POST', `/api/channels/${encodeURIComponent(channelId)}/command`, cmd).catch((e) => get().toast(errText(e), 'error'));
    },

    async loadOnChannel(channelId, projectId) {
      try {
        await api('PUT', `/api/channels/${encodeURIComponent(channelId)}/project`, { projectId });
        return true;
      } catch (e) {
        get().toast(errText(e), 'error');
        return false;
      }
    },

    async saveTemplate(tpl, projectId) {
      const pid = projectId ?? get().projectId;
      if (!pid) return false;
      try {
        await api('PUT', `/api/projects/${encodeURIComponent(pid)}/templates/${encodeURIComponent(tpl.id)}`, tpl);
        return true;
      } catch (e) {
        get().toast(t('Save failed: {error}', { error: errText(e) }), 'error');
        return false;
      }
    },

    async saveWidget(w, projectId) {
      const pid = projectId ?? get().projectId;
      if (!pid) return false;
      // At once in the open project: its templates and the Operator read it.
      const full = get().full[pid];
      if (full) {
        const widgets = [...(full.widgets ?? []).filter((x) => x.id !== w.id), w];
        const next = { ...get().full, [pid]: { ...full, widgets } };
        set({ full: next, ...(get().projectId === pid ? select(pid, next) : {}) });
      }
      try {
        await api('PUT', `/api/projects/${encodeURIComponent(pid)}/widgets/${encodeURIComponent(w.id)}`, w);
        return true;
      } catch (e) {
        get().toast(t('Save failed: {error}', { error: errText(e) }), 'error');
        return false;
      }
    },

    async deleteTemplate(id) {
      const pid = get().projectId;
      if (!pid) return;
      await api('DELETE', `/api/projects/${encodeURIComponent(pid)}/templates/${encodeURIComponent(id)}`);
    },

    async saveRundown(r) {
      const p = get().project;
      if (!p) return;
      const before = p.rundown;
      const full = { ...get().full, [p.id]: { ...(get().full[p.id] ?? p), rundown: r } };
      set({ full, ...select(p.id, full) });
      try {
        // Only this change: another operator's edits made meanwhile are kept.
        await api('PUT', `/api/projects/${encodeURIComponent(p.id)}/rundown`, { base: before, rundown: r });
      } catch (e) {
        // Not saved: back to what the server has, so Take does not use it.
        const cur = get().full[p.id];
        if (cur && cur.rundown === r) {
          const back = { ...get().full, [p.id]: { ...cur, rundown: before } };
          set({ full: back, ...select(p.id, back) });
        }
        get().toast(t('Save failed: {error}', { error: errText(e) }), 'error');
      }
    },

    async saveZones(zones) {
      const p = get().project;
      if (!p) return false;
      try {
        await api('PUT', `/api/projects/${encodeURIComponent(p.id)}/zones`, zones);
        return true;
      } catch (e) {
        get().toast(errText(e), 'error');
        return false;
      }
    },

    async saveFolders(f) {
      set({ folders: f });
      try {
        set({ folders: await api<Folders>('PUT', '/api/folders', f) });
      } catch (e) {
        get().toast(errText(e), 'error');
      }
    },

    toast(message, kind = 'info') {
      // The browser's own words for a request that got no answer (« Failed to fetch »…).
      const offline = /Failed to fetch|NetworkError when attempting to fetch resource\.?|Load failed|Network request failed/g;
      message = message.replace(offline, (m) => (m === message.trim() ? t('The server does not answer') : t('the server does not answer')));
      const id = ++toastId;
      set({ toasts: [...get().toasts, { id, message, kind }] });
      setTimeout(() => set({ toasts: get().toasts.filter((t) => t.id !== id) }), 4000);
    },
  };
});

/** A file of a media library. */
export interface MediaFile {
  name: string;
  src: string;
  size: number;
  modified: number;
  kind: 'image' | 'video' | 'audio' | 'font' | 'other';
  /** The name shown instead of the file's, given in the library. */
  label?: string;
}

/** Media library URL: a project's, or the one shared by every project. */
export const mediaUrl = (projectId?: string | null) => (projectId ? `/api/projects/${encodeURIComponent(projectId)}/media` : '/api/media');

export const mediaName = (fileName: string) => fileName.replace(/[^A-Za-z0-9._-]/g, '_').replace(/^\.+/, '') || 'file';

const gbText = (n: number) => t('{n} GB', { n: (n / 1024 ** 3).toLocaleString(locale(), { maximumFractionDigits: 1 }) });

/** The room of the media space (Strata Core › Graphics › Storage): a file too big, or one past
 * the limit, is refused before it is sent (the server refuses it too). */
export async function checkRoom(size: number): Promise<void> {
  let r: { limit: number; used: number; maxFile: number };
  try {
    r = await api('GET', '/api/storage');
  } catch {
    return;
  }
  if (r.maxFile > 0 && size > r.maxFile) throw new Error(t('File too large: {max} at most.', { max: gbText(r.maxFile) }));
  if (r.limit > 0 && r.used + size > r.limit)
    throw new Error(t('The Media space is full ({used} of {limit}): remove media, or raise its limit in Strata Core.', { used: gbText(r.used), limit: gbText(r.limit) }));
}

/** Uploads a file to a media library (the project's when given) and returns its URL. */
export async function uploadAsset(file: File, projectId?: string | null, onProgress?: (fraction: number) => void): Promise<string> {
  await checkRoom(file.size);
  const url = `${mediaUrl(projectId)}/${encodeURIComponent(mediaName(file.name))}`;
  // XMLHttpRequest: fetch has no upload progress.
  const xhr = new XMLHttpRequest();
  const done = new Promise<string>((resolve, reject) => {
    xhr.onload = () => (xhr.status < 300 ? resolve((JSON.parse(xhr.responseText) as MediaFile).src) : reject(new Error(xhr.responseText || xhr.statusText)));
    xhr.onerror = () => reject(new Error(t('Upload failed')));
  });
  xhr.upload.onprogress = (e) => e.lengthComputable && onProgress?.(e.loaded / e.total);
  xhr.open('PUT', url);
  xhr.withCredentials = true;
  if (apiKey) xhr.setRequestHeader('Authorization', `Bearer ${apiKey}`);
  xhr.send(file);
  return done;
}

/** Imports an After Effects composition (Bodymovin / LottieFiles export) as a new template. */
export async function importAfterEffects(projectId: string, file: File, layersOnly = false): Promise<{ template: Template; warnings: string[] }> {
  const name = file.name.replace(/\.(json|zip|lottie|mogrt)$/i, '');
  const res = await fetch(`/api/projects/${encodeURIComponent(projectId)}/import/after-effects?name=${encodeURIComponent(name)}${layersOnly ? '&layersOnly=true' : ''}`, {
    method: 'POST',
    body: file,
    credentials: 'same-origin',
    headers: apiKey ? { Authorization: `Bearer ${apiKey}` } : undefined,
  });
  if (!res.ok) throw new Error((await res.text()) || res.statusText);
  return res.json();
}

type Who = User | null | undefined;

/** Le droit `right` de cette personne (`strata-app.toml` ; un administrateur de Strata les a tous). */
export const has = (u: Who, right: string) => !!u?.rights?.includes(`graphics.${right}`);

/** Un droit qui change le contenu : depuis un poste qui prépare un canal. */
const prepares = (right: string) => (u: Who) => has(u, right) && u?.prepares !== false;
const right = (id: string) => (u: Who) => has(u, id);

/** Chaque geste a son droit (crates/cg-server/src/rights.rs), qui n'en donne aucun autre. */
export const can = {
  // Antenne
  operate: right('operate'),
  load: right('load'),
  schedule: right('schedule'),
  asrun: right('asrun'),
  // Conducteur
  rundown: prepares('rundown'),
  upload: prepares('upload'),
  social: prepares('social'),
  socialRules: prepares('social.rules'),
  // Habillage
  design: prepares('design'),
  publish: prepares('publish'),
  projects: prepares('projects'),
  projectsDelete: prepares('projects.delete'),
  export: right('export'),
  shared: prepares('shared'),
  /** Palettes, médias, widgets et modèles communs : qui voit tous les projets. */
  sharedAll: (u: Who): boolean => can.shared(u) && (can.admin(u) || !u?.projects),
  data: prepares('data'),
  socialAccounts: prepares('social.accounts'),
  // Réglages
  cameras: right('cameras'),
  keys: right('keys'),
  admin: right('admin'),
} satisfies Record<string, (u: Who) => boolean>;

/** Les pages où la personne a au moins un geste à faire. */
export const opens = {
  operator: (u: Who) => can.operate(u) || can.load(u) || can.schedule(u) || can.rundown(u),
  social: (u: Who) => can.social(u) || can.socialRules(u),
  media: (u: Who): boolean => opens.operator(u) || can.upload(u) || can.design(u) || can.shared(u),
  widgets: (u: Who) => can.design(u) || can.shared(u),
  /** Les sources de données, et les connexions aux réseaux sociaux. */
  data: (u: Who) => can.data(u) || can.socialAccounts(u),
};

/** Le mot sous son nom, d'après ce qu'elle peut faire de plus large (n'ouvre rien). */
export const levelOf = (u: Who) => (can.admin(u) ? 'admin' : has(u, 'design') ? 'designer' : has(u, 'operate') || has(u, 'rundown') ? 'operator' : 'viewer');

/** A short hash of a text (FNV-1a), for versions in addresses. */
const hashText = (s: string) => {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 0x01000193);
  return (h >>> 0).toString(36) + s.length.toString(36);
};

/** A template's thumbnail, `width` pixels wide at most (the size shown × 2 for
 * HiDPI screens). The version follows the template: browsers keep each one. */
export const thumbnailUrl = (projectId: string, t: Template, format = 'main', draft = false, width = 480) =>
  `/api/projects/${encodeURIComponent(projectId)}/templates/${encodeURIComponent(t.id)}/thumbnail.png?format=${encodeURIComponent(format)}${draft ? '&draft=true' : ''}&w=${width}&v=${hashText(JSON.stringify(t))}`;
