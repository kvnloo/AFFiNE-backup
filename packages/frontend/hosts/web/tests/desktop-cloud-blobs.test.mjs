import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createWebHttpTransport } from '../src/cloud-transport.js';
import { createIdbWorkspaceStorage } from '../src/idb-storage.js';
import { createBroadcastBus, createMemoryIdbFactory } from './memory-idb.mjs';

const PEER = 'https://app.affine.pro';

const open = indexedDB =>
  createIdbWorkspaceStorage({
    flavour: 'affine-cloud',
    type: 'workspace',
    id: 'ws-blobs',
    account: { origin: PEER, userId: 'alice' },
    indexedDB,
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 1000,
  });

const blob = (blobKey, bytes, blobSync) => ({
  blobKey,
  data: Uint8Array.from(bytes),
  mime: 'image/png',
  blobPeer: PEER,
  blobSync,
});

void test('a replica store keeps blob upload states across a restart', async t => {
  const indexedDB = createMemoryIdbFactory();
  const storage = open(indexedDB);
  t.after(() => storage.close());
  await storage.open();
  // (key, upload state of the write, receipt before the write)
  await storage.writeDocOpsNow([
    { blobPeer: PEER, blobReceipt: 'confirmed-early', uploadedAt: 900 },
    blob('mine', [1, 2], 'pending'),
    blob('theirs', [3], 'uploaded'),
    blob('confirmed-early', [4], 'pending'),
    blob('confirmed-later', [5], 'pending'),
    { blobPeer: PEER, blobReceipt: 'confirmed-later', uploadedAt: 950 },
  ]);
  storage.close();

  const restarted = open(indexedDB);
  t.after(() => restarted.close());
  await restarted.open();
  const pending = await restarted.listPendingBlobUploads(PEER);
  assert.deepEqual(
    pending.map(({ key, mime, data }) => [key, mime, [...data]]),
    [['mine', 'image/png', [1, 2]]]
  );
  const fetched = await restarted.getBlob('theirs');
  assert.deepEqual([...fetched.data], [3]);
  assert.equal(fetched.mime, 'image/png');
  assert.deepEqual(await restarted.listPendingBlobUploads('other-server'), []);
});

void test('cancel aborts a pending blob upload', async () => {
  const transport = createWebHttpTransport({
    origin: PEER,
    fetchImpl: (_url, { signal }) =>
      new Promise((_resolve, reject) => {
        signal.addEventListener('abort', () => reject(signal.reason), {
          once: true,
        });
      }),
  });
  const pending = transport.startRequest({ url: '/graphql', method: 'POST' });
  pending.cancel();
  await assert.rejects(pending.result, { name: 'AbortError' });
});

void test('listBlobSizes reflects persisted blobs without re-reading blobData', async t => {
  const indexedDB = createMemoryIdbFactory();
  const storage = open(indexedDB);
  t.after(() => storage.close());
  await storage.open();
  await storage.writeDocOpsNow([
    blob('k1', [1, 2, 3], 'uploaded'),
    blob('k2', [4, 5, 6, 7, 8], 'pending'),
  ]);
  const sizes = await storage.listBlobSizes();
  sizes.sort((a, b) => a[0].localeCompare(b[0]));
  assert.deepEqual(sizes, [
    ['k1', 3],
    ['k2', 5],
  ]);
});

void test('writePrefetchedBlobs quota failure never blocks mandatory docWrites FIFO', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const origin = 'https://app.affine.pro';
  const userId = 'alice';
  const id = 'ws-prefetch-quota';
  const indexedDB = createMemoryIdbFactory();
  const st = createIdbWorkspaceStorage({
    indexedDB,
    flavour: 'affine-cloud',
    type: 'workspace',
    id,
    account: { origin, userId },
  });
  const db = await st.open();
  const rawTx = db.transaction.bind(db);
  let low = true;
  let hooks;
  db.transaction = (stores, mode) => {
    if (mode === 'readwrite' && low && stores.includes('blobData')) {
      indexedDB.failNextWriteTransaction(
        new DOMException('no space for image', 'QuotaExceededError')
      );
    }
    return rawTx(stores, mode);
  };
  const wrapped = {
    open() {
      const r = { result: db };
      queueMicrotask(() => r.onsuccess?.({ target: r }));
      return r;
    },
  };
  const cloud = createDesktopCloud(
    { indexedDB: wrapped, crypto: globalThis.crypto, setTimeout },
    origin,
    null,
    async () => {},
    {
      openReplica: (_s, _id, _db, h) => {
        hooks = h;
      },
      closeReplica() {},
    }
  );
  const io = await cloud.openWorkspace(origin, userId, id, 'demo');
  t.after(() => {
    io.close();
    st.close();
  });

  const edit = docId => ({ docId, bin: Uint8Array.of(1, 2), local: true });
  io.persist([edit('before')], []);
  await hooks.flush();

  const res = await io.writePrefetchedBlobs([
    { key: 'image', mime: 'image/png', data: new Uint8Array(64) },
  ]);
  assert.deepEqual(res, { written: [], skipped: [], quotaExceeded: true });
  assert.equal(io.storageFailed(), false);
  assert.equal(io.pendingWrites(), 0);

  io.persist([edit('after')], []);
  await hooks.flush();
  const onDisk = await st.listDocIds();
  assert.ok(onDisk.includes('before'));
  assert.ok(onDisk.includes('after'));
  assert.equal(io.storageFailed(), false);
  assert.equal(io.pendingWrites(), 0);
  assert.deepEqual(await io.listBlobSizes(), []);
});

