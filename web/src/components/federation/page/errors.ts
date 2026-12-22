import { ApiError, apiErrorDetail } from '../../../lib/api';

export interface SaveError {
  message: string;
  /** The record changed or was deleted since it was loaded. */
  stale: boolean;
}

export function classifySaveError(error: unknown, fallback: string): SaveError {
  if (error instanceof ApiError) {
    const detail = apiErrorDetail(error);
    if (error.status === 409) {
      const stale =
        error.code === 'stale_revision' ||
        !detail ||
        /revision|stale/i.test(detail);
      return { stale, message: detail ?? 'This record changed elsewhere.' };
    }
    return { stale: false, message: detail ?? error.message ?? fallback };
  }
  return {
    stale: false,
    message: error instanceof Error && error.message ? error.message : fallback,
  };
}

export function errorText(error: unknown, fallback: string): string {
  return classifySaveError(error, fallback).message;
}
