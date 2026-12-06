import { useCallback, useSyncExternalStore } from 'react';

const STORAGE_KEY = 'cclb.proxyOriginOverride.v1';
const FALLBACK_PROXY_ORIGIN = 'https://proxy.example.com';

type ProxyOriginSnapshot = {
  override: string;
  effective: string;
};

const SERVER_SNAPSHOT: ProxyOriginSnapshot = {
  override: '',
  effective: FALLBACK_PROXY_ORIGIN,
};

function readStoredOverride(): string {
  if (typeof window === 'undefined') return '';
  try {
    return window.localStorage.getItem(STORAGE_KEY) ?? '';
  } catch {
    return '';
  }
}

function resolveEffectiveOrigin(override: string): string {
  const cleaned = override.trim().replace(/\/+$/, '');
  if (cleaned) return cleaned;
  if (typeof window !== 'undefined' && window.location?.origin) {
    return window.location.origin;
  }
  return FALLBACK_PROXY_ORIGIN;
}

let cachedSnapshot: ProxyOriginSnapshot | undefined;
const listeners = new Set<() => void>();

function readSnapshot(): ProxyOriginSnapshot {
  const override = readStoredOverride();
  const effective = resolveEffectiveOrigin(override);
  if (
    cachedSnapshot?.override === override &&
    cachedSnapshot.effective === effective
  ) {
    return cachedSnapshot;
  }
  cachedSnapshot = { override, effective };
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
    const normalized = next.trim().replace(/\/+$/, '');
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
    const effective = resolveEffectiveOrigin(normalized);
    if (
      cachedSnapshot?.override !== normalized ||
      cachedSnapshot.effective !== effective
    ) {
      cachedSnapshot = { override: normalized, effective };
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

export function useProxyOrigin() {
  const snapshot = useSyncExternalStore(
    proxyOriginStore.subscribe,
    proxyOriginStore.getSnapshot,
    proxyOriginStore.getServerSnapshot,
  );
  const setProxyOriginOverride = useCallback((next: string) => {
    proxyOriginStore.set(next);
  }, []);

  return {
    proxyOriginOverride: snapshot.override,
    defaultProxyOrigin: snapshot.effective,
    setProxyOriginOverride,
  };
}
