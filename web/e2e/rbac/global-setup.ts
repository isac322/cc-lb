import { type ChildProcess, execFileSync, spawn } from 'node:child_process';
import { generateKeyPairSync, type KeyObject, randomBytes, sign } from 'node:crypto';
import { once } from 'node:events';
import { closeSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createServer as createHttpsServer, type Server as HttpsServer } from 'node:https';
import type { Server as NetServer } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const webDir = fileURLToPath(new URL('../..', import.meta.url));
const ACCESS_HEADER = 'cf-access-jwt-assertion';
const AUDIENCE = 'rbac-browser-e2e';
const KEY_ID = 'rbac-browser-key';

type LocalIssuer = { ca: string; server: HttpsServer; privateKey: KeyObject };
export type TestActor = 'manager' | 'viewer' | 'reader' | 'agent';

export interface RbacE2e {
  admin: string;
  web: string;
  db: string;
  release: string;
  emergency: Record<string, string>;
  people: Record<TestActor, Record<string, string>> | null;
}

async function listen(server: NetServer): Promise<number> {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Missing local port');
  return address.port;
}

async function freePort(): Promise<number> {
  const probe = createServer();
  const port = await listen(probe);
  probe.close();
  await once(probe, 'close');
  return port;
}

function child(command: string, args: string[], env: NodeJS.ProcessEnv, log: string): ChildProcess {
  const fd = openSync(log, 'a', 0o600);
  try {
    return spawn(command, args, { cwd: webDir, env, stdio: ['ignore', fd, fd] });
  } finally {
    closeSync(fd);
  }
}

async function stop(command: ChildProcess) {
  if (command.exitCode !== null || command.signalCode !== null || !command.pid) return;
  const closed = once(command, 'exit');
  command.kill('SIGTERM');
  const kill = setTimeout(() => command.kill('SIGKILL'), 4_000);
  try {
    await closed;
  } finally {
    clearTimeout(kill);
  }
}

async function waitFor(url: string, log: string, childProcess: ChildProcess, headers?: Record<string, string>) {
  const deadline = Date.now() + 20_000;
  while (Date.now() < deadline && childProcess.exitCode === null && childProcess.signalCode === null) {
    const response = await fetch(url, { headers, signal: AbortSignal.timeout(1000) }).catch(() => null);
    await response?.body?.cancel();
    if (response?.ok) return;
    await delay(100);
  }
  throw new Error(`Local process did not become ready at ${url}:\n${readFileSync(log, 'utf8')}`);
}

