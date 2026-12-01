# PR #1442 visual evidence

Captured against the built Admin Web SPA served with strictly synthetic local QA fixtures (`qa.example`, `agent.example`, `127.0.0.1:19182`, `fed-dev-82217924`) via authenticated local reverse proxies:

- **Before (`baseSource`)**: `b0b4e9ea6c2fb089ddad7020ea21d1fb2820ed9d` (`origin/master`)
- **After (`afterSource`)**: `a6e5661de8cd3d480a698b9aeab782d2710ef290` (after mobile card reflow fix for `web/src/routes/federation.tsx` and `web/src/routes/principals.tsx`; only this visual evidence directory follows)

## Captures

| State | Route / View | Viewport | Theme | File | Assertions |
| --- | --- | --- | --- | --- | --- |
| Before | Principals (`fed-dev-82217924`) | 1440x900 | Dark | [before-principals-1440-dark.png](./before-principals-1440-dark.png) | Aligned at `API keys` -> `Access`; no `Federation` nav link and no `Federated identities` card (`scrollWidth=1440<=1440`) |
| Before | Principals (`fed-dev-82217924`) | 390x844 | Dark | [before-principals-390-dark.png](./before-principals-390-dark.png) | Aligned mobile `API keys` -> `Access` baseline (`scrollWidth=390<=390`) |
| After | Federation (top sections) | 1440x900 | Dark | [after-federation-1440-dark.png](./after-federation-1440-dark.png) | Desktop `Federation` view: OIDC Issuers, Mapping Rules, External Identities (`scrollWidth=1440<=1440`, zero table overflow) |
| After | Federation (top sections) | 1440x900 | Light | [after-federation-1440-light.png](./after-federation-1440-light.png) | Light theme contrast and desktop table layout (`scrollWidth=1440<=1440`) |
| After | Federation (Signing Keys) | 1440x900 | Dark | [after-federation-signing-keys-1440-dark.png](./after-federation-signing-keys-1440-dark.png) | Desktop `External Identities` and `Signing Keys` (`active` / `retired`, timestamps, `Retire` controls) |
| After | Federation | 768x1024 | Dark | [after-federation-768-dark.png](./after-federation-768-dark.png) | Tablet responsive card layout (`scrollWidth=768<=768`, all inner wrappers `702<=702`, zero sideways scrolling) |
| After | Federation (Issuers & Rules cards) | 390x844 | Dark | [after-federation-390-dark.png](./after-federation-390-dark.png) | Mobile card reflow: Issuer URL, Status (`Enabled`), Audiences, `Edit`/`Delete`, Rule Mode/TTL/Claims/Actions all visible (`scrollWidth=390<=390`, wrappers `356<=356`) |
| After | Federation (Signing Keys cards) | 390x844 | Dark | [after-federation-signing-keys-390-dark.png](./after-federation-signing-keys-390-dark.png) | Mobile card reflow: `KID`, `active`/`retired`, `EdDSA`, `Created`/`Retired` timestamps, and `Retire` visible without truncation (`scrollWidth=390<=390`, wrappers `356<=356`) |
| After | Federation (Edit mapping rule dialog) | 1440x900 | Dark | [after-federation-rule-dialog-1440-dark.png](./after-federation-rule-dialog-1440-dark.png) | `groups any` input, `Add group` button, and literal DN chip remove control separated outside `<Field>` label |
| After | Federation (Edit mapping rule dialog) | 390x844 | Dark | [after-federation-rule-dialog-390-dark.png](./after-federation-rule-dialog-390-dark.png) | Mobile rule modal layout with accessible `groups any` input, `Add group`, chip removal, and footer buttons (`scrollWidth=390<=390`) |
| After | Principals (`fed-dev-82217924`) | 1440x900 | Dark | [after-principals-1440-dark.png](./after-principals-1440-dark.png) | Aligned at `API keys` -> `Federated identities` -> `Access`; `Federation` nav link and `agent-dev` binding visible (`758<=758`) |
| After | Principals (`fed-dev-82217924`) | 768x1024 | Dark | [after-principals-768-dark.png](./after-principals-768-dark.png) | Tablet single-card `Federated identities` layout (`Subject`, `Unlink`, `Authority`, `Last seen` visible; wrapper `342<=342`) |
| After | Principals (`fed-dev-82217924`) | 390x844 | Dark | [after-principals-390-dark.png](./after-principals-390-dark.png) | Mobile card reflow on `Federated identities`: `Subject`, `Unlink`, `Authority`, and `Last seen 3h ago` immediately visible with zero horizontal scrolling (`356<=356`) |

All 13 captures passed `scrollWidth <= innerWidth`, zero inner `div.overflow-x-auto` overflow, zero console/page/HTTP/unhandled-rejection errors, and visual inspection of every PNG. Only synthetic demo entities appear and no credentials are exposed.
