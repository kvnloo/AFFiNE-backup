import { spawnSync } from 'node:child_process';
import {
  mkdir,
  readdir,
  readFile,
  realpath,
  rm,
  writeFile,
} from 'node:fs/promises';
import { extname, join, sep } from 'node:path';

import { I18n } from '@affine/i18n';
import {
  app,
  dialog,
  type IpcMainInvokeEvent,
  MessageChannelMain,
  protocol,
  utilityProcess,
} from 'electron';

import { inspectFolder, installFolder } from './install';
import { identifier, path } from './manifest';

const root = () => join(app.getPath('userData'), 'plugins');
const installDir = (id: string) => join(root(), identifier.parse(id));
const bundled = new Set<string>();
const library = () => join(process.resourcesPath, 'bundled-plugins');
const sourceDir = (id: string) =>
  bundled.has(id) ? join(library(), identifier.parse(id)) : installDir(id);
const dataDir = (id: string) =>
  join(app.getPath('userData'), 'plugins-data', identifier.parse(id));
const disabled = (id: string) => join(dataDir(id), 'disabled');
const resources = () =>
  app.isPackaged ? process.resourcesPath : join(app.getAppPath(), 'dist');
const enabled = async (id: string) =>
  readFile(disabled(id)).then(
    () => false,
    () => true
  );
const mime: Record<string, string> = {
  '.js': 'text/javascript',
  '.mjs': 'text/javascript',
  '.json': 'application/json',
  '.css': 'text/css',
  '.wasm': 'application/wasm',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
};

export function registerPluginProtocol() {
  if (!safe()) {
    const file =
      process.platform === 'win32' ? 'plugin-shift.exe' : 'plugin-shift';
    const state = spawnSync(join(resources(), file), [], {
      windowsHide: true,
      encoding: 'utf8',
      timeout: 500,
      killSignal: 'SIGKILL',
    });
    shiftAtLaunch = state.status === 0 && state.stdout?.trim() === 'shift';
  }
  protocol.handle('affine-plugin', async request => {
    try {
      const url = new URL(request.url);
      const id = identifier.parse(url.hostname);
      if (
        request.method !== 'GET' ||
        url.port ||
        url.username ||
        url.password
      ) {
        return new Response(null, { status: 403 });
      }
      const from = request.headers.get('Origin') || request.referrer;
      if (from) {
        const origin = new URL(from);
        if (
          origin.protocol === 'affine-plugin:'
            ? origin.hostname !== id
            : !(
                origin.protocol === 'assets:' ||
                (!app.isPackaged && origin.hostname === 'localhost')
              )
        ) {
          return new Response(null, { status: 403 });
        }
      }
      const folder = sourceDir(id);
      const file = await realpath(
        join(folder, path.parse(decodeURIComponent(url.pathname.slice(1))))
      );
      if (!file.startsWith(folder + sep)) {
        throw new Error('Invalid asset');
      }
      return new Response(new Uint8Array(await readFile(file)), {
        headers: {
          'Content-Type': mime[extname(file)] ?? 'application/octet-stream',
          'Access-Control-Allow-Origin':
            request.headers.get('Origin') ?? 'assets://.',
          'X-Content-Type-Options': 'nosniff',
        },
      });
    } catch {
      return new Response(null, { status: 404 });
    }
  });
}

