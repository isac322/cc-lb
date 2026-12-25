// Inline editors on the upstream pane save against the revision they opened
// with. When someone else saved in between, the server refuses the write;
// the editor keeps the draft and says why instead of overwriting.
export const STALE_EDITOR_MESSAGE =
  'This upstream changed since you opened the editor. Cancel → open it again.';
