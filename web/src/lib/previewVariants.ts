import { useSyncExternalStore } from 'react';

// The alternatives the compare shell can switch between; the first option of
// each key is the default. Unchosen variants are deleted before any merge.
export const PREVIEW_VARIANTS = {
  nav: ['rail', 'bar'],
  overview: ['grid', 'rows'],
  upstreams: ['split', 'table'],
  detail: ['page', 'tabs'],
  width: ['frame', 'fill'],
  connect: ['guided', 'workbench'],
  logs: ['quiet', 'detailed'],
  settings: ['rows', 'form'],
  sections: ['panels', 'bands', 'plain'],
  selection: ['fill', 'brackets'],
  principal: ['summary', 'tabs'],
} as const;

export type PreviewVariantKey = keyof typeof PREVIEW_VARIANTS;
export type PreviewVariant<K extends PreviewVariantKey> =
  (typeof PREVIEW_VARIANTS)[K][number];

const STORAGE_KEY = 'cclb.preview.variants';
const CHANGE_EVENT = 'cclb:preview-variants';

function readChoice(storage: () => Storage, key: PreviewVariantKey): unknown {
  try {
    const stored: unknown = JSON.parse(
      storage().getItem(STORAGE_KEY) ?? 'null',
    );
    return stored !== null && typeof stored === 'object'
      ? (stored as Record<string, unknown>)[key]
      : undefined;
  } catch {
    // Blocked storage or a malformed value: fall through to the next source.
    return undefined;
  }
}

function readVariant<K extends PreviewVariantKey>(key: K): PreviewVariant<K> {
  const options: readonly PreviewVariant<K>[] = PREVIEW_VARIANTS[key];
  for (const storage of [
    () => window.sessionStorage,
    () => window.localStorage,
  ]) {
    const choice = readChoice(storage, key);
    const option = options.find((candidate) => candidate === choice);
    if (option !== undefined) return option;
  }
  return options[0] as PreviewVariant<K>;
}

function subscribe(listener: () => void): () => void {
  window.addEventListener(CHANGE_EVENT, listener);
  window.addEventListener('storage', listener);
  return () => {
    window.removeEventListener(CHANGE_EVENT, listener);
    window.removeEventListener('storage', listener);
  };
}

/** The chosen alternative for `key`; follows the compare shell live. */
export function usePreviewVariant<K extends PreviewVariantKey>(
  key: K,
): PreviewVariant<K> {
  return useSyncExternalStore(subscribe, () => readVariant(key));
}
