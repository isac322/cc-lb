import { type ReactNode, useId } from 'react';
import { Tabs, tabPanelProps } from './Tabs';

export interface DetailTabItem<T extends string = string> {
  id: T;
  label: string;
  count?: ReactNode;
  content: ReactNode;
}

interface DetailTabsProps<T extends string> {
  ariaLabel: string;
  items: readonly DetailTabItem<T>[];
  value: T;
  onChange: (id: T) => void;
}

/** The parts of one object, one at a time. */
export function DetailTabBar<T extends string>({
  ariaLabel,
  items,
  value,
  onChange,
}: DetailTabsProps<T>) {
  const idPrefix = useId();
  const current = items.find((item) => item.id === value) ?? items[0];
  if (!current) return null;
  return (
    <div className="min-w-0" data-detail-tabs="tabs">
      <Tabs
        ariaLabel={ariaLabel}
        idPrefix={idPrefix}
        value={current.id}
        onChange={onChange}
        items={items.map((item) => ({
          value: item.id,
          label: item.label,
          trailing: item.count,
        }))}
      />
      <div
        {...tabPanelProps(idPrefix, current.id)}
        className="flex min-w-0 flex-col gap-10 rounded-xs pt-6"
      >
        {current.content}
      </div>
    </div>
  );
}
