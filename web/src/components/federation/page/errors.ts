import { ApiError, apiErrorDetail } from '../../../lib/api';
import { isStaleRevision, serverSentence } from '../../../lib/errors';

export interface SaveError {
  message: string;
  /** The record changed or was deleted since it was loaded. */
  stale: boolean;
}

/** A field whose value another record already has. */
export type TakenField = 'name' | 'issuerUrl';

export const TAKEN_TEXT: Record<TakenField, string> = {
  name: 'This name is taken',
  issuerUrl: 'Another identity provider has this address',
};

/** The server passes on what the database said about a value that is taken. */
export function takenField(error: unknown): TakenField | null {
  const detail = error instanceof ApiError ? apiErrorDetail(error) : null;
  if (!detail || !/unique constraint/i.test(detail)) return null;
  return detail.includes('issuer_url') ? 'issuerUrl' : 'name';
}

export function classifySaveError(error: unknown, fallback: string): SaveError {
  const detail = error instanceof ApiError ? apiErrorDetail(error) : null;
  const taken = takenField(error);
  if (taken) return { stale: false, message: TAKEN_TEXT[taken] };
  const stale =
    isStaleRevision(error) ||
    (error instanceof ApiError &&
      error.status === 409 &&
      (!detail || /revision|stale/i.test(detail)));
  return { stale, message: serverSentence(error) ?? fallback };
}

export function errorText(error: unknown, fallback: string): string {
  return classifySaveError(error, fallback).message;
}