function localIssuer(dir: string): LocalIssuer | null {
  // On Linux the server's TLS verifier accepts process-local SSL_CERT_FILE.
  // Do not install a development CA in the workstation's system trust store.
  if (process.platform !== 'linux') return null;
  const ca = path.join(dir, 'ca.pem');
  const caKey = path.join(dir, 'ca.key');
  const cert = path.join(dir, 'issuer.pem');
  const key = path.join(dir, 'issuer.key');
  const csr = path.join(dir, 'issuer.csr');
  const extensions = path.join(dir, 'issuer.ext');
  writeFileSync(extensions, 'subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n');
  const openssl = (...args: string[]) => execFileSync('openssl', args, {
    cwd: dir,
    env: { ...process.env, RANDFILE: path.join(dir, '.rnd') },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=cc-lb RBAC tests', '-addext', 'basicConstraints=critical,CA:TRUE', '-keyout', caKey, '-out', ca);
  openssl('req', '-newkey', 'rsa:2048', '-nodes', '-subj', '/CN=127.0.0.1', '-keyout', key, '-out', csr);
  openssl('x509', '-req', '-in', csr, '-CA', ca, '-CAkey', caKey, '-CAcreateserial', '-days', '1', '-extfile', extensions, '-out', cert);
  const { publicKey, privateKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
  const jwks = JSON.stringify({ keys: [{ ...publicKey.export({ format: 'jwk' }), kid: KEY_ID, alg: 'RS256', use: 'sig' }] });
  const server = createHttpsServer({ key: readFileSync(key), cert: readFileSync(cert) }, (request, response) => {
    if (request.url !== '/cdn-cgi/access/certs') {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, { 'Content-Type': 'application/json' }).end(jwks);
  });
  return { ca, server, privateKey };
}

export default async function setup() {
  const binary = process.env.CC_LB_ADMIN_BIN ?? path.resolve(webDir, '../target/debug/cc-lb-admin');
  const release = execFileSync(binary, ['--version'], { encoding: 'utf8' }).trim().split(/\s+/)[1];
  if (!release || !/^\d+\.\d+\.\d+[\w.+-]*$/.test(release)) throw new Error('Could not determine the local binary release');
  const scratch = process.env.CCLB_RBAC_E2E_WORKDIR;
  const dir = mkdtempSync(path.join(scratch ?? tmpdir(), 'rbac-e2e-'));
  const token = randomBytes(32).toString('hex');
  const emergency = { Authorization: `Bearer ${token}` };
  let issuer: LocalIssuer | null = null;
  const processes: ChildProcess[] = [];
  const ledger = process.env.CCLB_RBAC_E2E_LEDGER;
  const session = process.env.PI_SESSION_ID;
  const register = async (command: ChildProcess) => {
    processes.push(command);
    await once(command, 'spawn');
    if (ledger && session && command.pid !== undefined) {
      const id = String(command.pid);
      const entry = execFileSync('cleanup-ledger', ['add', '--ledger', ledger, '--kind', 'process', '--id', id, '--session', session], { encoding: 'utf8' }).split(' ')[0];
      command.once('exit', () => {
        execFileSync('cleanup-ledger', ['mark', '--ledger', ledger, '--status', 'removed', '--entry', entry, '--id', id, '--source', ledger, '--reason', 'Process exited']);
      });
    }
    return command;
  };
  const cleanup = async () => {
    await Promise.all(processes.map(stop));
    if (issuer?.server.listening) {
      const closed = once(issuer.server, 'close');
      issuer.server.close();
      await closed;
    }
    if (!scratch) rmSync(dir, { recursive: true });
  };

  try {
    issuer = localIssuer(dir);
    const [adminPort, webPort, proxyPort, metricsPort] = await Promise.all([
      freePort(), freePort(), freePort(), freePort(),
    ]);
    const issuerUrl = issuer && `https://127.0.0.1:${await listen(issuer.server)}`;
    const admin = `http://127.0.0.1:${adminPort}`;
    const web = `http://127.0.0.1:${webPort}`;
    const db = path.join(dir, 'policy.sqlite');
    const config = path.join(dir, 'cc-lb.toml');
    writeFileSync(config, `[listener]
proxy_addr = "127.0.0.1:${proxyPort}"
admin_addr = "127.0.0.1:${adminPort}"
metrics_addr = "127.0.0.1:${metricsPort}"

[timeouts]
drain_secs = 1

[storage]
kind = "sqlite"
path = ${JSON.stringify(db)}

[runtime]
data_dir = ${JSON.stringify(dir)}

[[admin.auth.providers]]
id = "rbac-e2e-break-glass"
kind = "static_token"
token_env = "CC_LB_ADMIN_TOKEN"
${issuerUrl ? `
[[admin.auth.providers]]
id = "rbac-e2e-issuer"
kind = "cloudflare_access"
team_domain = "${issuerUrl}"
audiences = ["${AUDIENCE}"]
header = "${ACCESS_HEADER}"
` : ''}`);
    const adminLog = path.join(dir, 'admin.log');
    // Do not inherit configuration overrides from a developer's installation.
    const cleanEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('CC_LB_') && !name.startsWith('VITE_')));
    const adminProcess = await register(child(binary, ['serve', '--config', config], {
      ...cleanEnv,
      CC_LB_ADMIN_TOKEN: token,
      CC_LB_MASTER_KEY: randomBytes(32).toString('hex'),
      ...(issuer && { SSL_CERT_FILE: issuer.ca, NO_PROXY: '127.0.0.1' }),
    }, adminLog));
    const viteLog = path.join(dir, 'vite.log');
    const viteEntry = './node_modules/vite/bin/vite.js';
    const bundle = path.join(dir, 'ui-sdk-qa');
    const webEnv = { ...cleanEnv, CC_LB_ADMIN_URL: admin };
    execFileSync('bun', ['--bun', viteEntry, 'build', '--outDir', bundle], {
      cwd: webDir,
      env: { ...webEnv, VITE_UI_SDK_QA: '1' },
    });
    const vite = await register(child('bun', ['--bun', viteEntry, 'preview', '--outDir', bundle, '--host', '127.0.0.1', '--port', String(webPort), '--strictPort'], webEnv, viteLog));
    await Promise.all([
      waitFor(`${admin}/admin/v1/auth/session`, adminLog, adminProcess, emergency),
      waitFor(web, viteLog, vite),
    ]);

    function headers(subject: string, identity: { email: string } | { common_name: string }) {
      if (!issuer) throw new Error('Local HTTPS issuer is not available');
      const json = (value: unknown) => Buffer.from(JSON.stringify(value)).toString('base64url');
      const payload = { sub: subject, iss: issuerUrl, aud: AUDIENCE, exp: Math.floor(Date.now() / 1000) + 300, ...identity };
      const message = `${json({ alg: 'RS256', kid: KEY_ID })}.${json(payload)}`;
      return { [ACCESS_HEADER]: `${message}.${sign('RSA-SHA256', Buffer.from(message), issuer.privateKey).toString('base64url')}` };
    }

    const state: RbacE2e = {
      admin,
      web,
      db,
      release,
      emergency,
      people: issuer ? {
        manager: headers('manager', { email: 'manager@example.test' }),
        viewer: headers('viewer', { email: 'viewer@example.test' }),
        reader: headers('role-reader', { email: 'reader@example.test' }),
        agent: headers('', { common_name: 'automation' }),
      } : null,
    };
    process.env.CCLB_RBAC_E2E_STATE = JSON.stringify(state);
    return cleanup;
  } catch (error) {
    await cleanup();
    throw error;
  }
}