// A utility process isolates crashes. Installed native code still has OS user privileges.
async function spawn(id: string) {
  if (!(await enabled(id))) {
    throw new Error('Plugin disabled');
  }
  const manifest = await inspectFolder(sourceDir(id));
  if (
    !manifest.node ||
    !manifest.capabilities.includes('node') ||
    !manifest.platforms.includes('desktop')
  ) {
    throw new Error('Node access denied');
  }
  const cwd = dataDir(id);
  await mkdir(cwd, { recursive: true });
  const main = join(resources(), 'plugin-runner.js');
  const child = utilityProcess.fork(main, [], {
    cwd,
    serviceName: `Plugin: ${id}`,
    env: { PATH: process.env.PATH ?? '' },
  });
  const { port1, port2 } = new MessageChannelMain();
  const pending = new Map<
    number,
    {
      client: number;
      resolve: (v: unknown) => void;
      reject: (e: Error) => void;
    }
  >();
  let exited = false;
  type QueuedEvent = { name: string; args: unknown[] };
  const clients = new Map<
    number,
    { events: QueuedEvent[]; detach: () => void }
  >();
  const release = (client: number) => {
    const current = clients.get(client);
    if (!current) {
      return;
    }
    clients.delete(client);
    current.detach();
    for (const job of pending.values()) {
      if (job.client === client) {
        job.reject(new Error('Plugin client closed'));
      }
    }
    if (!clients.size) {
      // Remove the old worker before a new page can reconnect.
      if (workers.get(id) === owner) {
        workers.delete(id);
      }
      child.kill();
    } else {
      port1.postMessage({ client, close: true });
    }
  };
  const connect = (event: IpcMainInvokeEvent) => {
    const sender = event?.sender;
    const client = sender?.id ?? 0;
    if (!clients.has(client)) {
      if (sender?.isDestroyed()) {
        throw new Error('Plugin client closed');
      }
      const close = () => release(client);
      const navigation = (details: {
        isMainFrame: boolean;
        isSameDocument: boolean;
      }) => {
        if (details.isMainFrame && !details.isSameDocument) {
          close();
        }
      };
      sender?.once('destroyed', close);
      sender?.on('did-start-navigation', navigation);
      clients.set(client, {
        events: [],
        detach: () => {
          sender?.off('destroyed', close);
          sender?.off('did-start-navigation', navigation);
        },
      });
    }
    return client;
  };
  const owner = workers.get(id);
  let seq = 0;
  port1.on('message', ({ data: reply }) => {
    if (reply.name && Array.isArray(reply.args)) {
      for (const [id, { events }] of clients) {
        if (reply.client !== undefined && reply.client !== id) {
          continue;
        }
        if (events.length >= 512) {
          events.shift();
        }
        events.push({ name: reply.name, args: reply.args });
      }
      return;
    }
    const job = pending.get(reply.seq);
    if (!job) {
      return;
    }
    pending.delete(reply.seq);
    if (reply.error) {
      job.reject(new Error(reply.error));
    } else {
      job.resolve(reply.result);
    }
  });
  port1.start();
  child.postMessage(join(sourceDir(id), manifest.node), [port2]);
  child.once('exit', () => {
    exited = true;
    port1.close();
    for (const client of clients.values()) {
      client.detach();
    }
    clients.clear();
    for (const job of pending.values()) {
      job.reject(new Error('Utility process stopped'));
    }
    pending.clear();
    const current = workers.get(id);
    current
      ?.then(w => {
        if (w.child === child && workers.get(id) === current) {
          workers.delete(id);
        }
      })
      .catch(console.error);
  });
  return {
    child,
    events: (client: number) => clients.get(client)?.events.splice(0) ?? [],
    release,
    call(
      sender: IpcMainInvokeEvent,
      method: string,
      args: unknown[],
      event = false
    ) {
      if (exited) {
        throw new Error('Utility process stopped');
      }
      const client = connect(sender);
      const requestId = ++seq;
      let timeout: ReturnType<typeof setTimeout>;
      return new Promise<unknown>((resolve, reject) => {
        timeout = setTimeout(() => {
          reject(new Error('Utility process timed out'));
          child.kill();
        }, 150000);
        pending.set(requestId, { client, resolve, reject });
        port1.postMessage({ client, seq: requestId, method, args, event });
      }).finally(() => {
        clearTimeout(timeout);
        pending.delete(requestId);
      });
    },
  };
}
const workers = new Map<string, ReturnType<typeof spawn>>();

