import { cx } from '../ui/primitives';
import { permissionAreas, permissionPhrase } from './permissions';

function PermissionItem({
  name,
  highRisk,
  code,
}: {
  name: string;
  highRisk: boolean;
  code: boolean;
}) {
  const phrase = permissionPhrase(name);
  return (
    <li className="flex min-w-0 flex-wrap items-baseline gap-x-2">
      <span className="min-w-0 text-body text-text wrap-anywhere">
        {phrase}
      </span>
      {highRisk ? (
        <span className="text-caption text-warn-text">High risk</span>
      ) : null}
      {code && phrase !== name ? (
        <code className="min-w-0 font-mono text-data text-text-faint wrap-anywhere">
          {name}
        </code>
      ) : null}
    </li>
  );
}

/** Permissions as plain phrases under the part of the console they open. */
export function PermissionAreas({
  permissions,
  starred,
  headingLevel = 4,
  code = false,
  columns = false,
}: {
  permissions: Iterable<string>;
  starred: ReadonlySet<string>;
  headingLevel?: 3 | 4;
  /** Adds the permission's wire name. */
  code?: boolean;
  columns?: boolean;
}) {
  const Heading = `h${headingLevel}` as const;
  return (
    <div className="@container">
      <div className={cx(columns && 'columns-1 gap-x-10 @2xl:columns-2')}>
        {permissionAreas(permissions).map((group) => (
          <section
            key={group.area}
            className="mb-5 break-inside-avoid last:mb-0"
          >
            <Heading className="text-label text-text-muted">
              {group.area}
            </Heading>
            <ul className="mt-1.5 flex flex-col gap-1">
              {group.permissions.map((name) => (
                <PermissionItem
                  key={name}
                  name={name}
                  highRisk={starred.has(name)}
                  code={code}
                />
              ))}
            </ul>
          </section>
        ))}
      </div>
    </div>
  );
}

/** One side of a permission difference: "Gains 3 permissions" and which. */
export function PermissionChange({
  title,
  permissions,
  starred,
  code = false,
}: {
  title: string;
  permissions: readonly string[];
  /** Marks high-risk ones; leave out where the title already says so. */
  starred?: ReadonlySet<string>;
  code?: boolean;
}) {
  return (
    <section className="min-w-0">
      <h3 className="text-label text-text">{title}</h3>
      <ul className="mt-1.5 flex flex-col gap-1">
        {permissionAreas(permissions).flatMap((group) =>
          group.permissions.map((name) => (
            <PermissionItem
              key={name}
              name={name}
              highRisk={starred?.has(name) ?? false}
              code={code}
            />
          )),
        )}
      </ul>
    </section>
  );
}
