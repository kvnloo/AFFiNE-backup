// @ts-check

/**
 * Tests for the fixtures of `scripts/verify-desktop-persistence.mjs` that order the browser
 * steps: the store read barrier of two first opens, the cloud server answers and request
 * checks, the load of a public share page, and the document socket that holds a cloud root.
 */

import assert from 'node:assert/strict';
import test from 'node:test';

import {
  assertCloudRequests,
  cloudFixtureAnswer,
  createStoreReads,
  installCloudRestoreSocket,
  watchMainFrameLoad,
} from '../scripts/verify-desktop-persistence.mjs';

test('the store read barrier releases only after tabs a and b each read an empty store', () => {
  for (const { barrier, reads, released } of [
    // One tab that reads twice does not release the barrier.
    { barrier: true, reads: ['a:1', 'a:1'], released: [] },
    { barrier: true, reads: ['a:1', 'a:1', 'b:1'], released: [0, 1, 2] },
    { barrier: true, reads: ['b:1', 'a:1'], released: [0, 1] },
    // Other tabs and reads of a seeded store get their answer at once.
    { barrier: true, reads: ['third:1', 'a:0', 'a:1'], released: [0, 1] },
    { barrier: false, reads: ['a:1', 'b:0'], released: [0, 1] },
  ]) {
    const store = createStoreReads(barrier);
    /** @type {number[]} */
    const answered = [];
    reads.forEach((read, index) => {
      const [tab, empty] = read.split(':');
      store.arrive(tab, empty === '1', () => answered.push(index));
    });
    assert.deepEqual(answered.sort(), released, reads.join(' '));
    assert.deepEqual(
      store.log.map(({ tab, empty }) => `${tab}:${Number(empty)}`),
      reads
    );
    store.releaseAll();
    assert.equal(answered.length, reads.length, reads.join(' '));
  }
});

test('the cloud fixture answers each operation with its real HTTP status', () => {
  const state = {
    offline: false,
    expired: false,
    workspaces: ['ws'],
    account: { id: 'fixture-user' },
  };
  const request = {
    cookie: 'affine_session=desktop',
    origin: 'http://127.0.0.1:1',
  };
  for (const [patch, operation, status] of [
    [{}, 'serverConfig', 200],
    [{}, 'session', 200],
    [{}, 'listWorkspaces', 200],
    [{}, 'mystery', 400],
    [{}, 'invalid', 400],
    [{ expired: true }, 'serverConfig', 401],
    [{ offline: true }, 'session', 503],
  ]) {
    const answer = cloudFixtureAnswer(
      { ...state, ...patch },
      String(operation),
      request
    );
    assert.equal(
      answer.status,
      status,
      `${operation} ${JSON.stringify(patch)}`
    );
  }
  assert.deepEqual(cloudFixtureAnswer(state, 'serverConfig', request).body, {
    data: {
      serverConfig: {
        version: '0.27.5',
        baseUrl: 'http://127.0.0.1:1',
        name: 'Mock AFFiNE',
        features: [],
        type: 'Affine',
        initialized: true,
        credentialsRequirement: { password: { minLength: 8, maxLength: 32 } },
      },
    },
  });
  assert.deepEqual(
    cloudFixtureAnswer(state, 'session', { origin: request.origin }).body,
    { user: null }
  );
});

test('the cloud request check accepts server probes anywhere and refuses other requests', () => {
  const cookie = 'affine_session=desktop; affine_csrf_token=desktop-csrf';
  /** @param {string} spec */
  const requests = spec =>
    spec.split(' ').map(item => {
      const [operation, status = '200', csrf = 'desktop-csrf'] =
        item.split(':');
      return { operation, status: Number(status), cookie, csrf };
    });
  const startup = {
    ordered: ['session', 'accountProfile'],
    after: ['listWorkspaces', 'listNotifications'],
    status: 200,
    exact: true,
    credentials: true,
  };
  for (const [spec, expected, passes] of [
    ['session accountProfile listNotifications listWorkspaces', startup, true],
    [
      'serverConfig session accountProfile serverConfig listWorkspaces listNotifications',
      startup,
      true,
    ],
    [
      'session serverConfig:400 accountProfile listWorkspaces listNotifications',
      startup,
      false,
    ],
    [
      'session serverConfig:200:none accountProfile listWorkspaces listNotifications',
      startup,
      false,
    ],
    [
      'session accountProfile mystery listWorkspaces listNotifications',
      startup,
      false,
    ],
    ['accountProfile session listWorkspaces listNotifications', startup, false],
    [
      'session accountProfile listWorkspaces listWorkspaces listNotifications',
      startup,
      false,
    ],
    ['session listWorkspaces accountProfile listNotifications', startup, false],
    [
      'session:401 serverConfig:401 listNotifications:401',
      { ordered: ['session'], extra: ['listNotifications'], status: 401 },
      true,
    ],
    [
      'session:401 listWorkspaces:401',
      { ordered: ['session'], extra: ['listNotifications'], status: 401 },
      false,
    ],
  ]) {
    const check = () =>
      assertCloudRequests(
        requests(String(spec)),
        /** @type {Parameters<typeof assertCloudRequests>[1]} */ (expected)
      );
    if (passes) check();
    else assert.throws(check, assert.AssertionError, String(spec));
  }
});

