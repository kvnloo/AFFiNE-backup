import assert from 'node:assert/strict';
import { test } from 'node:test';

import { installPlaygroundPreviewBridge } from '../../../../../blocksuite/crates/playground/web/preview-workers.js';

function createFakeDom() {
  const children = [];
  const embedLayer = {
    style: {},
    append(el) {
      children.push(el);
    },
  };
  const revoked = [];
  let blobSeq = 0;

  const originalWindow = globalThis.window;
  const originalDocument = globalThis.document;
  const originalWorker = globalThis.Worker;
  const originalCreateObjectURL = URL.createObjectURL;
  const originalRevokeObjectURL = URL.revokeObjectURL;

  const workers = [];
  class FakeWorker {
    constructor(url) {
      this.url = url;
      this.listeners = new Map();
      this.posted = [];
      this.terminated = false;
      workers.push(this);
    }
    terminate() {
      this.terminated = true;
    }
    addEventListener(type, fn) {
      const list = this.listeners.get(type) || [];
      list.push(fn);
      this.listeners.set(type, list);
    }
    postMessage(msg) {
      this.posted.push(msg);
    }
    emit(type, event) {
      for (const fn of this.listeners.get(type) || []) {
        fn(event);
      }
    }
  }

  const windowListeners = new Map();
  globalThis.window = {
    location: { href: 'https://app.affine.test/playground/' },
    addEventListener(type, fn) {
      const list = windowListeners.get(type) || [];
      list.push(fn);
      windowListeners.set(type, list);
    },
    removeEventListener(type, fn) {
      const list = windowListeners.get(type) || [];
      windowListeners.set(
        type,
        list.filter(item => item !== fn)
      );
    },
    emit(type, event) {
      for (const fn of windowListeners.get(type) || []) {
        fn(event);
      }
    },
    listenerCount(type) {
      return (windowListeners.get(type) || []).length;
    },
  };
  globalThis.document = {
    getElementById(id) {
      return id === 'embed-layer' ? embedLayer : null;
    },
    createElement(tag) {
      const attrs = new Map();
      const listeners = new Map();
      const el = {
        tagName: tag.toUpperCase(),
        style: {},
        src: '',
        setAttribute(k, v) {
          attrs.set(k, String(v));
        },
        getAttribute(k) {
          return attrs.get(k) ?? null;
        },
        addEventListener(type, fn) {
          const list = listeners.get(type) || [];
          list.push(fn);
          listeners.set(type, list);
        },
        emit(type, event) {
          for (const fn of listeners.get(type) || []) {
            fn(event);
          }
        },
        getBoundingClientRect() {
          const left = parseFloat(el.style.left) || 0;
          const top = parseFloat(el.style.top) || 0;
          const width = parseFloat(el.style.width) || 0;
          const height = parseFloat(el.style.height) || 0;
          return {
            left,
            top,
            width,
            height,
            right: left + width,
            bottom: top + height,
          };
        },
        remove() {
          const idx = children.indexOf(el);
          if (idx >= 0) children.splice(idx, 1);
        },
        click() {},
      };
      return el;
    },
  };
  globalThis.Worker = FakeWorker;
  URL.createObjectURL = () => `blob:test-${++blobSeq}`;
  URL.revokeObjectURL = url => {
    revoked.push(url);
  };

  return {
    children,
    embedLayer,
    revoked,
    workers,
    restore() {
      globalThis.window = originalWindow;
      globalThis.document = originalDocument;
      globalThis.Worker = originalWorker;
      URL.createObjectURL = originalCreateObjectURL;
      URL.revokeObjectURL = originalRevokeObjectURL;
    },
  };
}

