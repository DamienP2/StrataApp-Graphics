import { ArrowUpRight, Ban, Blocks, Camera, MessagesSquare, Database, FolderOpen, Library as LibraryIcon, PenTool, Radio, Settings, Workflow } from 'lucide-react';
import { Brand } from './ui/Brand';
import { DialogHost } from './ui/dialogs';
import { lazy, Suspense, useEffect, useState } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { HOST_PROJECT } from './widgetLibrary';
import { Output } from './output/Output';
import { t, useLang } from './i18n';
import { Projects } from './pages/Projects';
import { navigate, parseRoute, projectPath, type ProjectPage, type Route } from './router';
import { can, cockpitUrl, coreSettingsUrl, hasChannel, opens, useApp } from './store';
import { StatusPill } from './ui/StatusPill';
import { UserMenu } from './ui/UserMenu';
import { ShortcutsOverlay } from './operator/ShortcutsOverlay';
import { loadDisplayPrefs, useDisplayPrefs } from './displayPrefs';
import { HelpButton, TrainingBar } from './learn/Topbar';
import { Coach } from './learn/Coach';
import { loadTraining, useLearn } from './learn/store';

// The heavy pages load when opened: the project list and the outputs do not carry the Designer.
const Designer = lazy(() => import('./designer/Designer').then((m) => ({ default: m.Designer })));
const Operator = lazy(() => import('./operator/Operator').then((m) => ({ default: m.Operator })));
const MosPlugin = lazy(() => import('./mos/Plugin').then((m) => ({ default: m.MosPlugin })));
const EmbedPreview = lazy(() => import('./embed/Preview').then((m) => ({ default: m.EmbedPreview })));
const MediaLibrary = lazy(() => import('./pages/Media').then((m) => ({ default: m.MediaLibrary })));
const Outputs = lazy(() => import('./outputs/Outputs').then((m) => ({ default: m.Outputs })));
const DataPage = lazy(() => import('./data/DataPage').then((m) => ({ default: m.DataPage })));
const ShortcutsScreen = lazy(() => import('./settings/Settings').then((m) => ({ default: m.ShortcutsScreen })));
const SystemPage = lazy(() => import('./pages/SystemPage').then((m) => ({ default: m.SystemPage })));
const LearnPage = lazy(() => import('./learn/LearnPage').then((m) => ({ default: m.LearnPage })));
const Social = lazy(() => import('./social/Social').then((m) => ({ default: m.Social })));
const WidgetGallery = lazy(() => import('./builder/WidgetGallery').then((m) => ({ default: m.WidgetGallery })));
const BuilderPage = lazy(() => import('./builder/BuilderPage').then((m) => ({ default: m.BuilderPage })));

const LAST_PROJECT = 'pulse.lastProject';
const LAST_CHANNEL = 'pulse.lastChannel';
const remember = (k: string, v: string) => {
  try {
    localStorage.setItem(k, v);
  } catch {
    /* private mode */
  }
};
const recall = (k: string) => {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
};

function useRoute(): Route {
  const [route, setRoute] = useState(parseRoute);
  useEffect(() => {
    const onPop = () => setRoute(parseRoute());
    addEventListener('popstate', onPop);
    return () => removeEventListener('popstate', onPop);
  }, []);
  return route;
}


/** Inside the Core's settings (Graphics › Output streams): the page alone. */
const embedded = () => new URLSearchParams(location.search).get('embed') === '1';

/** While a page's code loads. */
const pageLoading = () => <div className="loading">{t('Loading…')}</div>;

export function App() {
  const route = useRoute();
  if (route.page === 'mosPlugin')
    return (
      <Suspense fallback={null}>
        <MosPlugin />
      </Suspense>
    );
  if (route.page === 'embedPreview')
    return (
      <Suspense fallback={null}>
        <EmbedPreview />
      </Suspense>
    );
  if (route.page === 'output') return <Output channelId={route.channelId ?? 'main'} rendition={route.rendition} path={route.path} />;
  return <Studio route={route} />;
}

