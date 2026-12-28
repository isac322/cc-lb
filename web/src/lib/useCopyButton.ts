import { useCallback, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { copyText } from './copyText';

/**
 * Shared clipboard-copy hook for dashboard "Copy ..." buttons. Centralises:
 * - The copy itself, which also works over plain http (`copyText`).
 * - A sonner error toast when the browser refuses.
 * - The success toast and a `copied` flag that auto-resets after `resetMs`
 *   for buttons whose label flips to "Copied".
 *
 * The `noun` arg names the thing being copied:
 *   success → `<Noun> copied`         (or just `Copied` when omitted)
 *   failure → `Failed to copy <noun>` (or `Copy failed` when omitted)
 */
export function useCopyButton(resetMs = 1500) {
  const [copied, setCopied] = useState(false);
  const timeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(
    () => () => {
      if (timeoutRef.current) clearTimeout(timeoutRef.current);
    },
    [],
  );

  const copy = useCallback(
    async (value: string, noun?: string): Promise<boolean> => {
      const ok = await copyText(value);
      if (ok) {
        // One message, however often the button is pressed.
        toast.success(noun ? `${noun} copied` : 'Copied', { id: 'copied' });
        setCopied(true);
        if (timeoutRef.current) clearTimeout(timeoutRef.current);
        timeoutRef.current = setTimeout(() => setCopied(false), resetMs);
      } else {
        toast.error(
          noun ? `Failed to copy ${noun.toLowerCase()}` : 'Copy failed',
        );
      }
      return ok;
    },
    [resetMs],
  );

  return { copied, copy };
}