void test('reconcileHtmlEmbeds mounts, updates html blob URLs, shields, and unmounts stale iframes without allow-same-origin', () => {
  const env = createFakeDom();
  try {
    installPlaygroundPreviewBridge({});
    const bridge = globalThis.window.__playgroundPreview;

    bridge.reconcileHtmlEmbeds(
      JSON.stringify([
        {
          id: 'ext-1',
          html: '<p>v1</p>',
          x: 20,
          y: 100,
          w: 300,
          h: 120,
          visible: true,
        },
      ])
    );
    assert.equal(env.children.length, 1);
    const iframe = env.children[0];
    assert.equal(iframe.getAttribute('sandbox'), 'allow-scripts');
    assert.equal(
      iframe.getAttribute('sandbox').includes('allow-same-origin'),
      false
    );
    const firstUrl = iframe.src;
    assert.equal(iframe.style.top, '100px');

    // Scroll + HTML content update revokes old blob URL and refreshes src + position.
    bridge.reconcileHtmlEmbeds([
      {
        id: 'ext-1',
        html: '<p>v2</p>',
        x: 20,
        y: 64,
        w: 300,
        h: 120,
        visible: true,
      },
    ]);
    assert.equal(env.children.length, 1);
    assert.notEqual(iframe.src, firstUrl);
    assert.ok(
      env.revoked.includes(firstUrl),
      'old blob URL must be revoked on HTML change'
    );
    assert.equal(iframe.style.top, '64px');

    // Re-installing the bridge cleans up previous global listeners (zero listener leak).
    assert.equal(globalThis.window.listenerCount('pointerdown'), 1);
    assert.equal(globalThis.window.listenerCount('wheel'), 1);
    installPlaygroundPreviewBridge({});
    assert.equal(globalThis.window.listenerCount('pointerdown'), 1);
    assert.equal(globalThis.window.listenerCount('wheel'), 1);
    const activeBridge = globalThis.window.__playgroundPreview;
    activeBridge.reconcileHtmlEmbeds([
      {
        id: 'ext-1',
        html: '<p>v2</p>',
        x: 20,
        y: 64,
        w: 300,
        h: 120,
        visible: true,
      },
    ]);
    const liveIframe = env.children[0];
    assert.equal(liveIframe.style.pointerEvents, 'none');

    // Click inside iframe activates pointerEvents; wheel or pointerleave deactivates for smooth scrolling.
    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 100 });
    assert.equal(liveIframe.style.pointerEvents, 'auto');
    globalThis.window.emit('wheel', {});
    assert.equal(liveIframe.style.pointerEvents, 'none');
    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 100 });
    assert.equal(liveIframe.style.pointerEvents, 'auto');
    liveIframe.emit('pointerleave', {});
    assert.equal(liveIframe.style.pointerEvents, 'none');

    // Cross-origin blob iframe wheel postMessage deactivates iframe capture immediately.
    liveIframe.contentWindow = {};
    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 100 });
    assert.equal(liveIframe.style.pointerEvents, 'auto');
    globalThis.window.emit('message', {
      source: liveIframe.contentWindow,
      data: {
        type: '__affine_embed_wheel',
        dx: 0,
        dy: 120,
        dm: 0,
        cx: 10,
        cy: 10,
      },
    });
    assert.equal(liveIframe.style.pointerEvents, 'none');

    // Shield hides layer and disables iframe pointer events even after activation.
    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 100 });
    assert.equal(liveIframe.style.pointerEvents, 'auto');
    activeBridge.shieldEmbeds(true);
    assert.equal(env.embedLayer.style.visibility, 'hidden');
    assert.equal(liveIframe.style.pointerEvents, 'none');

    // Switching mode / deleting block reconciles to [] and unmounts + revokes blob URL.
    const secondUrl = liveIframe.src;
    activeBridge.reconcileHtmlEmbeds([]);
    assert.equal(env.children.length, 0);
    assert.ok(
      env.revoked.includes(secondUrl),
      'blob URL must be revoked on unmount'
    );
  } finally {
    env.restore();
  }
});

void test('mermaid and typst worker errors fail pending requests instead of stalling in Pending', () => {
  const env = createFakeDom();
  try {
    const errors = [];
    installPlaygroundPreviewBridge({
      deliver_code_preview_error(kind, source, dark, dpr, msg) {
        errors.push({ kind, source, dark, dpr, msg });
      },
    });
    const bridge = globalThis.window.__playgroundPreview;

    bridge.requestCodePreview('mermaid', 'graph TD; A-->B', false, 2);
    assert.equal(env.workers.length, 1);
    env.workers[0].emit('error', new Error('worker crashed'));
    assert.equal(
      env.workers[0].terminated,
      true,
      'crashed mermaid worker must be terminated'
    );
    assert.equal(errors.length, 1);
    assert.equal(errors[0].kind, 'mermaid');

    // Subsequent request after crash must spawn a fresh worker instance (self-healing).
    bridge.requestCodePreview('mermaid', 'graph LR; X-->Y', false, 2);
    assert.equal(
      env.workers.length,
      2,
      'must spawn a fresh mermaid worker after error'
    );
    assert.equal(env.workers[1].terminated, false);
    assert.equal(env.workers[1].posted.length, 1);

    bridge.registerFont(new Uint8Array([0, 1, 0, 0]));
    bridge.requestCodePreview('typst', '= Hello', true, 2);
    assert.equal(env.workers.length, 3);
    assert.equal(
      env.workers[2].posted[0].op,
      'register_font',
      'typst worker must receive registered web fonts before its first compile'
    );
    assert.ok(
      env.workers[2].posted[1].source.includes(
        '#show math.equation: set text(font: "New Computer Modern Math")'
      ) && env.workers[2].posted[1].source.endsWith('= Hello')
    );
    env.workers[2].emit('messageerror', {});
    assert.equal(
      env.workers[2].terminated,
      true,
      'crashed typst worker must be terminated'
    );
    assert.equal(errors.length, 2);
    assert.equal(errors[1].kind, 'typst');

    bridge.requestCodePreview('typst', '= Retry', true, 2);
    assert.equal(
      env.workers.length,
      4,
      'must spawn a fresh typst worker after messageerror'
    );
    assert.equal(env.workers[3].posted.length, 2);
    assert.equal(env.workers[3].posted[0].op, 'register_font');
    assert.ok(env.workers[3].posted[1].source.endsWith('= Retry'));
  } finally {
    env.restore();
  }
});