function Studio({ route }: { route: Exclude<Route, { page: 'output' | 'mosPlugin' | 'embedPreview' }> }) {
  // Not the channels' live state: the pages that show it read it themselves.
  const { auth, init, connect, projects, channels } = useApp(useShallow((s) => ({ auth: s.auth, init: s.init, connect: s.connect, projects: s.projects, channels: s.channels })));
  const user = auth?.user;
  // Every text is drawn again in the new language.
  const lang = useLang((s) => s.lang);

  useEffect(() => void init(), [init]);
  useEffect(() => {
    if (user) connect();
  }, [user, connect]);
  // The user's display choices before the pages are drawn.
  const prefsOf = useDisplayPrefs((s) => s.user);
  useEffect(() => {
    if (user) void loadDisplayPrefs(user.id);
    if (user) void loadTraining();
  }, [user]);

  // Pre-0.10 links (/designer/…, /operator/…) and pages a role cannot see.
  useEffect(() => {
    if (!user) return;
    if ((route.page === 'outputs' || route.page === 'inputs') && !can.admin(user)) return navigate('/projects', true);
    if (route.page === 'cameras' && !can.cameras(user)) return navigate('/projects', true);
    // The Cameras page's older address.
    if (route.page === 'cameras' && location.pathname.startsWith('/tracking')) return navigate(location.pathname.replace(/^\/tracking/, '/cameras'), true);
    // The sources are chosen in the Core (Graphics › Access).
    if (route.page === 'inputs') {
      location.href = coreSettingsUrl('acces');
      return;
    }
    if (route.page === 'legacyDesigner') {
      const id = route.projectId ?? recall(LAST_PROJECT) ?? projects[0]?.id;
      if (id) navigate(projectPath(id, 'designer'), true);
      else if (projects.length || useApp.getState().connected) navigate('/projects', true);
    }
    if (route.page === 'legacyOperator') {
      if (!channels.length) return;
      const ch = channels.find((c) => c.id === route.channelId);
      navigate(ch?.projectId ? projectPath(ch.projectId, 'operator', ch.id) : '/projects', true);
    }
  }, [route, user, projects, channels]);

  if (!auth) return <div className="loading">{t('Connecting…')}</div>;
  // No one said by Strata Core: Graphics is opened from it (it signs in).
  if (!user)
    return (
      <div className="no-rights" key={lang}>
        <Ban size={28} />
        <h1>{t('Open Strata Graphics from Strata Core')}</h1>
        <p>
          <a className="btn primary" href={cockpitUrl()}>
            Strata Core
          </a>
        </p>
      </div>
    );
  if (prefsOf !== user.id) return <div className="loading">{t('Connecting…')}</div>;

  if (route.page === 'outputs' && embedded())
    return (
      <div className="app embed" key={lang}>
        <Suspense fallback={pageLoading()}>
          <Outputs mode="outputs" />
        </Suspense>
        <DialogHost />
        <Toasts quiet={false} />
      </div>
    );
  return (
    <div className="app" key={lang}>
      {route.page === 'project' ? <ProjectShell route={route} /> : route.page === 'legacyDesigner' || route.page === 'legacyOperator' ? <div className="loading">{t('Opening…')}</div> : <Home route={route} />}
      <DialogHost />
      <ShortcutsOverlay />
      <Coach />
      <Toasts quiet={route.page === 'project' && (route.sub === 'designer' || route.sub === 'operator')} />
    </div>
  );
}

/** `quiet`: errors only (the Designer and the Operator show what an action did on the stage). */
function Toasts({ quiet }: { quiet: boolean }) {
  const toasts = useApp((s) => s.toasts);
  return (
    <div className="toasts">
      {toasts.filter((x) => !quiet || x.kind === 'error').map((t) => (
        <div key={t.id} className={`toast ${t.kind}`}>
          {t.message}
        </div>
      ))}
    </div>
  );
}

/** A page in the rail on the left: its icon, its name in the tooltip (as in the other Strata plugins). */
function RailTab({ on, icon, label, onClick }: { on: boolean; icon: React.ReactNode; label: string; onClick: () => void }) {
  return (
    <button type="button" className={on ? 'on' : ''} aria-current={on ? 'page' : undefined} aria-label={label} data-tip={label} onClick={onClick}>
      {icon}
    </button>
  );
}

/** At the bottom of the rail, for the admins: the settings of Graphics, in Strata Core. */
function CoreGear() {
  const user = useApp((s) => s.auth?.user);
  if (!can.admin(user)) return null;
  return (
    <>
      <span className="gx-rail-sep" />
      <button type="button" className="gx-rail-out" aria-label={t('Settings (in Strata Core)')} data-tip={t('Settings (in Strata Core)')} onClick={() => (location.href = coreSettingsUrl())}>
        <Settings size={18} />
        <ArrowUpRight size={10} className="gx-out" />
      </button>
    </>
  );
}

