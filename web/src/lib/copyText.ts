/**
 * Copies `text`; false when the browser allows no way to do it. Never throws.
 * The admin web is often served over plain http, where `navigator.clipboard`
 * is undefined, so this falls back to copying a selection.
 */
export async function copyText(text: string): Promise<boolean> {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Refused, for example in an iframe: the selection may still work.
    }
  }
  return copyViaSelection(text);
}

function copyViaSelection(text: string): boolean {
  const focused =
    document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null;
  // A modal takes the focus back from anything outside it.
  const host =
    focused?.closest('[role=dialog], [role=alertdialog]') ??
    document.querySelector('[aria-modal=true]') ??
    document.body;
  const area = document.createElement('textarea');
  area.value = text;
  area.readOnly = true;
  area.style.position = 'fixed';
  area.style.top = '0';
  area.style.opacity = '0';
  host.appendChild(area);
  area.focus({ preventScroll: true });
  area.select();
  let ok = false;
  try {
    ok = document.activeElement === area && document.execCommand('copy');
  } catch {
    ok = false;
  }
  area.remove();
  focused?.focus({ preventScroll: true });
  return ok;
}