void test('pickImages and pickAttachments bind requestId, finish on change/cancel, reject oversized files before arrayBuffer, and keep deliverPdfAttachment independent', async () => {
  const env = createFakeDom();
  const createdInputs = [];
  globalThis.document.body = {
    append(el) {
      createdInputs.push(el);
    },
  };
  try {
    const events = [];
    installPlaygroundPreviewBridge({
      deliver_picked_image_for(reqId, bytes) {
        events.push({ op: 'img', reqId, len: bytes.byteLength });
      },
      deliver_picked_attachment_for(reqId, bytes, name, mime) {
        events.push({ op: 'att', reqId, len: bytes.byteLength, name, mime });
      },
      report_oversized_picked_media(reqId, isAttachment) {
        events.push({ op: 'oversize', reqId, isAttachment });
      },
      finish_picked_media(reqId) {
        events.push({ op: 'finish', reqId });
      },
      deliver_picked_pdf(bytes, name) {
        events.push({ op: 'pdf', len: bytes.byteLength, name });
      },
    });
    const bridge = globalThis.window.__playgroundPreview;

    // 1. Interleaved pickImages(101) and pickImages(102): change on 101 finishes 101 in `finally`,
    //    oversized file skips `arrayBuffer()`, and cancel on 102 finishes 102 independently.
    bridge.pickImages(101);
    bridge.pickImages(102);
    assert.equal(createdInputs.length, 2);
    let oversizedRead = false;
    createdInputs[0].files = [
      {
        size: 33 * 1024 * 1024,
        async arrayBuffer() {
          oversizedRead = true;
          return new ArrayBuffer(8);
        },
      },
      {
        size: 4,
        async arrayBuffer() {
          return new Uint8Array([1, 2, 3, 4]).buffer;
        },
      },
    ];
    createdInputs[0].emit('change', {});
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.equal(
      oversizedRead,
      false,
      'oversized file must not allocate arrayBuffer'
    );
    createdInputs[1].emit('cancel', {});

    // 2. pickAttachments(201) delivers in order and calls finish_picked_media(201),
    //    after which deliverPdfAttachment still works on Page B without stale target state.
    bridge.pickAttachments(201);
    createdInputs[2].files = [
      {
        name: 'a.txt',
        type: 'text/plain',
        size: 3,
        async arrayBuffer() {
          return new Uint8Array([65, 66, 67]).buffer;
        },
      },
      {
        name: 'b.txt',
        type: 'text/plain',
        size: 2,
        async arrayBuffer() {
          return new Uint8Array([68, 69]).buffer;
        },
      },
    ];
    createdInputs[2].emit('change', {});
    await new Promise(resolve => setTimeout(resolve, 0));
    bridge.deliverPdfAttachment(
      new Uint8Array([37, 80, 68, 70, 45]),
      'report.pdf'
    );

    assert.deepEqual(events, [
      { op: 'oversize', reqId: 101, isAttachment: false },
      { op: 'img', reqId: 101, len: 4 },
      { op: 'finish', reqId: 101 },
      { op: 'finish', reqId: 102 },
      { op: 'att', reqId: 201, len: 3, name: 'a.txt', mime: 'text/plain' },
      { op: 'att', reqId: 201, len: 2, name: 'b.txt', mime: 'text/plain' },
      { op: 'finish', reqId: 201 },
      { op: 'pdf', len: 5, name: 'report.pdf' },
    ]);
  } finally {
    env.restore();
  }
});