async function stop(id: string) {
  const proc = workers.get(id);
  workers.delete(id);
  (await proc)?.child.kill();
}
let shiftAtLaunch = false;
const safe = () => shiftAtLaunch || process.argv.includes('--disable-plugins');
export const pluginHandlers = {
  safeMode: async () => safe(),
  choose: async (_: IpcMainInvokeEvent, folder: boolean) => {
    const result = await dialog.showOpenDialog({
      title: folder
        ? I18n['com.affine.plugins.choose-folder']()
        : I18n['com.affine.plugins.choose-zip'](),
      properties: [folder ? 'openDirectory' : 'openFile'],
      filters: folder
        ? []
        : [{ name: I18n['com.affine.plugins.zip'](), extensions: ['zip'] }],
    });
    return result.canceled ? undefined : result.filePaths[0];
  },
  list: async () => {
    if (safe()) {
      return [];
    }
    await mkdir(root(), { recursive: true });
    const result = [];
    if (app.isPackaged) {
      const included = await readdir(library(), { withFileTypes: true }).catch(
        () => []
      );
      for (const entry of included) {
        if (entry.isDirectory() && identifier.safeParse(entry.name).success) {
          bundled.add(entry.name);
        }
      }
    }
    for (const id of new Set([...bundled, ...(await readdir(root()))])) {
      if (!identifier.safeParse(id).success) {
        continue;
      }
      try {
        const manifest = await inspectFolder(sourceDir(id));
        if (manifest.id === id) {
          result.push({
            id,
            manifest,
            enabled: await enabled(id),
            bundled: bundled.has(id),
          });
        }
      } catch (err) {
        console.warn(`Invalid plugin ${id}`, err);
      }
    }
    return result;
  },
  install: async (_: IpcMainInvokeEvent, source: string, hash?: string) =>
    installFolder(root(), source, hash, async manifest => {
      if (bundled.has(manifest.id)) {
        throw new Error(I18n['com.affine.plugins.included-update']());
      }
      const { response } = await dialog.showMessageBox({
        type: 'warning',
        message: I18n['com.affine.plugins.trust-install']({
          name: manifest.name,
          version: manifest.version,
          id: manifest.id,
        }),
        detail: [
          [manifest.tier, ...manifest.capabilities].join(' · '),
          I18n['com.affine.plugins.install-warning'](),
        ].join('\n'),
        buttons: [I18n.Cancel(), I18n['com.affine.plugins.install-confirm']()],
        cancelId: 0,
        defaultId: 0,
      });
      if (response !== 1) {
        return false;
      }
      await stop(manifest.id);
      return true;
    }),
  enable: async (_: IpcMainInvokeEvent, id: string, value: boolean) => {
    await mkdir(dataDir(id), { recursive: true });
    if (value) {
      await rm(disabled(id), { force: true });
    } else {
      await writeFile(disabled(id), '1');
      await stop(id);
    }
  },
  remove: async (_: IpcMainInvokeEvent, id: string) => {
    if (bundled.has(id)) {
      throw new Error(I18n['com.affine.plugins.included-remove']());
    }
    await stop(id);
    await rm(installDir(id), { recursive: true, force: true });
    await rm(dataDir(id), { recursive: true, force: true });
  },
  stop: async (e: IpcMainInvokeEvent, id: string) => {
    (await workers.get(id))?.release(e?.sender?.id ?? 0);
  },
  events: async (e: IpcMainInvokeEvent, id: string) =>
    (await workers.get(id))?.events(e?.sender?.id ?? 0) ?? [],
  call: async (
    e: IpcMainInvokeEvent,
    id: string,
    method: string,
    args: unknown[],
    event = false
  ) => {
    if (safe()) {
      throw new Error('Disabled by safe mode');
    }
    let proc = workers.get(id);
    if (!proc) {
      proc = spawn(id);
      workers.set(id, proc);
      proc.catch(() => {
        if (workers.get(id) === proc) {
          workers.delete(id);
        }
      });
    }
    return (await proc).call(e, method, args, event);
  },
};
