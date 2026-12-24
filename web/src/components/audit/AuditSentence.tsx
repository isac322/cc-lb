import { Link, type LinkProps } from '@tanstack/react-router';
import { cx } from '../ui/primitives';
import type { AuditTarget, NameMaps } from './auditEntry';
import type { SentencePart } from './auditSentence';

const LINK_CLASS =
  'touch-target inline-block max-w-full rounded-xs font-medium text-text underline decoration-subtle-strong underline-offset-4 hover:decoration-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** Where a target lives, while it still exists. */
function targetPage(target: AuditTarget, maps: NameMaps): LinkProps | null {
  const { id, kind } = target;
  if (!id) return null;
  switch (kind) {
    case 'principal':
      return maps.principals.has(id)
        ? { to: '/principals', search: { selectedId: id } }
        : null;
    case 'upstream':
      return maps.upstreams.has(id)
        ? { to: '/upstreams', search: { selectedId: id } }
        : null;
    case 'plugin':
      return maps.plugins?.has(id)
        ? {
            to: '/plugins',
            search: { plugin: id, action: undefined, tab: undefined },
          }
        : null;
    case 'actor':
      return maps.actors?.has(id)
        ? { to: '/access', search: { person: id } }
        : null;
    case 'role':
      return maps.roles?.has(id)
        ? { to: '/access', search: { tab: 'roles', role: id } }
        : null;
    case 'issuer':
      return maps.issuers?.has(id)
        ? { to: '/federation', search: { selectedId: id } }
        : null;
    case 'rule':
      return { to: '/federation' };
    case 'settings':
      return { to: '/settings' };
  }
}

/** The target's name, linked to its page while the object still exists. */
export function TargetLink({
  target,
  maps,
}: {
  target: AuditTarget;
  maps: NameMaps;
}) {
  const page = targetPage(target, maps);
  const name = (
    <span className={cx(!target.resolved && 'font-mono text-data')}>
      {target.name}
    </span>
  );
  return page ? (
    <Link {...page} className={LINK_CLASS}>
      {name}
    </Link>
  ) : (
    name
  );
}

/**
 * An audit sentence: names stand out, the words between them stay quiet. With
 * `links`, the names of objects that still exist lead to their page.
 */
export function AuditSentence({
  parts,
  links,
}: {
  parts: readonly SentencePart[];
  links?: NameMaps;
}) {
  return parts.map((part, index) =>
    typeof part === 'string' ? (
      part
    ) : links && part.target && targetPage(part.target, links) ? (
      <Link
        key={index}
        {...targetPage(part.target, links)}
        className={cx(LINK_CLASS, 'wrap-anywhere')}
      >
        {part.name}
      </Link>
    ) : part.mono ? (
      <span key={index} className="font-mono text-data text-text wrap-anywhere">
        {part.name}
      </span>
    ) : (
      // An inline block moves to the next line whole instead of breaking at a
      // hyphen; it wraps inside only when it is wider than the line.
      <span
        key={index}
        className="inline-block max-w-full font-medium text-text wrap-anywhere"
      >
        {part.name}
      </span>
    ),
  );
}
