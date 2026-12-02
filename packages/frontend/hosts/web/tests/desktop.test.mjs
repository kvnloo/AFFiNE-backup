import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

import {
  DESKTOP_START_LOCK,
  flushDesktopOnHide,
  openDesktopStore,
  startDesktop,
} from '../desktop/start.js';
import { createBroadcastBus, createMemoryIdbFactory } from './memory-idb.mjs';

globalThis.BroadcastChannel = createBroadcastBus();

void test('both desktop URLs load the desktop host and Wasm module from the same paths', async () => {
  const html = await readFile(
    new URL('../desktop/index.html', import.meta.url),
    'utf8'
  );
  const imports = [...html.matchAll(/(?:from |import\()'([^']+)'/g)].map(
    match => match[1]
  );
  for (const path of ['/desktop', '/desktop/']) {
    assert.deepEqual(
      imports.map(url => new URL(url, 'https://example.org' + path).pathname),
      ['/desktop/start.js', '/preview-workers.js', '/pkg/affine_desktop.js']
    );
  }
});

void test('the desktop registers fonts in order, then, under the start lock, opens its store, mounts the selected theme, panes, and document, and waits until the seeded workspaces are written', async t => {
  for (const [query, prefersDark, dark, split, workspace, doc] of [
    ['', false, false, false, undefined, undefined],
    ['', true, true, false, undefined, undefined],
    ['?theme=light&split=1', true, false, true, undefined, undefined],
    ['?theme=dark&split=true', false, true, true, undefined, undefined],
    [
      '?theme=system&split=false&workspace=ws-b&doc=doc-arch',
      true,
      true,
      false,
      'ws-b',
      'doc-arch',
    ],
  ]) {
    await t.test(query + ' system dark=' + prefersDark, async t => {
      const requests = [];
      const calls = [];
      const store = {
        docIds: () => [],
        get seeded() {
          calls.push('seeded');
          return Promise.resolve();
        },
      };
      const locks = {
        request: async (name, task) => {
          calls.push(['lock', name]);
          const result = await task();
          calls.push('unlock');
          return result;
        },
      };
      t.mock.method(Date, 'now', () => 42);
      t.mock.method(globalThis, 'fetch', async url => {
        requests.push(url);
        return new Response(Uint8Array.of(url.endsWith('latin') ? 1 : 2));
      });
      const wasm = {
        default: async () => calls.push('init'),
        register_web_desktop_font: bytes => calls.push(['font', ...bytes]),
        web_desktop_workspace_ids: () => ['ws-a', 'ws-b'],
        wasm_desktop_main: (...args) => calls.push(['mount', ...args]),
      };
      const preview = {
        registerFont: bytes => calls.push(['preview', ...bytes]),
      };
      const opened = await startDesktop(
        wasm,
        ['/latin', '/mono'],
        query,
        prefersDark,
        preview,
        async ids => {
          calls.push(['store', ...ids]);
          return store;
        },
        locks
      );
      assert.equal(opened, store);
      assert.deepEqual(requests, ['/latin', '/mono']);
      assert.deepEqual(calls, [
        'init',
        ['font', 1],
        ['preview', 1],
        ['font', 2],
        ['preview', 2],
        ['lock', DESKTOP_START_LOCK],
        ['store', 'ws-a', 'ws-b'],
        ['mount', dark, split, workspace, doc, store, 42],
        'seeded',
        'unlock',
      ]);
    });
  }
});

void test('an unavailable font stops desktop startup', async t => {
  t.mock.method(
    globalThis,
    'fetch',
    async () => new Response(null, { status: 404 })
  );
  await assert.rejects(
    startDesktop({ default() {} }, ['/missing'], '', false, {}),
    /Font \/missing returned HTTP 404/
  );
});

void test('the desktop writes queued changes when its page is hidden or unloaded', () => {
  const calls = [];
  const win = new EventTarget();
  win.document = new EventTarget();
  win.document.visibilityState = 'visible';
  flushDesktopOnHide(
    { flush_web_desktop: () => calls.push('wasm') },
    { flush: async () => calls.push('store') },
    win
  );
  win.document.dispatchEvent(new Event('visibilitychange'));
  assert.deepEqual(calls, []);
  win.document.visibilityState = 'hidden';
  win.document.dispatchEvent(new Event('visibilitychange'));
  win.dispatchEvent(new Event('pagehide'));
  win.dispatchEvent(new Event('beforeunload'));
  assert.deepEqual(calls, ['wasm', 'store', 'wasm', 'store', 'wasm', 'store']);
});

