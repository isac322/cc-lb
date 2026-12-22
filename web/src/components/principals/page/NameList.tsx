import type { ReactNode } from 'react';
import {
  isNearLimit,
  isServing,
  type UpstreamState,
} from '../../../lib/upstreamState';

/** Names in a sentence. Each one stays whole unless it is wider than the line. */
export function NameList({
  items,
}: {
  items: readonly { key: string; name: string; condition?: ReactNode }[];
}) {
  return items.map((item, index) => (
    <span key={item.key}>
      <span className="inline-block max-w-full align-top wrap-anywhere">
        {item.name}
        {item.condition ? <> {item.condition}</> : null}
        {index < items.length - 1 ? ',' : null}
      </span>{' '}
    </span>
  ));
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
            ? ['Full or filling early', 'text-warn-text']
            : [];
  return text ? (
    <span className={`text-body-sm font-normal ${tone}`}>{text}</span>
  ) : null;
}
