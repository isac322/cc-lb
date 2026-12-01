# PR #1442 visual evidence

Captured against the built Admin Web SPA served with strictly synthetic local QA fixtures (`qa.example`, `agent.example`, `127.0.0.1:19182`, `fed-dev-82217924`) via authenticated local reverse proxies:

- **Before (`baseSource`)**: `b0b4e9ea6c2fb089ddad7020ea21d1fb2820ed9d` (`origin/master`)
- **After (`afterSource`)**: `a9e6058c84637e24ce44254356e1feb0a49e4a19` (no application or frontend code changes after `a9e6058c8`)

## Captures

| State | Route / View | Viewport | Theme | File | Assertions |
| --- | --- | --- | --- | --- | --- |
| Before | Principals (`fed-dev-82217924`) | 1440x900 | Dark | [before-principals-1440-dark.png](./before-principals-1440-dark.png) | No `Federation` navigation link and no `Federated identities` card on principal detail (`scrollWidth=1440<=1440`) |
| Before | Principals (`fed-dev-82217924`) | 390x844 | Dark | [before-principals-390-dark.png](./before-principals-390-dark.png) | Mobile pre-change `/principals` layout (`scrollWidth=390<=390`) |
| After | Federation | 1440x900 | Dark | [after-federation-1440-dark.png](./after-federation-1440-dark.png) | `Federation` navigation item active; OIDC Issuers, Mapping Rules, External Identities, and Signing Keys rendered cleanly (`scrollWidth=1440<=1440`) |
| After | Federation | 1440x900 | Light | [after-federation-1440-light.png](./after-federation-1440-light.png) | Light theme contrast and table layout on `/federation` (`scrollWidth=1440<=1440`) |
| After | Federation | 390x844 | Dark | [after-federation-390-dark.png](./after-federation-390-dark.png) | Mobile responsive layout on `/federation` with zero horizontal overflow (`scrollWidth=390<=390`) |
| After | Federation (Edit mapping rule dialog) | 1440x900 | Dark | [after-federation-rule-dialog-1440-dark.png](./after-federation-rule-dialog-1440-dark.png) | `groups any` input, `Add group` button, and literal DN group chip remove control cleanly separated outside `<Field>` label |
| After | Principals (`fed-dev-82217924`) | 1440x900 | Dark | [after-principals-1440-dark.png](./after-principals-1440-dark.png) | `Federation` navigation link and `Federated identities` card (`agent-dev` / `dev@agent.example`) visible on principal detail (`scrollWidth=1440<=1440`) |
| After | Principals (`fed-dev-82217924`) | 390x844 | Dark | [after-principals-390-dark.png](./after-principals-390-dark.png) | Mobile `/principals` detail view showing `Federated identities` card with zero horizontal overflow (`scrollWidth=390<=390`) |

All 8 captures passed `scrollWidth <= innerWidth`, zero console/page/HTTP/unhandled-rejection errors, and visual inspection of every PNG. Only synthetic demo entities appear and no credentials are exposed.
