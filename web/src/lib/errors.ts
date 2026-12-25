import { toast } from 'sonner';
import { ApiError, apiErrorDetail } from './api';

/** The server refused a write made against an older revision. */
export function isStaleRevision(error: unknown): boolean {
  return (
    error instanceof ApiError &&
    (error.status === 412 ||
      error.status === 428 ||
      (error.status === 409 && error.code === 'stale_revision'))
  );
}

/** Wire names of fields, as the pages call them. */
export function withFieldNames(text: string): string {
  return text
    .replace(/^base_url\b/, 'Endpoint')
    .replace(/\bbase_url\b/g, 'endpoint');
}

/** What the server says about a failure. A bare code tells a reader nothing. */
export function serverSentence(error: unknown): string | undefined {
  if (isStaleRevision(error)) {
    return 'It was changed elsewhere meanwhile. Try again.';
  }
  const text =
    (error instanceof ApiError ? apiErrorDetail(error) : null) ??
    (error instanceof Error ? error.message : '');
  return /\s/.test(text.trim()) ? withFieldNames(text) : undefined;
}

/** What did not happen, then the server's words: for a line inside a form. */
export function failureText(title: string, error: unknown): string {
  const sentence = serverSentence(error);
  return sentence ? `${title}. ${sentence}` : title;
}

/** The same as a toast: what did not happen, with the server's words below. */
export function reportFailure(title: string, error: unknown): void {
  toast.error(title, { description: serverSentence(error) });
}
