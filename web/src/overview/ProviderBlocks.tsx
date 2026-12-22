import type { ReactNode } from 'react';

export interface ProviderBlock {
  id: string;
  title: string;
  figures: readonly { label: string; value: ReactNode }[];
}

/** A provider matrix on a phone: one block of labelled figures per provider. */
export function ProviderBlocks({
  blocks,
}: {
  blocks: readonly ProviderBlock[];
}) {
  return (
    <div className="flex flex-col gap-5">
      {blocks.map(({ id, title, figures }) => (
        <div key={id}>
          <h3 className="border-b border-subtle pb-2 text-body font-medium text-text">
            {title}
          </h3>
          <dl className="mt-2 grid grid-cols-[minmax(0,1fr)_auto] gap-x-4 gap-y-1.5 text-body tabular-nums">
            {figures.map(({ label, value }) => (
              <div key={label} className="contents">
                <dt className="text-text-muted">{label}</dt>
                <dd className="text-right text-text">{value}</dd>
              </div>
            ))}
          </dl>
        </div>
      ))}
    </div>
  );
}
