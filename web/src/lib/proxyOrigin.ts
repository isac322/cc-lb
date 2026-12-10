import { useCallback, useSyncExternalStore } from 'react';

const STORAGE_KEY = 'cclb.proxyOriginOverride.v1';
const FALLBACK_PROXY_ORIGIN = 'https://proxy.example.com';

type ProxyOriginSnapshot = {
  override: string;
};

const SERVER_SNAPSHOT: ProxyOriginSnapshot = {
  override: '',
};

export function normalizeOrigin(raw?: string | null): string {
  return (raw ?? '').trim().replace(/\/+$/, '');
}

function readStoredOverride(): string {
  if (typeof window === 'undefined') return '';
  try {
    return normalizeOrigin(window.localStorage.getItem(STORAGE_KEY));
  } catch {
    return '';
  }
}

function resolveBrowserOrigin(): string {
  if (typeof window !== 'undefined' && window.location?.origin) {
    return normalizeOrigin(window.location.origin) || FALLBACK_PROXY_ORIGIN;
  }
  return FALLBACK_PROXY_ORIGIN;
}

let cachedSnapshot: ProxyOriginSnapshot | undefined;
const listeners = new Set<() => void>();

function readSnapshot(): ProxyOriginSnapshot {
  const override = readStoredOverride();
  if (cachedSnapshot?.override === override) {
    return cachedSnapshot;
  }
  cachedSnapshot = { override };
  return cachedSnapshot;
}

function notify() {
  for (const listener of listeners) listener();
}

function refresh() {
  const previous = cachedSnapshot;
  readSnapshot();
  if (cachedSnapshot !== previous) notify();
}

function onStorage(event: StorageEvent) {
  if (event.key === STORAGE_KEY || event.key === null) refresh();
}

const proxyOriginStore = {
  getSnapshot: (): ProxyOriginSnapshot =>
    typeof window === 'undefined'
      ? SERVER_SNAPSHOT
      : (cachedSnapshot ?? readSnapshot()),
  getServerSnapshot: (): ProxyOriginSnapshot => SERVER_SNAPSHOT,
  set: (next: string) => {
    const normalized = normalizeOrigin(next);
    if (typeof window !== 'undefined') {
      try {
        if (normalized) {
          window.localStorage.setItem(STORAGE_KEY, normalized);
        } else {
          window.localStorage.removeItem(STORAGE_KEY);
        }
      } catch {
        // Ignore storage write errors in restricted browser contexts.
      }
    }
    const previous = cachedSnapshot;
    if (cachedSnapshot?.override !== normalized) {
      cachedSnapshot = { override: normalized };
    }
    if (cachedSnapshot !== previous) notify();
  },
  subscribe: (listener: () => void) => {
    listeners.add(listener);
    if (listeners.size === 1 && typeof window !== 'undefined') {
      window.addEventListener('storage', onStorage);
      refresh();
    }
    return () => {
      listeners.delete(listener);
      if (listeners.size === 0) {
        if (typeof window !== 'undefined') {
          window.removeEventListener('storage', onStorage);
        }
        cachedSnapshot = undefined;
      }
    };
  },
};

export function useProxyOrigin(serverDefault?: string | null) {
  const snapshot = useSyncExternalStore(
    proxyOriginStore.subscribe,
    proxyOriginStore.getSnapshot,
    proxyOriginStore.getServerSnapshot,
  );
  const setProxyOriginOverride = useCallback((next: string) => {
    proxyOriginStore.set(next);
  }, []);

  const serverDefaultProxyOrigin = normalizeOrigin(serverDefault);
  const fallbackProxyOrigin =
    serverDefaultProxyOrigin || resolveBrowserOrigin();
  const defaultProxyOrigin = snapshot.override || fallbackProxyOrigin;

  return {
    proxyOriginOverride: snapshot.override,
    serverDefaultProxyOrigin,
    fallbackProxyOrigin,
    defaultProxyOrigin,
    setProxyOriginOverride,
  };
}
