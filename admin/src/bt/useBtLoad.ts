import { useLogoutIfAccessDenied } from 'ra-core';
import { useCallback, useEffect, useState } from 'react';

import { useAuthoritativeLoad } from '../ui/useAuthoritativeLoad';

type LoadResult<T> = { value: T } | { error: unknown };

/**
 * Loads one panel's data, optionally refreshing every `pollMs` while idle. Access-denied
 * responses log out; other errors are kept so the panel can show them.
 */
export function useBtLoad<T>(fetcher: (signal: AbortSignal) => Promise<T>, pollMs?: number) {
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [value, setValue] = useState<T | null>(null);
  const [error, setError] = useState<unknown>(null);

  const fetchResult = useCallback(async (signal: AbortSignal): Promise<LoadResult<T>> => {
    try {
      return { value: await fetcher(signal) };
    } catch (failure: unknown) {
      return { error: failure };
    }
  }, [fetcher]);

  const prepare = useCallback(async (result: LoadResult<T>) => {
    if ('value' in result) return () => { setValue(result.value); setError(null); };
    if (await logoutIfAccessDenied(result.error)) return () => undefined;
    return () => { setError(result.error); };
  }, [logoutIfAccessDenied]);

  const { loading, refreshWhenIdle, reload } = useAuthoritativeLoad(fetchResult, prepare);

  useEffect(() => {
    if (pollMs === undefined) return undefined;
    const timer = window.setInterval(() => {
      void refreshWhenIdle().catch(() => undefined);
    }, pollMs);
    return () => { window.clearInterval(timer); };
  }, [pollMs, refreshWhenIdle]);

  return { value, error, loading, reload };
}