/** The main pages, in the rail (the home pages, and the Widget Builder's editor). */
function MainRail({ current }: { current: Route['page'] }) {
  const user = useApp((s) => s.auth?.user);
  const tab = (page: Route['page'], path: string, Icon: typeof FolderOpen, label: string) => <RailTab on={current === page} icon={<Icon size={19} />} label={label} onClick={() => navigate(path)} />;
  return (
    <aside className="gx-rail" aria-label="Pages">
      {tab('projects', '/projects', FolderOpen, t('Projects'))}
      {opens.widgets(user) && tab('widgets', '/widgets', Blocks, t('Widget Builder'))}
      {tab('media', '/media', LibraryIcon, t('Library'))}
      {opens.data(user) && tab('data', '/data', Database, t('Data'))}
      {can.cameras(user) && (
        <>
          <span className="gx-rail-sep" />
          {tab('cameras', '/cameras', Camera, t('Cameras'))}
        </>
      )}
      <span className="gx-rail-sep" />
      {tab('system', '/system', Workflow, t('Automation'))}
      <span className="spacer" />
      <CoreGear />
    </aside>
  );
}

/** The page's name, in the middle of the top bar. */
function homeTitle(page: Route['page']): string {
  switch (page) {
    case 'projects': return t('Projects');
    case 'widgets': return t('Widget Builder');
    case 'media': return t('Library');
    case 'data': return t('Data');
    case 'outputs': return t('Output streams');
    case 'inputs': return t('Video inputs');
    case 'cameras': return t('Cameras');
    case 'system': return t('Automation');
    case 'shortcuts': return t('Keyboard shortcuts');
    case 'learn': return t('Learn');
    default: return '';
  }
}

/** Projects, library, data, automation. A project opens in its own browser tab. */
function Home({ route }: { route: Extract<Route, { page: 'projects' | 'media' | 'widgets' | 'data' | 'outputs' | 'inputs' | 'cameras' | 'system' | 'shortcuts' | 'learn' }> }) {
  const user = useApp((s) => s.auth?.user);
  useEffect(() => {
    document.title = route.page === 'widgets' ? 'Widget Builder · Strata Graphics' : 'Strata Graphics';
  }, [route.page]);
  useEffect(() => {
    if (route.page === 'widgets' && !opens.widgets(user)) navigate('/projects', true);
  }, [route.page, user]);
  return (
    <>
      <nav className="topbar">
        <Brand />
        <div className="gx-title">{homeTitle(route.page)}</div>
        <div className="spacer" />
        <TrainingBar />
        <StatusPill />
        <HelpButton on={route.page === 'learn'} />
        <UserMenu named />
      </nav>
      <div className="gx-body">
        <MainRail current={route.page} />
        <div className="content">
        <Suspense fallback={pageLoading()}>
          {route.page === 'projects' && <Projects />}
          {route.page === 'media' && <MediaLibrary />}
          {route.page === 'widgets' && <WidgetGallery />}
          {route.page === 'data' && <DataPage />}
          {(route.page === 'outputs' || route.page === 'inputs' || route.page === 'cameras') && <Outputs mode={route.page} />}
          {route.page === 'system' && <SystemPage section={route.section} />}
          {route.page === 'shortcuts' && <ShortcutsScreen />}
          {route.page === 'learn' && <LearnPage />}
        </Suspense>
        </div>
      </div>
    </>
  );
}

