import { Braces, ClipboardList, KeyRound, Monitor, Newspaper } from 'lucide-react';
import { lazy, Suspense } from 'react';
import { t } from '../i18n';
import { navigate, systemPath, type SystemSection } from '../router';
import { can, useApp } from '../store';
import { EmbeddedNav, NavItem, NavSection, PageHead } from './SidePage';

const AsRun = lazy(() => import('./AsRun').then((m) => ({ default: m.AsRun })));
const StationsPage = lazy(() => import('../settings/Stations').then((m) => ({ default: m.StationsPage })));
const ApiPage = lazy(() => import('./ApiPage').then((m) => ({ default: m.ApiPage })));
const MosPage = lazy(() => import('../mos/MosPage').then((m) => ({ default: m.MosPage })));

type Item = { id: SystemSection; icon: React.ReactNode; label: string; admin: boolean };

/** The Automation page's list: what went on air, what drives it. */
function groups(): { title: string; items: Item[] }[] {
  return [
    {
      title: t('On air'),
      items: [{ id: 'asrun', icon: <ClipboardList size={15} />, label: t('As-run log'), admin: false }],
    },
    {
      title: t('Access'),
      items: [
        { id: 'stations', icon: <Monitor size={15} />, label: t('Production stations'), admin: true },
        { id: 'keys', icon: <KeyRound size={15} />, label: t('API keys'), admin: true },
      ],
    },
    {
      title: t('Integrations'),
      items: [
        { id: 'mos', icon: <Newspaper size={15} />, label: 'MOS', admin: true },
        { id: 'api', icon: <Braces size={15} />, label: t('API and Bitfocus'), admin: false },
      ],
    },
  ];
}

function Section({ id }: { id: SystemSection }) {
  switch (id) {
    case 'asrun':
      return <AsRun />;
    case 'stations':
      return (
        <div className="library-inner wide">
          <PageHead title={t('Production stations')} />
          <StationsPage />
        </div>
      );
    case 'keys':
      return <ApiPage part="keys" />;
    case 'api':
      return <ApiPage part="docs" />;
    default:
      return <MosPage />;
  }
}

/** Automation, one page: the sections on the left, the open one on the right. */
export function SystemPage({ section }: { section: SystemSection | '' }) {
  const user = useApp((s) => s.auth?.user);
  const admin = can.admin(user);
  const shown = groups()
    .map((g) => ({ ...g, items: g.items.filter((i) => admin || !i.admin) }))
    .filter((g) => g.items.length);
  const all = shown.flatMap((g) => g.items);
  const current = all.find((i) => i.id === section) ?? all[0];
  return (
    <div className="projects-page sys-page">
      <aside className="lib-nav">
        {shown.map((g) => (
          <div key={g.title} className="sys-group">
            <NavSection>{g.title}</NavSection>
            {g.items.map((i) => (
              <NavItem key={i.id} on={i.id === current.id} icon={i.icon} label={i.label} onClick={() => navigate(systemPath(i.id))} />
            ))}
          </div>
        ))}
      </aside>
      <main className="library">
        {/* The sections show their pages as tabs and their filters in the page: the list keeps the sections only. */}
        <EmbeddedNav.Provider value={null}>
          <Suspense fallback={<div className="loading">{t('Loading…')}</div>}>
            <Section key={current.id} id={current.id} />
          </Suspense>
        </EmbeddedNav.Provider>
      </main>
    </div>
  );
}
