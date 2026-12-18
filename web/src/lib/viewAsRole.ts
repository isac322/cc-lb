export const VIEW_AS_ROLE_KEY = 'cc-lb-view-as-role';

export function getViewAsRoleId(): string | null {
  if (typeof sessionStorage === 'undefined') return null;
  const value = sessionStorage.getItem(VIEW_AS_ROLE_KEY);
  return value && value.trim() === value ? value : null;
}

export function setViewAsRoleId(roleId: string | null): void {
  if (typeof sessionStorage === 'undefined') return;
  if (roleId) {
    sessionStorage.setItem(VIEW_AS_ROLE_KEY, roleId);
  } else {
    sessionStorage.removeItem(VIEW_AS_ROLE_KEY);
  }
}

export function clearViewAsRoleId(): void {
  setViewAsRoleId(null);
}
