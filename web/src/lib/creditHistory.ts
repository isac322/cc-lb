import type {
  CreditHistoryResponse,
  CreditPoolHistory,
  CreditUpstreamHistory,
} from './api';

const PLAIN_DECIMAL = /^[+-]?[0-9]+(?:\.[0-9]+)?$/;

/** Truncate the original decimal string once, without a floating-point conversion. */
export function formatCreditInteger(raw: string | null | undefined): string {
  if (raw == null || !PLAIN_DECIMAL.test(raw)) return '—';
  const unsigned = raw.replace(/^[+-]/, '');
  const integer = unsigned.split('.')[0].replace(/^0+(?=\d)/, '');
  const sign = raw.startsWith('-') && integer !== '0' ? '-' : '';
  return sign + integer.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
}

/** Numeric coordinates are disposable; original decimal strings remain the label. */
export function creditChartCoordinate(
  raw: string | null | undefined,
): number | null {
  if (raw == null || !PLAIN_DECIMAL.test(raw)) return null;
  const number = Number(raw);
  if (!Number.isFinite(number) || Math.abs(number) > Number.MAX_SAFE_INTEGER)
    return null;
  if (number === 0 && /[1-9]/.test(raw)) return null;
  return Object.is(number, -0) ? 0 : number;
}

export interface CreditMiniData {
  history: CreditUpstreamHistory;
  start: number;
  end: number;
}

export function creditMiniData(
  response: CreditHistoryResponse | undefined,
): Map<string, CreditMiniData> {
  if (response == null) return new Map();
  const end =
    response.until_unix_secs >= response.now_unix_secs
      ? response.pool.latest.at_unix_millis / 1000
      : response.until_unix_secs;
  return new Map(
    response.upstreams.map((history) => [
      history.upstream_id,
      {
        history,
        start: response.since_unix_secs,
        end,
      },
    ]),
  );
}

export function hasCreditHistory(
  history: CreditPoolHistory | undefined,
): boolean {
  return (
    history != null &&
    (history.latest.balance != null ||
      history.series.some((point) => point.balance != null))
  );
}
