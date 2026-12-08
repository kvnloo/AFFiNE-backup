import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  bootstrapOpenInApp,
  buildDesktopAppDeepLink,
  OPEN_LINK_MODE_KEY,
  readOpenLinkMode,
  writeOpenLinkMode,
} from '../desktop/start.js';

function createMemoryStorage(initial = {}) {
  const store = new Map(Object.entries(initial));
  return {
    getItem(key) {
      return store.has(key) ? store.get(key) : null;
    },
    setItem(key, value) {
      store.set(key, String(value));
    },
  };
}

function createFakeDocument() {
  /** @type {Map<string, any>} */
  const byId = new Map();
  const makeNode = tag => {
    const listeners = new Map();
    const attrs = new Map();
    const children = [];
    const node = {
      tagName: tag.toUpperCase(),
      id: '',
      type: '',
      checked: false,
      textContent: '',
      style: { cssText: '' },
      children,
      setAttribute(name, value) {
        attrs.set(name, value);
      },
      getAttribute(name) {
        return attrs.get(name) ?? null;
      },
      append(...nodes) {
        for (const child of nodes) {
          children.push(child);
          if (child.id) byId.set(child.id, child);
        }
      },
      remove() {
        if (node.id && byId.get(node.id) === node) byId.delete(node.id);
      },
      addEventListener(event, fn) {
        listeners.set(event, fn);
      },
      click() {
        listeners.get('click')?.();
      },
      findByAttr(name, value) {
        if (attrs.get(name) === value) return node;
        for (const child of children) {
          const found = child.findByAttr?.(name, value);
          if (found) return found;
        }
        return null;
      },
    };
    return node;
  };
  const body = makeNode('body');
  return {
    body,
    createElement: makeNode,
    getElementById: id => byId.get(id) ?? null,
  };
}

void test('readOpenLinkMode and writeOpenLinkMode use JSON-encoded global-state:open-link-mode', () => {
  assert.equal(OPEN_LINK_MODE_KEY, 'global-state:open-link-mode');
  const storage = createMemoryStorage();
  assert.equal(readOpenLinkMode(storage), 'always-ask');
  assert.equal(readOpenLinkMode(null), 'always-ask');

  for (const mode of ['always-ask', 'open-in-web', 'open-in-desktop-app']) {
    assert.equal(writeOpenLinkMode(storage, mode), true);
    assert.equal(storage.getItem(OPEN_LINK_MODE_KEY), JSON.stringify(mode));
    assert.equal(readOpenLinkMode(storage), mode);
  }

  assert.equal(
    writeOpenLinkMode(storage, /** @type {any} */ ('invalid')),
    false
  );
  assert.equal(readOpenLinkMode(storage), 'open-in-desktop-app');

  const corrupt = createMemoryStorage({ [OPEN_LINK_MODE_KEY]: '"bogus"' });
  assert.equal(readOpenLinkMode(corrupt), 'always-ask');
});

void test('buildDesktopAppDeepLink rewrites same-origin AFFiNE doc links and rejects external or bare URLs', () => {
  const origin = 'https://app.affine.pro';
  assert.equal(
    buildDesktopAppDeepLink('https://app.affine.pro/workspace/ws-1/doc-1#blk', {
      origin,
    }),
    'affine://app.affine.pro/workspace/ws-1/doc-1?new-tab=1#blk'
  );
  assert.equal(
    buildDesktopAppDeepLink(
      'https://app.affine.pro/desktop/?workspace=ws-1&doc=doc-1',
      { origin }
    ),
    'affine://app.affine.pro/desktop/?workspace=ws-1&doc=doc-1&new-tab=1'
  );
  assert.equal(
    buildDesktopAppDeepLink('https://self.example.com/share/ws-2/doc-2', {
      origin: 'https://self.example.com',
      selfHosted: true,
    }),
    'affine://self.example.com/share/ws-2/doc-2?new-tab=1&server=https%3A%2F%2Fself.example.com'
  );
  assert.equal(
    buildDesktopAppDeepLink('https://github.com/toeverything/AFFiNE', {
      origin,
    }),
    null
  );
  assert.equal(
    buildDesktopAppDeepLink('https://app.affine.pro/desktop/', { origin }),
    null
  );
});

