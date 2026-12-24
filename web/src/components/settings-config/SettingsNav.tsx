import { Link } from '@tanstack/react-router';
import { ChevronRight } from 'lucide-react';
import type { ReactNode } from 'react';
import { cx } from '../ui/primitives';
import {
  CONFIG_PLACES,
  OTHER_PLACES,
  type PlaceId,
  type SettingChange,
} from './settingRows';

function PlaceLink({
  id,
  label,
  current,
  changed,
  errors,
}: {
  id: PlaceId;
  label: string;
  current: boolean;
  changed: number;
  errors: number;
}) {
  return (
    <li>
      <Link
        to="/settings"
        search={{ category: id }}
        resetScroll
        aria-current={current ? 'page' : undefined}
        className={cx(
          'gate-quiet relative flex min-h-12 items-center gap-2 rounded-sm px-3 text-body transition-colors @2xl:min-h-11 @2xl:lg:min-h-[2.125rem]',
          'hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
          current ? 'font-medium text-text' : 'text-text-muted',
        )}
      >
        <span className="min-w-0 flex-1">{label}</span>
        {/* The open place shows its own changes and errors. */}
        {current ? null : errors > 0 ? (
          <span className="text-caption text-danger-text tabular-nums">
            {errors}
            <span className="sr-only">
              {errors === 1 ? ' error' : ' errors'}
            </span>
          </span>
        ) : changed > 0 ? (
          <span className="text-caption text-text tabular-nums">
            {changed}
            <span className="@2xl:sr-only"> unsaved</span>
          </span>
        ) : null}
        <ChevronRight
          aria-hidden="true"
          strokeWidth={1.75}
          className="size-4 shrink-0 text-text-faint @2xl:hidden"
        />
      </Link>
    </li>
  );
}

/** Beside the settings when they fit, otherwise the page before them. */
export function SettingsNav({
  current,
  chosen,
  changes,
  errorPlaces,
  search,
}: {
  current: PlaceId | null;
  /** A place was opened; without room for both only that place shows. */
  chosen: boolean;
  changes: readonly SettingChange[];
  errorPlaces: readonly string[];
  search: ReactNode;
}) {
  const link = (place: { id: PlaceId; label: string }) => (
    <PlaceLink
      key={place.id}
      id={place.id}
      label={place.label}
      current={place.id === current}
      changed={changes.filter((change) => change.place === place.id).length}
      errors={errorPlaces.filter((id) => id === place.id).length}
    />
  );
  return (
    <div
      className={cx(
        'shell-sticky z-[21] self-start @2xl:sticky @2xl:top-[calc(var(--shell-top,0px)+1.25rem)] @2xl:block',
        chosen && 'hidden',
      )}
    >
      {search}
      <nav
        aria-label="Settings"
        data-testid="config-category-nav"
        className="mt-3"
      >
        <ul className="flex flex-col @max-2xl:divide-y @max-2xl:divide-subtle">
          {CONFIG_PLACES.map(link)}
        </ul>
        <p
          id="settings-other"
          className="px-3 pt-5 pb-1.5 text-caption text-text-faint"
        >
          Other
        </p>
        <ul
          aria-labelledby="settings-other"
          className="flex flex-col @max-2xl:divide-y @max-2xl:divide-subtle"
        >
          {OTHER_PLACES.map(link)}
        </ul>
      </nav>
    </div>
  );
}