void test('mermaid SVG with width="100%" + viewBox rasterizes at intrinsic viewBox/max-width size instead of 300x150 browser fallback', async () => {
  const env = createFakeDom();
  const originalBlob = globalThis.Blob;
  const originalImage = globalThis.Image;
  const createdBlobs = [];
  const createdCanvases = [];
  globalThis.Blob = class FakeBlob {
    constructor(parts, opts) {
      this.text = parts.join('');
      this.type = opts?.type || '';
      createdBlobs.push(this);
    }
  };
  globalThis.Image = class FakeImage {
    constructor() {
      // Simulate Chromium's 300x150 default when `<svg width="100%">` lacks explicit px dimensions.
      this.naturalWidth = 300;
      this.naturalHeight = 150;
      this.onload = null;
      this.onerror = null;
    }
    set src(_url) {
      const latestSvg = createdBlobs.at(-1)?.text || '';
      const wMatch = /\bwidth="([0-9.]+)"/.exec(latestSvg);
      const hMatch = /\bheight="([0-9.]+)"/.exec(latestSvg);
      if (wMatch && hMatch) {
        this.naturalWidth = Number(wMatch[1]);
        this.naturalHeight = Number(hMatch[1]);
      }
      queueMicrotask(() => this.onload?.());
    }
  };
  const origCreateElement = globalThis.document.createElement;
  globalThis.document.createElement = tag => {
    if (tag === 'canvas') {
      const canvas = {
        width: 0,
        height: 0,
        scales: [],
        draws: [],
        getContext() {
          return {
            scale(sx, sy) {
              canvas.scales.push([sx, sy]);
            },
            drawImage(_img, x, y, w, h) {
              canvas.draws.push([x, y, w, h]);
            },
            getImageData(_x, _y, w, h) {
              return { data: new Uint8ClampedArray(w * h * 4) };
            },
          };
        },
      };
      createdCanvases.push(canvas);
      return canvas;
    }
    return origCreateElement(tag);
  };
  try {
    const delivered = [];
    installPlaygroundPreviewBridge({
      deliver_code_preview(kind, source, dark, dpr, wPt, hPt, wPx, hPx, rgba) {
        delivered.push({
          kind,
          source,
          dark,
          dpr,
          wPt,
          hPt,
          wPx,
          hPx,
          bytes: rgba.byteLength,
        });
      },
    });
    const bridge = globalThis.window.__playgroundPreview;
    bridge.requestCodePreview('mermaid', 'flowchart LR; A-->B-->C', false, 2);
    assert.equal(env.workers.length, 1);
    const reqId = env.workers[0].posted[0].id;
    env.workers[0].emit('message', {
      data: {
        id: reqId,
        ok: true,
        result: {
          svg: '<svg id="mermaid-1" xmlns="http://www.w3.org/2000/svg" width="100%" style="max-width: 840px;" viewBox="0 0 840 310"><g></g></svg>',
        },
      },
    });
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(delivered.length, 1);
    assert.equal(delivered[0].wPt, 840);
    assert.equal(delivered[0].hPt, 310);
    assert.equal(delivered[0].wPx, 1680);
    assert.equal(delivered[0].hPx, 620);
    assert.equal(createdCanvases[0].width, 1680);
    assert.equal(createdCanvases[0].height, 620);
    assert.match(createdBlobs.at(-1).text, /^<svg width="840" height="310" /);
  } finally {
    globalThis.Blob = originalBlob;
    globalThis.Image = originalImage;
    env.restore();
  }
});

void test('registerFont forwards font bytes to mermaidWorker and re-syncs after restart', () => {
  const env = createFakeDom();
  try {
    installPlaygroundPreviewBridge({});
    const bridge = globalThis.window.__playgroundPreview;
    const fontA = new Uint8Array([1, 2, 3, 4]);
    const fontB = new Uint8Array([5, 6, 7, 8]);
    bridge.registerFont(fontA);
    assert.equal(env.workers.length, 0);

    bridge.requestCodePreview('mermaid', 'flowchart LR; A-->B', false, 1);
    assert.equal(env.workers.length, 1);
    assert.equal(env.workers[0].posted[0].op, 'register_font');
    assert.deepEqual(Array.from(env.workers[0].posted[0].fontBytes), [1, 2, 3, 4]);
    assert.equal(env.workers[0].posted[1].source, 'flowchart LR; A-->B');

    bridge.registerFont(fontB);
    assert.equal(env.workers[0].posted[2].op, 'register_font');
    assert.deepEqual(Array.from(env.workers[0].posted[2].fontBytes), [5, 6, 7, 8]);

    env.workers[0].emit('error', new Error('crash'));
    bridge.requestCodePreview('mermaid', 'flowchart LR; C-->D', false, 1);
    assert.equal(env.workers.length, 2);
    assert.equal(env.workers[1].posted[0].op, 'register_font');
    assert.equal(env.workers[1].posted[1].op, 'register_font');
    assert.equal(env.workers[1].posted[2].source, 'flowchart LR; C-->D');
  } finally {
    env.restore();
  }
});