test('the share page load waits for the load event of the loader that commits the share URL', () => {
  const url = 'http://127.0.0.1:1/workspace/public-fixture/atlas';
  const watch = watchMainFrameLoad({ frameId: 'main', previous: 'old', url });
  const navigated = (id, loaderId, frameUrl = url) => ({
    method: 'Page.frameNavigated',
    params: { frame: { id, loaderId, url: frameUrl } },
  });
  const load = (frameId, loaderId) => ({
    method: 'Page.lifecycleEvent',
    params: { frameId, loaderId, name: 'load' },
  });
  for (const [event, loaderId, loaded] of [
    [load('main', 'old'), null, false],
    [navigated('main', 'old'), null, false],
    [navigated('child', 'iframe'), null, false],
    [navigated('main', 'other', 'http://127.0.0.1:1/desktop/'), null, false],
    [load('main', 'new'), null, false],
    [navigated('main', 'new'), 'new', false],
    [load('child', 'new'), 'new', false],
    [
      {
        method: 'Page.lifecycleEvent',
        params: { frameId: 'main', loaderId: 'new', name: 'DOMContentLoaded' },
      },
      'new',
      false,
    ],
    [load('main', 'old'), 'new', false],
    [load('main', 'new'), 'new', true],
  ]) {
    watch.observe(/** @type {any} */ (event));
    assert.equal(watch.loaderId, loaderId, JSON.stringify(event));
    assert.equal(watch.loaded, loaded, JSON.stringify(event));
  }
});

test('the cloud restore socket answers a held root at once and sends it to open sockets on release', async () => {
  class FakeSocket {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
  }
  /** @type {any} */
  const win = { WebSocket: FakeSocket };
  const root = 'ws-root';
  const frames = { [root]: ['c25hcHNob3Q=', 'dXBkYXRl'], page: ['cGFnZQ=='] };
  installCloudRestoreSocket(win, root, frames);
  const open = async () => {
    const socket = new win.WebSocket('ws://127.0.0.1:1/socket.io/?EIO=4');
    /** @type {string[]} */
    const received = [];
    socket.addEventListener('message', event => received.push(event.data));
    // The socket opens in a microtask that its constructor queued.
    await Promise.resolve();
    socket.send('40');
    received.length = 0;
    return { socket, received };
  };
  const loadDoc = (ack, docId) =>
    `42${ack}${JSON.stringify(['space:load-doc', { spaceType: 'workspace', spaceId: root, docId }])}`;
  const ackOf = (ack, missing) =>
    `43${ack}${JSON.stringify([{ data: { missing, state: 'AA==', timestamp: 1 } }])}`;
  const broadcast = (docId, updates) =>
    `42${JSON.stringify(['space:broadcast-doc-updates', { spaceType: 'workspace', spaceId: root, docId, updates, timestamp: 2 }])}`;

  const old = await open();
  old.socket.send(loadDoc(1, root));
  assert.deepEqual(
    old.received,
    [ackOf(1, 'AAA=')],
    'a held root gets an empty answer'
  );
  old.socket.send(loadDoc(2, 'page'));
  assert.deepEqual(old.received.slice(1), [ackOf(2, 'cGFnZQ==')]);
  old.socket.close();

  const current = await open();
  current.socket.send(loadDoc(1, root));
  assert.deepEqual(current.received, [ackOf(1, 'AAA=')]);
  old.received.length = 0;
  current.received.length = 0;
  win.cloudRestoreSocket.releaseRoot();
  assert.deepEqual(old.received, [], 'a closed socket gets no broadcast');
  assert.deepEqual(current.received, [broadcast(root, frames[root])]);

  current.received.length = 0;
  current.socket.send(loadDoc(2, root));
  assert.deepEqual(current.received, [
    ackOf(2, 'c25hcHNob3Q='),
    broadcast(root, ['dXBkYXRl']),
  ]);
  assert.deepEqual(win.cloudRestoreSocket.loads, [root, 'page', root, root]);
  assert.deepEqual(
    win.cloudRestoreSocket.log
      .filter(entry => entry.event === 'load-doc')
      .map(({ generation, ack, held }) => [generation, ack, held]),
    [
      [1, 1, true],
      [1, 2, false],
      [2, 1, true],
      [2, 2, false],
    ]
  );
  assert.deepEqual(
    win.cloudRestoreSocket.log.find(entry => entry.event === 'release')
      .generations,
    [2]
  );
});
