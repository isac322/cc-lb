# PR #1434 visual evidence

Captured from commit `52d24f2d9729c2b666219b192c48c0a8c4fa399b` against the built Admin Web SPA served via Vite preview (`bun run preview`) with strictly sanitized Playwright route fixtures.

## Captures

| Route / View | Viewport | Theme | File | Assertions |
| --- | --- | --- | --- | --- |
| Overview | 1440x900 | Dark | [after-overview-1440-dark.png](./after-overview-1440-dark.png) | `priority`, `ultrafast`, and `review` Kind unclipped; multi-badge overflow pill dropped whole; `scrollWidth <= innerWidth` |
| Overview | 1280x800 | Dark | [after-overview-1280-dark.png](./after-overview-1280-dark.png) | `priority`, `ultrafast`, and `review` Kind unclipped; 0 partial badge slices |
| Logs & Events | 1440x900 | Dark | [after-logs-1440-dark.png](./after-logs-1440-dark.png) | All single-badge tiers & `review` Kind unclipped; base `default`/`auto` hidden |
| Request Detail Drawer | 1440x900 | Dark | [after-drawer-priority-1440-dark.png](./after-drawer-priority-1440-dark.png) | Drawer renders `Service tier: priority` (and `ultrafast`/`flex`, while omitting `default`) |
| Logs & Events | 1440x900 | Light | [after-logs-1440-light.png](./after-logs-1440-light.png) | Light theme contrast & badge layout verified |
| Logs & Events | 1280x800 | Dark | [after-logs-1280-dark.png](./after-logs-1280-dark.png) | Sidebar expanded desktop baseline with unclipped `priority`, `ultrafast`, and `review` Kind |
| Logs & Events | 390x844 | Dark | [after-logs-390-dark.png](./after-logs-390-dark.png) | Mobile card layout with 0 horizontal overflow |
| Principals | 1440x900 | Dark | [after-principals-1440-dark.png](./after-principals-1440-dark.png) | Principal request table badges & `review` Kind unclipped |
| Principals (scrolled right) | 1440x900 | Dark | [after-principals-cost-1440-dark.png](./after-principals-cost-1440-dark.png) | Right-scrolled split pane showing `Cost` header and unclipped per-request USD values |
| Principals | 1280x800 | Dark | [after-principals-1280-dark.png](./after-principals-1280-dark.png) | Compact-desktop principal table unclipped (including `high` + `flex`) |
| Upstreams | 1440x900 | Dark | [after-upstreams-1440-dark.png](./after-upstreams-1440-dark.png) | Upstream request table badges & `review` Kind unclipped |
| Upstreams (scrolled right) | 1440x900 | Dark | [after-upstreams-cost-1440-dark.png](./after-upstreams-cost-1440-dark.png) | Right-scrolled split pane showing `Cost` header and unclipped per-request USD values |
| Upstreams | 1280x800 | Dark | [after-upstreams-1280-dark.png](./after-upstreams-1280-dark.png) | Compact-desktop upstream table unclipped |

All captures passed horizontal-overflow checks, zero console/page/HTTP errors, zero unexpected `default`/`auto` badges, zero partial badge slices, and visual inspection of every PNG. Only synthetic demo entities appear.
