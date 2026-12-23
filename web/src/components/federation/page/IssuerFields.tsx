import { Input } from '@ui-sdk/react/input';
import { Textarea } from '@ui-sdk/react/textarea';
import { type FocusEvent, type ReactNode, useState } from 'react';
import { cx, Field, INPUT_CLASS } from '../../ui/primitives';
import { type Errors, type IssuerDraft, splitList } from './drafts';
import { Disclosure, type ShownErrors } from './parts';

const MONO_INPUT_CLASS = cx(INPUT_CLASS, 'font-mono text-data');

type TextField = Exclude<keyof IssuerDraft, 'enabled'>;

const TECHNICAL: readonly TextField[] = [
  'jwksUri',
  'inlineJwks',
  'proxyHeader',
  'fallbackSubjectClaim',
];

function technicalSummary(draft: IssuerDraft): string {
  const keys = draft.inlineJwks.trim()
    ? 'Fixed keys'
    : draft.jwksUri.trim()
      ? 'Keys from a set address'
      : 'Keys found automatically';
  return [
    keys,
    draft.proxyHeader.trim() ? `header ${draft.proxyHeader.trim()}` : null,
    draft.fallbackSubjectClaim.trim()
      ? `fallback ${draft.fallbackSubjectClaim.trim()}`
      : null,
  ]
    .filter(Boolean)
    .join(', ');
}

/** What cc-lb needs to know about an identity provider. */
export function IssuerFields({
  draft,
  onChange,
  errors,
  shown,
  disabled = false,
  placeholders,
  jwksHint,
  namePlaceholder = 'Google Workspace',
  aside,
  required = true,
}: {
  draft: IssuerDraft;
  onChange: (patch: Partial<IssuerDraft>) => void;
  errors: Errors<keyof IssuerDraft>;
  shown: ShownErrors;
  disabled?: boolean;
  /** Examples from the chosen provider. */
  placeholders?: { issuerUrl: string; audiences: string };
  jwksHint?: string;
  namePlaceholder?: string;
  /** Under the issuer URL, such as a note about an existing provider. */
  aside?: ReactNode;
  /** False when an agent finds what is left empty. */
  required?: boolean;
}) {
  const hiddenError = TECHNICAL.some((key) => shown.show(key, errors[key]));
  const [opened, setOpened] = useState(
    Boolean(draft.inlineJwks || draft.fallbackSubjectClaim),
  );
  const bind = (key: TextField) => ({
    id: `fed-issuer-${key}`,
    disabled,
    value: draft[key],
    'aria-invalid': shown.show(key, errors[key]) ? true : undefined,
    onBlur: (event: FocusEvent) => shown.touch(key, event),
    onChange: (event: { target: { value: string } }) =>
      onChange({ [key]: event.target.value }),
  });
  const error = (key: TextField) => shown.show(key, errors[key]);
  const audienceCount = splitList(draft.audiences).length;
  return (
    <div className="flex flex-col gap-5">
      <Field label="Name" required={required} error={error('name')}>
        <Input
          {...bind('name')}
          className={INPUT_CLASS}
          placeholder={namePlaceholder}
        />
      </Field>
      <Field
        label="Issuer URL"
        required={required}
        hint="Copy it exactly as the provider writes it, including any slash at the end."
        error={error('issuerUrl')}
      >
        <Input
          {...bind('issuerUrl')}
          className={MONO_INPUT_CLASS}
          placeholder={placeholders?.issuerUrl ?? 'https://accounts.google.com'}
        />
      </Field>
      {aside}
      <Field
        label="Accepted audiences"
        required={required}
        hint={
          audienceCount > 1
            ? `${audienceCount} audiences. A token needs one of them.`
            : 'Usually the client ID. Separate several with commas.'
        }
        error={error('audiences')}
      >
        <Input
          {...bind('audiences')}
          className={MONO_INPUT_CLASS}
          placeholder={placeholders?.audiences ?? 'cc-lb-proxy, api://cc-lb'}
        />
      </Field>
      <Disclosure
        title="Technical details"
        summary={technicalSummary(draft)}
        open={opened || hiddenError}
        onOpenChange={setOpened}
      >
        <Field
          label="Key address (JWKS URI)"
          hint={
            jwksHint ??
            'Leave empty to find it through OpenID Connect discovery.'
          }
          error={error('jwksUri')}
        >
          <Input
            {...bind('jwksUri')}
            className={MONO_INPUT_CLASS}
            placeholder="https://idp.example.com/keys"
          />
        </Field>
        <Field
          label="Fixed keys (JWKS JSON)"
          hint="For a provider cc-lb cannot reach over the network. No keys are fetched."
          error={error('inlineJwks')}
        >
          <Textarea
            {...bind('inlineJwks')}
            data-agent-secret=""
            className={cx(MONO_INPUT_CLASS, 'h-24 py-2')}
            placeholder={'{"keys": [...]}'}
          />
        </Field>
        <Field
          label="Proxy header"
          labelHelp="For Google IAP, set the issuer URL to https://cloud.google.com/iap and the key address to https://www.gstatic.com/iap/verify/public_key-jwk."
          hint="Set it when a proxy in front of cc-lb already signs people in, such as cf-access-jwt-assertion or x-goog-iap-jwt-assertion. Requests then need no token exchange."
          error={error('proxyHeader')}
        >
          <Input
            {...bind('proxyHeader')}
            className={MONO_INPUT_CLASS}
            placeholder="cf-access-jwt-assertion"
          />
        </Field>
        <Field
          label="Fallback subject claim"
          hint="Used only for tokens with an empty subject, such as common_name for Cloudflare service tokens. The rule must also accept it."
          error={error('fallbackSubjectClaim')}
        >
          <Input
            {...bind('fallbackSubjectClaim')}
            className={MONO_INPUT_CLASS}
            placeholder="common_name"
          />
        </Field>
      </Disclosure>
    </div>
  );
}
