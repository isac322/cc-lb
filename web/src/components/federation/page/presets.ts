// What each kind of identity provider needs, in the words of the person who
// sets it up. The generated texts keep their own notes in setupGenerators.
import type { FederationIssuer } from '../../../lib/api';
import { entraTenantId } from '../consoleSteps';
import {
  type AdminIdpPreset,
  IDP_PRESETS,
  inferAuthModeForIssuer,
} from '../setupGenerators';
import {
  type Condition,
  EMPTY_ISSUER,
  type IssuerDraft,
  newCondition,
  newRuleDraft,
  type RuleDraft,
} from './drafts';

export interface PresetGuide {
  id: AdminIdpPreset;
  name: string;
  /** Which products it covers, where the name does not say it. */
  audience?: string;
  /** What to do at the provider first. */
  prepare: string;
  /** What to match on, where the usual choice does not work. */
  matching?: string;
}

export const PRESET_GUIDES: readonly PresetGuide[] = [
  {
    id: 'google_workspace',
    name: 'Google Workspace',
    prepare:
      'In Google Cloud Console, create an OAuth client of the type “Desktop app”. Its client ID is the audience.',
  },
  {
    id: 'okta',
    name: 'Okta',
    prepare:
      'In Okta, create a native OpenID Connect app with Authorization Code and PKCE, and http://127.0.0.1:8400/callback as the redirect address. Okta compares the port, so clients need redirect_port = 8400. Allow Device Authorization too if people sign in on machines without a browser. The client ID is the audience.',
  },
  {
    id: 'entra_id',
    name: 'Microsoft Entra ID',
    prepare:
      'In Entra, register a single-tenant app and add http://127.0.0.1:8400/callback to its manifest as a mobile and desktop redirect address. The application ID is the audience. Entra does not say whether an email was verified, so match the tenant ID (claim tid) or groups.',
  },
  {
    id: 'cloudflare_access',
    name: 'Cloudflare Access',
    prepare:
      'In Cloudflare, open the Access application and copy its Application Audience (AUD) tag.',
    matching:
      'Match the subject. Match an email only if your Access policy checks it, and then accept unverified email.',
  },
  {
    id: 'github_actions',
    name: 'GitHub Actions',
    prepare:
      'The workflow needs "id-token: write" and a token for the audience you enter here.',
  },
  {
    id: 'custom_oidc',
    name: 'Another provider',
    audience: 'Keycloak, Kubernetes, any OpenID Connect',
    prepare:
      'Needs a discovery document over HTTPS, or its keys under Technical details.',
  },
];

const ENTRA_HOST = 'https://login.microsoftonline.com/';

/** A new rule that starts the way rules for this provider usually do. */
export function newRuleFor(issuer: FederationIssuer): RuleDraft {
  if (issuer.issuer_url.startsWith(ENTRA_HOST)) {
    return newRuleDraft(
      newCondition('exact_claim', {
        claim: 'tid',
        value: entraTenantId(issuer.issuer_url) ?? '',
      }),
    );
  }
  switch (inferAuthModeForIssuer({ ...issuer, proxy_header: null })) {
    case 'workload_file':
      return {
        ...newRuleDraft(newCondition('sub_prefix')),
        mode: 'explicit_principal',
      };
    case 'cloudflare_access':
      return newRuleDraft(newCondition('sub_exact'));
    default:
      return newRuleDraft(newCondition('email_domain'));
  }
}

/** The claim that the generators match by default for this provider. */
function firstCondition(preset: AdminIdpPreset): Condition {
  switch (preset) {
    case 'cloudflare_access':
      return newCondition('sub_exact');
    case 'github_actions':
      return newCondition('exact_claim', { claim: 'repository' });
    case 'entra_id':
      return newCondition('exact_claim', { claim: 'tid' });
    default:
      return newCondition('email_domain');
  }
}

/** Starting values; an address that is the same for everyone is filled in. */
export function presetDrafts(preset: AdminIdpPreset): {
  issuer: IssuerDraft;
  rule: RuleDraft;
} {
  const { issuerUrlPlaceholder } = IDP_PRESETS[preset];
  const guide = PRESET_GUIDES.find(({ id }) => id === preset);
  const fixedUrl = preset === 'google_workspace' || preset === 'github_actions';
  return {
    issuer: {
      ...EMPTY_ISSUER,
      name: preset === 'custom_oidc' ? '' : (guide?.name ?? ''),
      issuerUrl: fixedUrl ? issuerUrlPlaceholder : '',
    },
    rule: newRuleDraft(firstCondition(preset)),
  };
}
