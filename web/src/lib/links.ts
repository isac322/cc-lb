import type { LogStatusFilter } from './logRows';
import type { ProviderFamily } from './providers';
import type { TimePreset } from './timePresets';

export interface LogsLinkTarget {
  principal?: string | undefined;
  upstream?: string | undefined;
  provider?: ProviderFamily | undefined;
  model?: string | undefined;
  harness?: string | undefined;
  /** A client's session, with the requests of its subagents. */
  session?: string | undefined;
  /** One thread, or the session of a client that reports only that. */
  thread?: string | undefined;
  status?: LogStatusFilter | undefined;
  range?: TimePreset | undefined;
  request?: string | undefined;
}

/** `<Link {...logsLink({ upstream: id, range, status: 'errors' })}>`. */
export function logsLink(target: LogsLinkTarget = {}) {
  return {
    to: '/logs' as const,
    search: {
      principal_id: target.principal,
      upstream_id: target.upstream,
      provider: target.provider,
      model: target.model,
      harness: target.harness,
      session_id: target.session,
      // An ID names one session, however old it is.
      since_unix_secs:
        (target.session || target.thread) && !target.range ? 0 : undefined,
      session: target.thread,
      status: target.status,
      range: target.range,
      request: target.request,
    },
  };
}

export interface AuditLinkTarget {
  /** Audit target kind on the wire, e.g. `principal` or `upstream`. */
  kind: string;
  id: string;
}

/**
 * Audit entries that affect one object. Principals use the server filter;
 * every other kind is matched by the page against the entries it has loaded.
 * An object's history starts unbounded, whatever range the last page used.
 */
export function auditLink({ kind, id }: AuditLinkTarget) {
  return {
    to: '/audit' as const,
    search:
      kind === 'principal'
        ? {
            principal_id: id,
            target_kind: undefined,
            target_id: undefined,
            range: undefined,
          }
        : {
            principal_id: undefined,
            target_kind: kind,
            target_id: id,
            range: undefined,
          },
  };
}
