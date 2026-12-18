export const VIEW_AS_ROLE_KEY = 'cc-lb-view-as-role';
export const VIEW_AS_ROLE_CHANGED_EVENT = 'cclb:view-as-role-changed';

export function notifyViewAsRoleChanged(): void {
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(VIEW_AS_ROLE_CHANGED_EVENT));
  }
}

export function getViewAsRoleId(): string | null {
  if (typeof sessionStorage === 'undefined') return null;
  const value = sessionStorage.getItem(VIEW_AS_ROLE_KEY);
  return value && value.trim() === value ? value : null;
}

export function setViewAsRoleId(roleId: string | null): void {
  if (typeof sessionStorage === 'undefined') return;
  const prev = getViewAsRoleId();
  if (roleId) {
    sessionStorage.setItem(VIEW_AS_ROLE_KEY, roleId);
  } else {
    sessionStorage.removeItem(VIEW_AS_ROLE_KEY);
  }
  const next = getViewAsRoleId();
  if (prev !== next) {
    notifyViewAsRoleChanged();
  }
}

export function clearViewAsRoleId(): void {
  setViewAsRoleId(null);
}
