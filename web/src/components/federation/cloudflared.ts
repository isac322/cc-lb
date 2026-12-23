// How a generated prompt has an agent use `cloudflared`. Federation setup and
// Connect both hand these lines out.

export const CLOUDFLARED_CHECK =
  'It also needs `cloudflared`. Check with `cloudflared --version`. If it is missing, ask me before you install it, and follow https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/ .';

/** `app` is the address of the Access application, as a shell word. */
export function cloudflaredLogin(app: string): string {
  return `Run \`cloudflared access login ${app} >/dev/null\`, because it can print the token. I sign in myself in the browser.`;
}
