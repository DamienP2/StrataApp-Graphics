// What Strata Core offers Graphics: its sources (`/api/core/sources`) and
// the destinations Graphics may send to (`/api/core/destinations`, admins).
import { useCallback, useEffect, useState } from 'react';
import { api } from '../store';
import { t } from '../i18n';
import type { CoreDestination, CoreSource } from './types';

export interface CoreList<T> {
  /** null: not loaded yet. */
  list: T[] | null;
  /** The Core did not answer (502) or refused. */
  error: string | null;
  reload: () => void;
}

/** A list of the Core, polled every `every` ms while the page shows it. */
function useCoreList<T>(path: string, field: string, every: number, on = true): CoreList<T> {
  const [list, setList] = useState<T[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const reload = useCallback(() => setTick((n) => n + 1), []);
  useEffect(() => {
    if (!on) return;
    let alive = true;
    const load = () =>
      api<Record<string, T[]>>('GET', path)
        .then((r) => {
          if (!alive) return;
          setList(r[field] ?? []);
          setError(null);
        })
        .catch((e: Error) => alive && setError(e.message || 'error'));
    void load();
    const h = setInterval(() => document.hidden || void load(), every);
    return () => {
      alive = false;
      clearInterval(h);
    };
  }, [path, field, every, on, tick]);
  return { list, error, reload };
}

export const useCoreSources = () => useCoreList<CoreSource>('/api/core/sources', 'sources', 5000);
/** `on` : seulement pour qui règle les sorties. */
export const useCoreDestinations = (on: boolean) => useCoreList<CoreDestination>('/api/core/destinations', 'destinations', 5000, on);

/** "NDI", "SDI", "Stream", "ST 2110"… */
export const coreKindLabel = (kind: string) => {
  switch (kind) {
    case 'ndi':
      return 'NDI';
    case 'sdi':
      return 'SDI';
    case '2110':
      return 'ST 2110';
    case 'mxl':
      return 'MXL';
    case 'stream':
      return t('Stream');
    case 'pattern':
      return t('Pattern');
    default:
      return kind.toUpperCase();
  }
};
