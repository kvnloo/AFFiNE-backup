import { createIdbWorkspaceStorage } from '../src/idb-storage.js';

const defaultFonts = [
  'Inter-VariableFont_slnt,wght.ttf',
  'IBMPlexMono-Regular.ttf',
  'IBMPlexMono-Bold.ttf',
  'IBMPlexMono-Italic.ttf',
  'IBMPlexMono-BoldItalic.ttf',
  'NotoSansArabic-Regular.ttf',
  'NotoSansHebrew-Regular.ttf',
].map(name => '/assets/fonts/' + name);

async function fetchFont(url) {
  const response = await fetch(url);
  if (!response.ok)
    throw new Error(`Font ${url} returned HTTP ${response.status}`);
  return new Uint8Array(await response.arrayBuffer());
}

/**
 * Opens the IndexedDB document store of each desktop workspace and reads every
 * stored update frame. Returns `null` when the browser gives no IndexedDB, so
 * the desktop runs in memory only.
 *
 * The updates and deletions of each workspace go to IndexedDB in call order.
 * The changes queued in one task go in one transaction per workspace that
 * issues every request at once (`writeDocOpsNow`), so a `flush()` from a
 * `pagehide` handler completes while the page unloads. The storage writes a
 * failed transaction again.
 *
 * @param {string[]} workspaceIds
 * @param {{ indexedDB?: IDBFactory, location?: Location, history?: History }} [env]
 */
export async function openDesktopStore(workspaceIds, env = globalThis) {
  const indexedDB = env.indexedDB;
  if (!indexedDB || typeof indexedDB.open !== 'function') return null;
  /** @type {Map<string, ReturnType<typeof createIdbWorkspaceStorage>>} */
  const storages = new Map();
  /** @type {Map<string, Map<string, Uint8Array[]>>} */
  const frames = new Map();
  try {
    for (const id of workspaceIds) {
      const storage = createIdbWorkspaceStorage({
        flavour: 'local',
        type: 'workspace',
        id,
        indexedDB,
      });
      storages.set(id, storage);
      await storage.open();
      const docs = new Map();
      for (const docId of Object.keys(await storage.getDocTimestamps())) {
        const raw = await storage.getDocRaw(docId);
        if (!raw) continue;
        docs.set(docId, [
          ...(raw.snapshot ? [raw.snapshot] : []),
          ...raw.updates,
        ]);
      }
      frames.set(id, docs);
    }
  } catch (error) {
    console.error('AFFiNE Desktop keeps this session in memory only', error);
    for (const storage of storages.values()) storage.close();
    return null;
  }

  /** @typedef {{ docId: string, bin: Uint8Array } | { docId: string, delete: true }} DocOp */
  /** Changes of each workspace that no transaction carries yet, in call order. */
  /** @type {Map<string, DocOp[]>} */
  let queued = new Map();
  /** @type {Set<Promise<void>>} */
  const inFlight = new Set();
  /** Workspaces that the store held no document of and that no write committed to yet. */
  const unseeded = new Set(workspaceIds.filter(id => !frames.get(id)?.size));
  /** @type {() => void} */
  let markSeeded = () => {};
  /** @type {Promise<void>} */
  const seeded = unseeded.size
    ? new Promise(resolve => {
        markSeeded = resolve;
      })
    : Promise.resolve();

  const writeFailed = error => {
    console.error('AFFiNE Desktop could not save a change', error);
    markSeeded();
  };

  const enqueue = (workspaceId, op) => {
    if (!queued.size) queueMicrotask(flush);
    const ops = queued.get(workspaceId) ?? [];
    ops.push(op);
    queued.set(workspaceId, ops);
  };

  const flush = () => {
    const writes = queued;
    queued = new Map();
    for (const [id, ops] of writes) {
      try {
        const written = storages
          .get(id)
          .writeDocOpsNow(ops)
          .finally(() => inFlight.delete(written));
        inFlight.add(written);
        void written.then(() => {
          if (unseeded.delete(id) && !unseeded.size) markSeeded();
        }, writeFailed);
      } catch (error) {
        writeFailed(error);
      }
    }
    const flushed = Promise.all(inFlight).then(() => {});
    void flushed.catch(() => {});
    return flushed;
  };

  return {
    docIds: workspaceId => [...(frames.get(workspaceId)?.keys() ?? [])],
    docFrames: (workspaceId, docId) =>
      frames.get(workspaceId)?.get(docId) ?? [],
    pushUpdate(workspaceId, docId, bin) {
      enqueue(workspaceId, { docId, bin });
    },
    deleteDoc(workspaceId, docId) {
      enqueue(workspaceId, { docId, delete: true });
    },
    setRoute(workspaceId, docId) {
      if (!env.location || !env.history) return;
      const url = new URL(env.location.href);
      url.searchParams.set('workspace', workspaceId);
      if (docId) url.searchParams.set('doc', docId);
      else url.searchParams.delete('doc');
      env.history.replaceState(env.history.state, '', url);
    },
    reportError(message) {
      console.error(
        'AFFiNE Desktop could not open the stored workspaces',
        message
      );
      markSeeded();
    },
    /**
     * Resolves when a write to each workspace that the store held no
     * document of has committed, or when the desktop runs in memory only.
     */
    seeded,
    /** Starts every queued write now. Resolves after every started write commits. */
    flush,
  };
}

export async function startDesktop(
  wasm,
  fontUrls = defaultFonts,
  search,
  prefersDark,
  preview,
  openStore = openDesktopStore,
  locks = globalThis.navigator?.locks
) {
  const [, fonts] = await Promise.all([
    wasm.default(),
    Promise.all(fontUrls.map(fetchFont)),
  ]);
  for (const bytes of fonts) {
    wasm.register_web_desktop_font(bytes);
    preview.registerFont(bytes);
  }
  const params = new URLSearchParams(search);
  const theme = params.get('theme');
  const dark = theme === 'dark' || (theme !== 'light' && prefersDark);
  const split = params.get('split');
  // Tabs of one origin read the stores and seed the empty workspaces one at a
  // time: a tab holds the lock until its seeded workspaces are written, so a
  // tab that opens meanwhile reads the seeded content. Without
  // `navigator.locks`, two seeds merge to the content of one seed.
  const mount = async () => {
    const store = await openStore(wasm.web_desktop_workspace_ids());
    wasm.wasm_desktop_main(
      dark,
      split === 'true' || split === '1',
      params.get('workspace') || undefined,
      params.get('doc') || undefined,
      store ?? undefined,
      Date.now()
    );
    await store?.seeded;
    return store;
  };
  return typeof locks?.request === 'function'
    ? locks.request(DESKTOP_START_LOCK, mount)
    : mount();
}

/** Name of the Web Locks API lock that desktop startup holds. */
export const DESKTOP_START_LOCK = 'affine-desktop:start';

/**
 * Writes every queued change of the desktop to IndexedDB before the page is
 * hidden or unloaded.
 *
 * @param {{ flush_web_desktop: () => void }} wasm
 * @param {{ flush: () => Promise<void> } | null} store
 * @param {Window} win
 */
export function flushDesktopOnHide(wasm, store, win) {
  if (!store) return;
  const flush = () => {
    wasm.flush_web_desktop();
    void store.flush();
  };
  win.addEventListener('pagehide', flush);
  win.addEventListener('beforeunload', flush);
  win.document.addEventListener('visibilitychange', () => {
    if (win.document.visibilityState === 'hidden') flush();
  });
}