void test('writePrefetchedBlobs skips tombstoned blobs per-key without updating catalog', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const { createBroadcastBus } = await import('./memory-idb.mjs');
  const origin = 'https://app.affine.pro';
  const indexedDB = createMemoryIdbFactory();
  const bus = createBroadcastBus();
  const openIo = async () => {
    let hooks;
    const cloud = createDesktopCloud(
      {
        indexedDB,
        BroadcastChannel: bus,
        crypto: globalThis.crypto,
        setTimeout,
      },
      origin,
      null,
      async () => {},
      {
        openReplica: (_s, _id, _db, h) => {
          hooks = h;
        },
        closeReplica() {},
      }
    );
    const io = await cloud.openWorkspace(
      origin,
      'alice',
      'ws-tombstone',
      'demo'
    );
    return [io, hooks];
  };
  const [a] = await openIo();
  const [b, hb] = await openIo();
  t.after(() => {
    a.close();
    b.close();
  });

  b.persist(
    [
      {
        blobKey: 'gone',
        mime: 'image/png',
        data: Uint8Array.of(1, 2, 3),
        blobSync: 'uploaded',
      },
    ],
    []
  );
  await hb.flush();
  b.persist([{ blobKey: 'gone', removed: true }], []);
  await hb.flush();

  const revSelfBefore = a.blobCatalogRevision();
  const revPeerBefore = b.blobCatalogRevision();
  const uploadPeerBefore = b.blobUploadRevision();
  const res = await a.writePrefetchedBlobs([
    { key: 'gone', mime: 'image/png', data: Uint8Array.of(1, 2, 3) },
    { key: 'live', mime: 'image/png', data: Uint8Array.of(4, 5) },
  ]);
  assert.deepEqual(res, {
    written: ['live'],
    skipped: ['gone'],
    quotaExceeded: false,
  });
  assert.equal(a.blobCatalogRevision(), revSelfBefore);
  assert.notEqual(b.blobCatalogRevision(), revPeerBefore);
  assert.equal(b.blobUploadRevision(), uploadPeerBefore);
  assert.deepEqual(await b.listBlobSizes(), [['live', 2]]);
  assert.equal(await b.readBlob('gone'), null);
  assert.deepEqual(await b.pendingBlobUploads(), []);
});

void test('foreground blob write after deletion survives delayed delete broadcast', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const { createBroadcastBus } = await import('./memory-idb.mjs');
  const origin = 'https://app.affine.pro';
  for (const order of ['del-paused', 'del-delayed', 'del-dropped']) {
    const indexedDB = createMemoryIdbFactory();
    const Bus = createBroadcastBus();
    const ios = [];
    const wait = [];
    class Hold extends Bus {
      postMessage(data) {
        if (data.blobsDeleted?.length && order === 'del-delayed') {
          wait.push(() => super.postMessage(data));
          return;
        }
        if (data.blobsDeleted?.length && order.endsWith('dropped')) return;
        super.postMessage(data);
      }
    }
    const openIo = async () => {
      let hooks;
      const cloud = createDesktopCloud(
        {
          indexedDB,
          BroadcastChannel: Hold,
          crypto: globalThis.crypto,
          setTimeout,
        },
        origin,
        null,
        async () => {},
        {
          openReplica: (_a, _b, _c, h) => {
            hooks = h;
          },
          closeReplica() {},
        }
      );
      const io = await cloud.openWorkspace(origin, 'u', 'ws', 'shell');
      ios.push(io);
      return [
        io,
        async (...ops) => {
          io.persist(ops, []);
          await hooks.flush();
        },
        () => hooks.flush(),
      ];
    };
    t.after(() => {
      for (const io of ios) io.close();
    });
    const [a, write, flush] = await openIo();
    const [b, peer] = await openIo();
    const data = Uint8Array.of(3, 2, 1);
    const fg = {
      blobKey: 'x',
      data,
      mime: 'image/png',
      blobSync: 'uploaded',
    };
    const del = { blobKey: 'x', removed: true };
    await peer(fg);
    await peer(del);
    indexedDB.failNextWriteTransaction(
      new DOMException('quota', 'QuotaExceededError')
    );
    await write(fg, { docId: 'd', bin: Uint8Array.of(4, 5), local: true });
    assert.equal(a.storageFailed(), true);
    assert.equal(await b.readBlob('x'), null);
    for (const deliver of wait) deliver();
    await flush();
    assert.deepEqual(await b.readBlob('x'), data);
  }
});
