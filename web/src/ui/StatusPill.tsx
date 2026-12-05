import { WifiOff } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { ServerClock } from '@strata/ui';
import { useShallow } from 'zustand/react/shallow';
import { t } from '../i18n';
import { useApp } from '../store';

/** Lost: the socket closed after it was open (or never opened within a few seconds). */
function useLost(connected: boolean): boolean {
  const [lost, setLost] = useState(false);
  const ever = useRef(false);
  useEffect(() => {
    if (connected) {
      ever.current = true;
      setLost(false);
      return;
    }
    const h = setTimeout(() => setLost(true), ever.current ? 800 : 4000);
    return () => clearTimeout(h);
  }, [connected]);
  return lost && !connected;
}

const serverNow = () => Date.now() + useApp.getState().serverOffset;

/** The server in the top bar: its name and time (as in the other Strata plugins), or « Server lost ». */
export function StatusPill(_: { newTab?: boolean }) {
  const { connected, name, tz } = useApp(useShallow((s) => ({ connected: s.connected, name: s.auth?.serverName ?? '', tz: s.timezone })));
  const lost = useLost(connected);
  if (connected) return <ServerClock name={name} now={serverNow} tz={tz || 'UTC'} title={t('Server time')} />;
  return (
    <span className={`ux1-pill ${lost ? 'lost' : 'wait'}`} role="status" aria-live="polite">
      {lost ? (
        <>
          <WifiOff size={13} />
          <span className="ux1-lost-txt">
            <b>{t('Server lost')}</b>
            <span className="ux1-lost-sep"> · </span>
            <span>{t('reconnecting…')}</span>
          </span>
        </>
      ) : (
        <>
          <i className="ux1-dot" /> {t('Connecting…')}
        </>
      )}
    </span>
  );
}