async function openTestStore(indexedDB) {
  return { store: await openDesktopStore(['ws'], { indexedDB }) };
}

async function storedFrames(indexedDB, docId) {
  const { store } = await openTestStore(indexedDB);
  return store.docFrames('ws', docId).map(bin => [...bin]);
}

void test('the desktop store applies the updates and deletions of a document in call order', async () => {
  for (const [name, steps, frames] of [
    [
      'update, flush, delete, update',
      ['put 10', 'flush', 'delete', 'put 20'],
      [[20]],
    ],
    ['update, update, delete', ['put 10', 'put 20', 'delete'], []],
    ['update, flush, delete', ['put 10', 'flush', 'delete'], []],
    [
      'delete, update',
      ['put 10', 'flush', 'delete', 'flush', 'put 30'],
      [[30]],
    ],
  ]) {
    const idb = createMemoryIdbFactory();
    const { store } = await openTestStore(idb);
    for (const step of steps) {
      const [op, byte] = step.split(' ');
      if (op === 'put') store.pushUpdate('ws', 'page', Uint8Array.of(+byte));
      else if (op === 'delete') store.deleteDoc('ws', 'page');
      else await store.flush();
    }
    await store.flush();
    assert.deepEqual(await storedFrames(idb, 'page'), frames, name);
  }
});

void test('a second flush resolves after the writes that an earlier flush started', async () => {
  const idb = createMemoryIdbFactory();
  const { store } = await openTestStore(idb);
  store.pushUpdate('ws', 'page', Uint8Array.of(1));
  let firstDone = false;
  const first = store.flush().then(() => {
    firstDone = true;
  });
  await store.flush();
  assert.equal(firstDone, true);
  assert.deepEqual(await storedFrames(idb, 'page'), [[1]]);
  await first;
});

void test('the desktop store flush resolves after a failed transaction is written again in call order', async t => {
  const errors = [];
  t.mock.method(console, 'error', (...args) => errors.push(args[0]));
  t.mock.method(Date, 'now', () => 1_000);
  const diskFull = async (idb, store) => {
    store.pushUpdate('ws', 'page', Uint8Array.of(2));
    idb.failNextWriteTransaction(new Error('disk full'));
  };
  for (const [name, fail, later, page] of [
    ['the transaction failed', diskFull, [], [[2]]],
    ['the transaction failed before a deletion', diskFull, ['delete'], []],
    [
      'the transaction failed before a deletion and an update',
      diskFull,
      ['delete', 'put 3'],
      [[3]],
    ],
  ]) {
    errors.length = 0;
    const idb = createMemoryIdbFactory();
    const { store } = await openTestStore(idb);
    await fail(idb, store);
    const failed = store.flush();
    store.pushUpdate('ws', 'other', Uint8Array.of(7));
    for (const step of later) {
      if (step === 'delete') store.deleteDoc('ws', 'page');
      else store.pushUpdate('ws', 'page', Uint8Array.of(+step.split(' ')[1]));
    }
    await store.flush();
    await failed;
    assert.deepEqual((await storedFrames(idb, 'page')).sort(), page, name);
    assert.deepEqual(await storedFrames(idb, 'other'), [[7]], name);
    assert.equal(errors.length, 1, name);
  }
});

void test('the desktop store is seeded once a write to each workspace that it held no document of commits', async () => {
  const idb = createMemoryIdbFactory();
  const state = async store => {
    let done = false;
    void store.seeded.then(() => {
      done = true;
    });
    await new Promise(resolve => setImmediate(resolve));
    return done;
  };
  const empty = await openDesktopStore(['ws', 'other'], { indexedDB: idb });
  assert.equal(await state(empty), false, 'nothing written');
  empty.pushUpdate('ws', 'page', Uint8Array.of(1));
  await empty.flush();
  assert.equal(await state(empty), false, 'one of two workspaces written');
  empty.pushUpdate('other', 'page', Uint8Array.of(2));
  await empty.flush();
  assert.equal(await state(empty), true, 'both workspaces written');

  const stored = await openDesktopStore(['ws', 'other'], { indexedDB: idb });
  assert.equal(await state(stored), true, 'the store holds both workspaces');

  const failed = await openDesktopStore(['new'], { indexedDB: idb });
  failed.reportError('the stored documents do not decode');
  assert.equal(await state(failed), true, 'the desktop runs in memory only');
});
