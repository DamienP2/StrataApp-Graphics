import { Braces, ClipboardList, KeyRound } from 'lucide-react';
import { lazy, Suspense } from 'react';
import { t } from '../i18n';
import { navigate, systemPath, type SystemSection } from '../router';
import type { User } from '../engine/types';
import { can, useApp } from '../store';
import { EmbeddedNav, NavItem, NavSection } from './SidePage';

const AsRun = lazy(() => import('./AsRun').then((m) => ({ default: m.AsRun })));
const ApiPage = lazy(() => import('./ApiPage').then((m) => ({ default: m.ApiPage })));

type Item = { id: SystemSection; icon: React.ReactNode; label: string; /** Needs its right (none: for all). */ may?: (u: User | null | undefined) => boolean };

/** The Automation page's list: what went on air, what drives it. */
function groups(): { title: string; items: Item[] }[] {
  return [
    {
      title: t('On air'),
      items: [{ id: 'asrun', icon: <ClipboardList size={15} />, label: t('As-run log'), may: can.asrun }],
    },
    {
      title: t('Access'),
      items: [
        { id: 'keys', icon: <KeyRound size={15} />, label: t('API keys'), may: can.keys },
      ],
    },
    {
      title: t('Integrations'),
      items: [
        { id: 'api', icon: <Braces size={15} />, label: t('API and Bitfocus') },
      ],
    },
  ];
}

function Section({ id }: { id: SystemSection }) {
  switch (id) {
    case 'asrun':
      return <AsRun />;
    case 'keys':
      return <ApiPage part="keys" />;
    default:
      return <ApiPage part="docs" />;
  }
}

/** Automation, one page: the sections on the left, the open one on the right. */
export function SystemPage({ section }: { section: SystemSection | '' }) {
  const user = useApp((s) => s.auth?.user);
  const shown = groups()
    .map((g) => ({ ...g, items: g.items.filter((i) => !i.may || i.may(user)) }))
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