void test('bootstrapOpenInApp handles all three modes, excludes local workspaces and bare /desktop/, and persists Remember choice', () => {
  const origin = 'https://app.affine.pro';
  const cloudUrl = 'https://app.affine.pro/workspace/cloud-ws/doc-9';

  // 1. Bare /desktop/ with no params does nothing.
  {
    const assigned = [];
    const doc = createFakeDocument();
    const res = bootstrapOpenInApp({
      location: {
        origin,
        href: 'https://app.affine.pro/desktop/',
        assign: href => assigned.push(href),
      },
      localStorage: createMemoryStorage({
        [OPEN_LINK_MODE_KEY]: JSON.stringify('open-in-desktop-app'),
      }),
      document: doc,
    });
    assert.equal(res.action, 'none');
    assert.deepEqual(assigned, []);
    assert.equal(doc.getElementById('affine-open-in-app-banner'), null);
  }

  // 2. Local workspaces (via registry or localWorkspaceIds) are excluded.
  {
    const assigned = [];
    const storage = createMemoryStorage({
      [OPEN_LINK_MODE_KEY]: JSON.stringify('open-in-desktop-app'),
      'affine.desktop.workspaceRegistry': JSON.stringify([
        { id: 'local-ws-1' },
      ]),
    });
    const res = bootstrapOpenInApp(
      {
        location: {
          origin,
          href: 'https://app.affine.pro/desktop/?workspace=local-ws-1&doc=doc-1',
          assign: href => assigned.push(href),
        },
        localStorage: storage,
        document: createFakeDocument(),
      },
      { localWorkspaceIds: ['showcase'] }
    );
    assert.equal(res.action, 'none');
    assert.equal(res.reason, 'local-workspace');
    assert.deepEqual(assigned, []);
  }

  // 3. open-in-web does nothing on cloud doc URL.
  {
    const assigned = [];
    const doc = createFakeDocument();
    const res = bootstrapOpenInApp({
      location: { origin, href: cloudUrl, assign: href => assigned.push(href) },
      localStorage: createMemoryStorage({
        [OPEN_LINK_MODE_KEY]: JSON.stringify('open-in-web'),
      }),
      document: doc,
    });
    assert.equal(res.action, 'web');
    assert.deepEqual(assigned, []);
    assert.equal(doc.getElementById('affine-open-in-app-banner'), null);
  }

  // 4. open-in-desktop-app redirects to affine:// and renders fallback banner.
  {
    const assigned = [];
    const doc = createFakeDocument();
    const res = bootstrapOpenInApp({
      location: { origin, href: cloudUrl, assign: href => assigned.push(href) },
      localStorage: createMemoryStorage({
        [OPEN_LINK_MODE_KEY]: JSON.stringify('open-in-desktop-app'),
      }),
      document: doc,
    });
    assert.equal(res.action, 'desktop-app');
    assert.deepEqual(assigned, [
      'affine://app.affine.pro/workspace/cloud-ws/doc-9?new-tab=1',
    ]);
    const banner = doc.getElementById('affine-open-in-app-banner');
    assert.ok(banner);
    banner.findByAttr('data-open-in-app', 'web').click();
    assert.equal(doc.getElementById('affine-open-in-app-banner'), null);
  }

  // 5. always-ask shows banner and writes back Remember choice to global-state:open-link-mode.
  {
    const assigned = [];
    const doc = createFakeDocument();
    const storage = createMemoryStorage();
    const res = bootstrapOpenInApp({
      location: { origin, href: cloudUrl, assign: href => assigned.push(href) },
      localStorage: storage,
      document: doc,
    });
    assert.equal(res.action, 'ask');
    assert.deepEqual(assigned, []);
    const banner = doc.getElementById('affine-open-in-app-banner');
    assert.ok(banner);
    const remember = banner.findByAttr('data-open-in-app', 'remember');
    remember.checked = true;
    banner.findByAttr('data-open-in-app', 'desktop').click();
    assert.equal(readOpenLinkMode(storage), 'open-in-desktop-app');
    assert.deepEqual(assigned, [
      'affine://app.affine.pro/workspace/cloud-ws/doc-9?new-tab=1',
    ]);
    assert.equal(doc.getElementById('affine-open-in-app-banner'), null);
  }

  // 6. always-ask + Remember + Continue in browser writes open-in-web.
  {
    const assigned = [];
    const doc = createFakeDocument();
    const storage = createMemoryStorage();
    bootstrapOpenInApp({
      location: { origin, href: cloudUrl, assign: href => assigned.push(href) },
      localStorage: storage,
      document: doc,
    });
    const banner = doc.getElementById('affine-open-in-app-banner');
    banner.findByAttr('data-open-in-app', 'remember').checked = true;
    banner.findByAttr('data-open-in-app', 'web').click();
    assert.equal(readOpenLinkMode(storage), 'open-in-web');
    assert.deepEqual(assigned, []);
    assert.equal(doc.getElementById('affine-open-in-app-banner'), null);
  }
});
