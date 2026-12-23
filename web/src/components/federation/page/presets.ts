// What each kind of identity provider needs, in the words of the person who
// sets it up. The generated texts keep their own notes in setupGenerators.
import type { FederationIssuer } from '../../../lib/api';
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
  /** Who signs in with it. */
  audience: string;
  /** What to do at the provider first. */
  prepare: string;
  /** What to match on, where the usual choice does not work. */
  matching?: string;
}

export const PRESET_GUIDES: readonly PresetGuide[] = [
  {
    id: 'google_workspace',
    name: 'Google Workspace',
    audience: 'People with a Google work account',
    prepare:
      'In Google Cloud Console, create an OAuth client of the type “Desktop app”. Its client ID is the audience.',
  },
  {
    id: 'okta',
    name: 'Okta',
    audience: 'People in your Okta organization',
    prepare:
      'In Okta, create a native OpenID Connect app with Authorization Code and PKCE, and http://127.0.0.1:8400/callback as the redirect address. Okta compares the port, so clients need redirect_port = 8400. Allow Device Authorization too if people sign in on machines without a browser. The client ID is the audience.',
  },
  {
    id: 'entra_id',
    name: 'Microsoft Entra ID',
    audience: 'People with a Microsoft work account',
    prepare:
      'In Entra, register a single-tenant app and add http://127.0.0.1:8400/callback to its manifest as a mobile and desktop redirect address. The application ID is the audience. Entra does not say whether an email was verified, so match the tenant ID (claim tid) or groups.',
  },
  {
    id: 'cloudflare_access',
    name: 'Cloudflare Access',
    audience: 'People and services already behind Cloudflare Access or WARP',
    prepare:
      'In Cloudflare, open the Access application and copy its Application Audience (AUD) tag.',
    matching:
      'Cloudflare does not say whether an email was verified, so match the subject. Match an email only if your Access policy checks it, and then accept unverified email.',
  },
  {
    id: 'github_actions',
    name: 'GitHub Actions',
    audience: 'Workflows in your repositories, without stored secrets',
    prepare:
      'Nothing to create at GitHub. The workflow needs the permission “id-token: write” and asks for a token with the audience you enter here, normally the address of cc-lb.',
  },
  {
    id: 'custom_oidc',
    name: 'Another provider',
    audience: 'Keycloak, Kubernetes or any OpenID Connect provider',
    prepare:
      'The provider must publish its OpenID Connect discovery document over HTTPS. If cc-lb cannot reach it, paste the provider’s keys under Technical details.',
  },
];

/** A new rule that starts the way rules for this provider usually do. */
export function newRuleFor(issuer: FederationIssuer): RuleDraft {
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

function firstCondition(preset: AdminIdpPreset): Condition {
  switch (preset) {
    case 'cloudflare_access':
      return newCondition('sub_exact');
    case 'entra_id':
      return newCondition('exact_claim', { claim: 'tid' });
    case 'github_actions':
      return newCondition('exact_claim', { claim: 'repository' });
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
  const rule = newRuleDraft(firstCondition(preset));
  return {
    issuer: {
      ...EMPTY_ISSUER,
      name: preset === 'custom_oidc' ? '' : (guide?.name ?? ''),
      issuerUrl: fixedUrl ? issuerUrlPlaceholder : '',
    },
    rule:
      preset === 'github_actions'
        ? { ...rule, mode: 'explicit_principal' }
        : rule,
  };
}