/** The pages of one project: designer, operator, data and project settings. */
function ProjectShell({ route }: { route: Extract<Route, { page: 'project' }> }) {
  // Not `live`: the shell is not drawn again on each frame of the channels.
  const { auth, connected, projects, project, openProject } = useApp(
    useShallow((s) => ({ auth: s.auth, connected: s.connected, projects: s.projects, project: s.project, openProject: s.openProject })),
  );
  const { projectId, sub } = route;
  const summary = projects.find((p) => p.id === projectId);
  // A training project is in no list (crate::learn).
  const training = useLearn((s) => s.project) === projectId;
  // A training project is changed from any computer.
  const user = training ? { ...auth!.user!, prepares: true } : auth!.user!;
  const known = !!summary || training || projectId === HOST_PROJECT || !connected || !projects.length;

  // The Designer sees the project's settings waiting for Publish, the Operator the published ones.
  useEffect(() => {
    useApp.getState().setDesigning(sub === 'designer');
    return () => useApp.getState().setDesigning(false);
  }, [sub]);
  useEffect(() => {
    remember(LAST_PROJECT, projectId);
    if (useApp.getState().projectId !== projectId) openProject(projectId);
  }, [projectId, openProject]);
  useEffect(() => {
    document.title = summary ? `${summary.name} · Strata Graphics` : 'Strata Graphics';
  }, [summary?.name]);

  // The pages this person has something to do in.
  const allowed = (s: ProjectPage) => {
    if (s === 'operator' || s === 'social' || s === 'media') return opens[s](user);
    if (s === 'data') return can.data(user);
    if (s === 'builder' && projectId === HOST_PROJECT) return can.sharedAll(user);
    return can.design(user);
  };
  // The project shared widgets are built in (from the main Library): no tabs of its own.
  const host = projectId === HOST_PROJECT;
  useEffect(() => {
    if (!allowed(sub)) navigate(projectPath(projectId, can.design(user) ? 'designer' : 'operator'), true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sub, projectId, auth?.user, training]);

  // Operator: the channel playing this project (the last one used first).
  const mine = useApp(useShallow((s) => s.channels.filter((c) => hasChannel(s, c.id))));
  const own = mine.filter((c) => c.projectId === projectId);
  const operated = sub === 'operator' ? (mine.find((c) => c.id === route.channelId) ?? null) : null;
  const station = useApp((s) => s.station);
  useEffect(() => {
    if (sub !== 'operator' || route.channelId || !own.length) return;
    const last = recall(LAST_CHANNEL);
    navigate(projectPath(projectId, 'operator', (own.find((c) => c.id === last) ?? own[0]).id), true);
  }, [sub, route.channelId, own.length, projectId]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!operated) return;
    remember(LAST_CHANNEL, operated.id);
    useApp.getState().selectChannel(operated.id);
  }, [operated?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const tab = (s: ProjectPage, Icon: typeof PenTool, label: string) =>
    allowed(s) && <RailTab on={sub === s} icon={<Icon size={19} />} label={label} onClick={() => navigate(projectPath(projectId, s, s === 'operator' ? operated?.id : null))} />;
  const ready = project && project.id === projectId;
  const projectName = host ? t('Shared widgets') : (summary?.name ?? project?.name ?? '…');

  let page: React.ReactNode;
  if (!known) page = <div className="loading">{t('This project does not exist or you cannot access it.')}</div>;
  else if (!ready) page = <div className="loading">{t('Opening the project…')}</div>;
  else if (sub === 'builder' && route.channelId) page = <BuilderPage key={`${project.id}/${route.channelId}`} widgetId={route.channelId} />;
  else if (sub === 'designer' || sub === 'builder') page = <Designer key={project.id} />;
  else if (sub === 'social') page = <Social key={projectId} projectId={projectId} />;
  else if (sub === 'data') page = <DataPage key={projectId} projectId={projectId} />;
  else if (sub === 'media') page = <MediaLibrary key={projectId} projectId={projectId} />;
  else {
    // Without an output of this project, the operator still prepares and previews.
    // Off a production station: a simulation of the project's output (none: in the project's format).
    const driven = station === null || training ? (own[0]?.id ?? null) : operated && operated.projectId === projectId ? operated.id : null;
    page = <Operator key={driven ?? 'none'} channelId={driven} />;
  }

  // The Widget Builder's editor: under the main tabs, as its gallery.
  if (sub === 'builder')
    return (
      <>
        <nav className="topbar">
          <Brand />
          <div className="gx-title">{t('Widget Builder')}</div>
          <div className="spacer" />
          <div id="topbar-slot" className="topbar-slot" />
          <TrainingBar />
          <StatusPill newTab />
          <HelpButton />
          <UserMenu />
        </nav>
        <div className="gx-body">
          <MainRail current="widgets" />
          <div className="content">
            <Suspense fallback={pageLoading()}>{page}</Suspense>
          </div>
        </div>
      </>
    );

  return (
    <>
      <nav className="topbar">
        <Brand />
        <div className="gx-title" title={summary?.description ? `${projectName}\n${summary.description}` : projectName}>
          {projectName}
        </div>
        <div className="spacer" />
        {/* Filled by the page (the Designer's undo, redo and history). */}
        <div id="topbar-slot" className="topbar-slot" />
        {/* The project's own tab: the Performance page opens in another one. */}
        <TrainingBar />
        <StatusPill newTab />
        <HelpButton />
        <UserMenu />
      </nav>
      <div className="gx-body">
        <aside className="gx-rail" aria-label="Pages">
          <RailTab on={false} icon={<FolderOpen size={19} />} label={t('Projects')} onClick={() => navigate('/projects')} />
          {!host && (
            <>
              <span className="gx-rail-sep" />
              {tab('designer', PenTool, t('Designer'))}
              {tab('operator', Radio, t('Operator'))}
              {tab('social', MessagesSquare, t('Social'))}
              {tab('data', Database, t('Data'))}
              {tab('media', LibraryIcon, t('Library'))}
            </>
          )}
          <span className="spacer" />
          <CoreGear />
        </aside>
        <div className="content">
          <Suspense fallback={pageLoading()}>{page}</Suspense>
        </div>
      </div>
    </>
  );
}
