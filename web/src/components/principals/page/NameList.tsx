import type { ReactNode } from 'react';
import {
  isNearLimit,
  isServing,
  NEAR_LIMIT_LABEL,
  type UpstreamState,
} from '../../../lib/upstreamState';
import { UpstreamType } from '../../ui/UpstreamType';

/** Names in a sentence. Each one stays whole unless it is wider than the line. */
export function NameList({ names }: { names: readonly string[] }) {
  return names.map((name, index) => (
    <span key={name}>
      <span className="inline-block max-w-full align-top wrap-anywhere">
        {name}
        {index < names.length - 1 ? ',' : null}
      </span>{' '}
    </span>
  ));
}

/** Upstreams side by side, each with what it is under its name. */
export function UpstreamNames({
  items,
}: {
  items: readonly { id: string; name: string; condition: ReactNode }[];
}) {
  return (
    <ul className="flex flex-wrap gap-x-8 gap-y-2">
      {items.map((item) => (
        <li key={item.id} className="min-w-0 max-w-full">
          <span className="wrap-anywhere">{item.name}</span>
          {item.condition ? <> {item.condition}</> : null}
          <UpstreamType upstream={item.id} />
        </li>
      ))}
    </ul>
  );
}

/** What keeps an upstream from taking requests, or null when all is well. */
export function upstreamCondition(state: UpstreamState | undefined): ReactNode {
  const [text, tone] = !state
    ? []
    : state.off
      ? ['Off', 'text-text-faint']
      : isServing(state) === false
        ? ['Not serving', 'text-danger-text']
        : state.faults.length > 0
          ? ['Needs action', 'text-warn-text']
          : isNearLimit(state)
            ? [NEAR_LIMIT_LABEL, 'text-warn-text']
            : [];
  return text ? (
    <span className={`text-body-sm font-normal ${tone}`}>{text}</span>
  ) : null;
}
