// Dedicated Web Worker & host file-picker bridge for `playground` Wasm RaTeX math,
// Hayro PDF previews, and image insertion.
export function installPlaygroundPreviewBridge(wasmExports, baseUrl = window.location.href) {
  let mathWorker = null;
  let pdfWorker = null;
  let mermaidWorker = null;
  let typstWorker = null;
  let nextId = 1;
  const pendingMath = new Map();
  const pendingPdf = new Map();
  const pendingCode = new Map();
  const cachedPdfBytes = new Map();
  const mountedHtmlEmbeds = new Map();
  const registeredFonts = [];
  let mermaidFontsSent = 0;
  let typstFontsSent = 0;
  let embedsShielded = false;
  let interactiveEmbedId = null;

  function syncMermaidFonts(worker) {
    while (mermaidFontsSent < registeredFonts.length) {
      const fontBytes = registeredFonts[mermaidFontsSent];
      mermaidFontsSent += 1;
      worker.postMessage({ id: nextId++, op: 'register_font', fontBytes });
    }
  }

  function syncTypstFonts(worker) {
    while (typstFontsSent < registeredFonts.length) {
      const fontBytes = registeredFonts[typstFontsSent];
      typstFontsSent += 1;
      worker.postMessage({ id: nextId++, op: 'register_font', fontBytes });
    }
  }

  function applyEmbedPointerEvents() {
    for (const [id, entry] of mountedHtmlEmbeds.entries()) {
      entry.iframe.style.pointerEvents =
        !embedsShielded && interactiveEmbedId === id ? 'auto' : 'none';
    }
  }

  function deactivateInteractiveEmbed() {
    if (interactiveEmbedId !== null) {
      interactiveEmbedId = null;
      applyEmbedPointerEvents();
    }
  }

  if (typeof globalThis.window?.__playgroundPreviewDispose === 'function') {
    globalThis.window.__playgroundPreviewDispose();
  }

  const onWindowPointerDown = event => {
    if (embedsShielded) {
      deactivateInteractiveEmbed();
      return;
    }
    let hitId = null;
    for (const [id, entry] of mountedHtmlEmbeds.entries()) {
      if (entry.iframe.style.display === 'none') continue;
      const r =
        typeof entry.iframe.getBoundingClientRect === 'function'
          ? entry.iframe.getBoundingClientRect()
          : {
              left: parseFloat(entry.iframe.style.left) || 0,
              top: parseFloat(entry.iframe.style.top) || 0,
              right:
                (parseFloat(entry.iframe.style.left) || 0) +
                (parseFloat(entry.iframe.style.width) || 0),
              bottom:
                (parseFloat(entry.iframe.style.top) || 0) +
                (parseFloat(entry.iframe.style.height) || 0),
            };
      if (
        event.clientX >= r.left &&
        event.clientX <= r.right &&
        event.clientY >= r.top &&
        event.clientY <= r.bottom
      ) {
        hitId = id;
        break;
      }
    }
    if (interactiveEmbedId !== hitId) {
      interactiveEmbedId = hitId;
      applyEmbedPointerEvents();
    }
  };
  const EMBED_WHEEL_BRIDGE =
    "<script>addEventListener('wheel',e=>{parent.postMessage({type:'__affine_embed_wheel',dx:e.deltaX,dy:e.deltaY,dm:e.deltaMode,cx:e.clientX,cy:e.clientY},'*')},{passive:true})</script>";
  const wrapEmbedBlobHtml = html => {
    const m = /^\s*<!doctype[^>]*>/i.exec(html);
    return m
      ? `${html.slice(0, m[0].length)}${EMBED_WHEEL_BRIDGE}${html.slice(m[0].length)}`
      : `${EMBED_WHEEL_BRIDGE}${html}`;
  };

  const onWindowWheel = () => deactivateInteractiveEmbed();
  const onWindowMessage = event => {
    const data = event?.data;
    if (!data || data.type !== '__affine_embed_wheel') return;
    let matchedIframe = null;
    for (const entry of mountedHtmlEmbeds.values()) {
      if (entry.iframe.contentWindow && entry.iframe.contentWindow === event.source) {
        matchedIframe = entry.iframe;
        break;
      }
    }
    if (!matchedIframe) return;
    deactivateInteractiveEmbed();
    const canvas = globalThis.document?.querySelector?.('canvas');
    if (canvas && typeof globalThis.WheelEvent === 'function') {
      const r =
        typeof matchedIframe.getBoundingClientRect === 'function'
          ? matchedIframe.getBoundingClientRect()
          : { left: 0, top: 0 };
      canvas.dispatchEvent(
        new globalThis.WheelEvent('wheel', {
          deltaX: Number(data.dx) || 0,
          deltaY: Number(data.dy) || 0,
          deltaMode: Number(data.dm) || 0,
          clientX: (Number(r.left) || 0) + (Number(data.cx) || 0),
          clientY: (Number(r.top) || 0) + (Number(data.cy) || 0),
          bubbles: true,
          cancelable: true,
        })
      );
    }
  };

  if (typeof globalThis.window?.addEventListener === 'function') {
    globalThis.window.addEventListener('pointerdown', onWindowPointerDown, {
      capture: true,
    });
    globalThis.window.addEventListener('wheel', onWindowWheel, {
      capture: true,
      passive: true,
    });
    globalThis.window.addEventListener('message', onWindowMessage);
  }
  if (globalThis.window) {
    globalThis.window.__playgroundPreviewDispose = () => {
      if (typeof globalThis.window?.removeEventListener === 'function') {
        globalThis.window.removeEventListener('pointerdown', onWindowPointerDown, {
          capture: true,
        });
        globalThis.window.removeEventListener('wheel', onWindowWheel, {
          capture: true,
        });
        globalThis.window.removeEventListener('message', onWindowMessage);
      }
      for (const entry of mountedHtmlEmbeds.values()) {
        entry.iframe.remove?.();
        URL.revokeObjectURL(entry.blobUrl);
      }
      mountedHtmlEmbeds.clear();
    };
  }

  function rememberPdfBytes(pdfKey, bytes) {
    if (cachedPdfBytes.has(pdfKey)) {
      return cachedPdfBytes.get(pdfKey);
    }
    if (cachedPdfBytes.size >= 16) {
      const oldestKey = cachedPdfBytes.keys().next().value;
      if (oldestKey !== undefined) cachedPdfBytes.delete(oldestKey);
    }
    const copy = new Uint8Array(bytes);
    cachedPdfBytes.set(pdfKey, copy);
    return copy;
  }

  function failAllPendingMath() {
    const entries = Array.from(pendingMath.values());
    pendingMath.clear();
    if (mathWorker) {
      mathWorker.terminate?.();
      mathWorker = null;
    }
    for (const req of entries) {
      wasmExports.deliver_math_error(
        req.latex,
        req.display,
        req.fontSizePt,
        req.colorCss,
        req.dpr
      );
    }
  }

  function failAllPendingPdf() {
    const entries = Array.from(pendingPdf.values());
    pendingPdf.clear();
    if (pdfWorker) {
      pdfWorker.terminate?.();
      pdfWorker = null;
    }
    const seenKeys = new Set();
    for (const req of entries) {
      if (!seenKeys.has(req.pdfKey)) {
        seenKeys.add(req.pdfKey);
        if (typeof wasmExports.deliver_pdf_error === 'function') {
          wasmExports.deliver_pdf_error(req.pdfKey);
        }
      }
    }
  }

  function spawnWorker(scriptRel, wasmRel) {
    const scriptUrl = new URL(scriptRel, baseUrl).toString();
    const wasmUrl = new URL(wasmRel, baseUrl).toString();
    const src = [
      `globalThis.AFFINE_WORKER_WASM_URL = ${JSON.stringify(wasmUrl)};`,
      'const __q = [];',
      'const __onMsg = e => __q.push(e);',
      "globalThis.addEventListener('message', __onMsg);",
      `await import(${JSON.stringify(scriptUrl)});`,
      "globalThis.removeEventListener('message', __onMsg);",
      "for (const e of __q) globalThis.dispatchEvent(new MessageEvent('message', { data: e.data, ports: e.ports }));",
    ].join('\n');
    const blobUrl = URL.createObjectURL(new Blob([src], { type: 'text/javascript' }));
    return new Worker(blobUrl, { type: 'module' });
  }

  function resolveWorkerAsset(key, fallbackRel) {
    const assets = globalThis.window?.__AFFINE_WORKER_ASSETS__;
    const override = assets && typeof assets[key] === 'string' && assets[key].trim();
    return override || fallbackRel;
  }

  function ensureMathWorker() {
    if (!mathWorker) {
      mathWorker = spawnWorker(
        resolveWorkerAsset('mathScript', './workers/math-worker.js'),
        resolveWorkerAsset('mathWasm', './workers/math-worker.wasm')
      );
      mathWorker.addEventListener('error', failAllPendingMath);
      mathWorker.addEventListener('messageerror', failAllPendingMath);
      mathWorker.addEventListener('message', event => {
        const msg = event?.data;
        if (!msg || !pendingMath.has(msg.id)) return;
        const req = pendingMath.get(msg.id);
        pendingMath.delete(msg.id);
        if (!msg.ok || !msg.result?.rgba) {
          wasmExports.deliver_math_error(
            req.latex,
            req.display,
            req.fontSizePt,
            req.colorCss,
            req.dpr
          );
          return;
        }
        wasmExports.deliver_math_preview(
          req.latex,
          req.display,
          req.fontSizePt,
          req.colorCss,
          req.dpr,
          msg.result.widthPt,
          msg.result.ascentPt,
          msg.result.descentPt,
          msg.result.widthPx,
          msg.result.heightPx,
          msg.result.rgba
        );
      });
    }
    return mathWorker;
  }

  function ensurePdfWorker() {
    if (!pdfWorker) {
      pdfWorker = spawnWorker(
        resolveWorkerAsset('pdfScript', './workers/pdf-worker.js'),
        resolveWorkerAsset('pdfWasm', './workers/pdf-worker.wasm')
      );
      pdfWorker.addEventListener('error', failAllPendingPdf);
      pdfWorker.addEventListener('messageerror', failAllPendingPdf);
      pdfWorker.addEventListener('message', event => {
        const msg = event?.data;
        if (!msg || !pendingPdf.has(msg.id)) return;
        const req = pendingPdf.get(msg.id);
        pendingPdf.delete(msg.id);
        if (!msg.ok || !msg.result) {
          if (typeof wasmExports.deliver_pdf_error === 'function') {
            wasmExports.deliver_pdf_error(req.pdfKey);
          }
          return;
        }
        if (req.op === 'page_count') {
          wasmExports.deliver_pdf_page_count(req.pdfKey, msg.result.pageCount ?? 0);
        } else if (msg.result.rgba) {
          wasmExports.deliver_pdf_page(
            req.pdfKey,
            req.pageIndex,
            msg.result.pageCount ?? 1,
            req.scale,
            msg.result.widthPx,
            msg.result.heightPx,
            msg.result.rgba
          );
        } else if (typeof wasmExports.deliver_pdf_error === 'function') {
          wasmExports.deliver_pdf_error(req.pdfKey);
        }
      });
    }
    return pdfWorker;
  }

  function resolveSvgIntrinsicSize(svgText) {
    const openMatch = /<svg\b[^>]*>/i.exec(svgText);
    if (!openMatch) {
      return { svg: svgText, widthPt: null, heightPt: null };
    }
    const openTag = openMatch[0];
    const parsePxAttr = (name) => {
      const m = new RegExp(`\\b${name}\\s*=\\s*["']([^"']+)["']`, 'i').exec(openTag);
      if (!m) return null;
      const raw = m[1].trim();
      if (!raw || raw.endsWith('%')) return null;
      const n = parseFloat(raw);
      return Number.isFinite(n) && n > 0 ? n : null;
    };
    let wPt = parsePxAttr('width');
    let hPt = parsePxAttr('height');
    const vbMatch = /\bviewBox\s*=\s*["']\s*([+-]?\d*\.?\d+)[\s,]+([+-]?\d*\.?\d+)[\s,]+([+-]?\d*\.?\d+)[\s,]+([+-]?\d*\.?\d+)\s*["']/i.exec(
      openTag
    );
    const vbW = vbMatch ? parseFloat(vbMatch[3]) : null;
    const vbH = vbMatch ? parseFloat(vbMatch[4]) : null;
    const maxWMatch = /max-width\s*:\s*([0-9.]+)px/i.exec(openTag);
    const maxWPx = maxWMatch ? parseFloat(maxWMatch[1]) : null;
    if (!(wPt > 0 && hPt > 0) && vbW > 0 && vbH > 0) {
      if (maxWPx > 0 && maxWPx < vbW) {
        wPt = maxWPx;
        hPt = vbH * (maxWPx / vbW);
      } else {
        wPt = vbW;
        hPt = vbH;
      }
    }
    if (!(wPt > 0 && hPt > 0)) {
      return { svg: svgText, widthPt: null, heightPt: null };
    }
    const wAttr = Math.max(1, Math.round(wPt * 100) / 100);
    const hAttr = Math.max(1, Math.round(hPt * 100) / 100);
    let patchedTag = openTag
      .replace(/\s+\bwidth\s*=\s*["'][^"']*["']/gi, '')
      .replace(/\s+\bheight\s*=\s*["'][^"']*["']/gi, '');
    patchedTag = patchedTag.replace(
      /^<svg\b/i,
      `<svg width="${wAttr}" height="${hAttr}"`
    );
    const patchedSvg =
      svgText.slice(0, openMatch.index) +
      patchedTag +
      svgText.slice(openMatch.index + openTag.length);
    return { svg: patchedSvg, widthPt: wAttr, heightPt: hAttr };
  }

  async function handleCodeMessage(event) {
    const msg = event?.data;
    if (!msg || !pendingCode.has(msg.id)) return;
    const req = pendingCode.get(msg.id);
    pendingCode.delete(msg.id);
    if (!msg.ok || !msg.result?.svg) {
      wasmExports.deliver_code_preview_error?.(
        req.kind,
        req.source,
        req.dark,
        req.dpr,
        msg.error || 'render failed'
      );
      return;
    }
    try {
      const resolved = resolveSvgIntrinsicSize(msg.result.svg);
      const blob = new Blob([resolved.svg], { type: 'image/svg+xml' });
      const url = URL.createObjectURL(blob);
      const img = new Image();
      await new Promise((resolve, reject) => {
        img.onload = resolve;
        img.onerror = reject;
        img.src = url;
      });
      URL.revokeObjectURL(url);
      const scale = Math.max(1, Math.min(4, req.dpr || 2));
      const wPt = Math.max(1, resolved.widthPt || img.naturalWidth || 320);
      const hPt = Math.max(1, resolved.heightPt || img.naturalHeight || 160);
      const canvas = document.createElement('canvas');
      canvas.width = Math.round(wPt * scale);
      canvas.height = Math.round(hPt * scale);
      const ctx = canvas.getContext('2d');
      ctx.scale(scale, scale);
      ctx.drawImage(img, 0, 0, wPt, hPt);
      const rgba = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
      wasmExports.deliver_code_preview?.(
        req.kind,
        req.source,
        req.dark,
        req.dpr,
        wPt,
        hPt,
        canvas.width,
        canvas.height,
        new Uint8Array(rgba.buffer)
      );
    } catch (err) {
      wasmExports.deliver_code_preview_error?.(
        req.kind,
        req.source,
        req.dark,
        req.dpr,
        String(err)
      );
    }
  }

  function failAllPendingCode(kind, reason = 'code preview worker error') {
    if (kind === 'mermaid' && mermaidWorker) {
      mermaidWorker.terminate?.();
      mermaidWorker = null;
      mermaidFontsSent = 0;
    } else if (kind === 'typst' && typstWorker) {
      typstWorker.terminate?.();
      typstWorker = null;
      typstFontsSent = 0;
    }
    for (const [id, req] of pendingCode.entries()) {
      if (kind && req.kind !== kind) continue;
      pendingCode.delete(id);
      wasmExports.deliver_code_preview_error?.(
        req.kind,
        req.source,
        req.dark,
        req.dpr,
        String(reason)
      );
    }
  }

  function ensureDiagramWorker(kind) {
    if (kind === 'mermaid') {
      if (!mermaidWorker) {
        mermaidWorker = spawnWorker(
          resolveWorkerAsset('mermaidScript', './workers/mermaid-worker.js'),
          resolveWorkerAsset('mermaidWasm', './workers/mermaid-worker.wasm')
        );
        mermaidWorker.addEventListener('message', handleCodeMessage);
        mermaidWorker.addEventListener('error', () => failAllPendingCode('mermaid', 'mermaid worker error'));
        mermaidWorker.addEventListener('messageerror', () =>
          failAllPendingCode('mermaid', 'mermaid worker messageerror')
        );
        mermaidFontsSent = 0;
      }
      syncMermaidFonts(mermaidWorker);
      return mermaidWorker;
    }
    if (!typstWorker) {
      typstWorker = spawnWorker(
        resolveWorkerAsset('typstScript', './workers/typst-worker.js'),
        resolveWorkerAsset('typstWasm', './workers/typst-worker.wasm')
      );
      typstWorker.addEventListener('message', handleCodeMessage);
      typstWorker.addEventListener('error', () => failAllPendingCode('typst', 'typst worker error'));
      typstWorker.addEventListener('messageerror', () =>
        failAllPendingCode('typst', 'typst worker messageerror')
      );
      typstFontsSent = 0;
    }
    syncTypstFonts(typstWorker);
    return typstWorker;
  }

  function openFilePicker(requestId, accept, maxBytes, isAttachment, deliverFile) {
    if (!(requestId > 0)) return;
    const doc = globalThis.document;
    if (!doc || typeof doc.createElement !== 'function') return;
    const input = doc.createElement('input');
    input.type = 'file';
    if (accept) {
      input.accept = accept;
    }
    input.multiple = true;
    input.style.display = 'none';
    const finish = () => {
      wasmExports.finish_picked_media(requestId);
      input.remove();
    };
    input.addEventListener('change', async () => {
      try {
        const files = Array.from(input.files || []);
        for (const file of files) {
          if (typeof file.size === 'number' && file.size > maxBytes) {
            wasmExports.report_oversized_picked_media(requestId, isAttachment);
            continue;
          }
          const buf = await file.arrayBuffer();
          if (buf.byteLength > 0) {
            deliverFile(file, new Uint8Array(buf));
          }
        }
      } finally {
        finish();
      }
    });
    input.addEventListener('cancel', finish);
    doc.body?.append(input);
    input.click();
  }

  window.__playgroundPreview = {
    registerFont(bytes) {
      const copy = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes || []);
      if (copy.byteLength === 0) return;
      registeredFonts.push(copy);
      if (mermaidWorker) {
        syncMermaidFonts(mermaidWorker);
      }
      if (typstWorker) {
        syncTypstFonts(typstWorker);
      }
    },
    requestMath(latex, display, fontSizePt, colorCss, dpr) {
      const id = nextId++;
      pendingMath.set(id, { latex, display, fontSizePt, colorCss, dpr });
      try {
        ensureMathWorker().postMessage({
          id,
          op: 'rgba',
          latex,
          display,
          fontSizePt,
          paddingPt: display ? 4.0 : 1.5,
          colorCss,
          scaleFactor: dpr,
        });
      } catch {
        pendingMath.delete(id);
        wasmExports.deliver_math_error(latex, display, fontSizePt, colorCss, dpr);
      }
    },
    requestPdfPageCount(pdfKey, bytes) {
      const id = nextId++;
      const payload = rememberPdfBytes(pdfKey, bytes);
      pendingPdf.set(id, { op: 'page_count', pdfKey });
      try {
        ensurePdfWorker().postMessage({ id, op: 'page_count', pdfBytes: payload });
      } catch {
        pendingPdf.delete(id);
        if (typeof wasmExports.deliver_pdf_error === 'function') {
          wasmExports.deliver_pdf_error(pdfKey);
        }
      }
    },
    requestPdfPage(pdfKey, bytes, pageIndex, scale) {
      const id = nextId++;
      const payload = rememberPdfBytes(pdfKey, bytes);
      pendingPdf.set(id, { op: 'render_page', pdfKey, pageIndex, scale });
      try {
        ensurePdfWorker().postMessage({
          id,
          pdfBytes: payload,
          pageIndex,
          scale,
        });
      } catch {
        pendingPdf.delete(id);
        if (typeof wasmExports.deliver_pdf_error === 'function') {
          wasmExports.deliver_pdf_error(pdfKey);
        }
      }
    },
    pickImages(requestId) {
      openFilePicker(requestId, 'image/*', 32 * 1024 * 1024, false, (_file, bytes) => {
        wasmExports.deliver_picked_image_for(requestId, bytes);
      });
    },
    pickAttachments(requestId) {
      openFilePicker(requestId, '', 64 * 1024 * 1024, true, (file, bytes) => {
        const name = String(file.name || 'attachment');
        const mime = String(file.type || 'application/octet-stream');
        wasmExports.deliver_picked_attachment_for(requestId, bytes, name, mime);
      });
    },
    deliverPdfAttachment(bytes, name = 'document.pdf') {
      if (typeof wasmExports.deliver_picked_pdf === 'function') {
        wasmExports.deliver_picked_pdf(bytes, String(name));
      }
    },
    requestCodePreview(kind, source, dark, dpr) {
      const id = nextId++;
      pendingCode.set(id, { kind, source, dark, dpr });
      try {
        if (kind === 'mermaid') {
          ensureDiagramWorker(kind).postMessage({
            id,
            source,
            theme: dark ? 'dark' : 'light',
          });
        } else {
          const src = String(source ?? '');
          const textHex = dark ? '#f4f4f5' : '#141414';
          const pagePre = src.includes('#set page')
            ? ''
            : '#set page(width: auto, height: auto, margin: 8pt, fill: none)\n';
          const wrapped =
            `${pagePre}#set text(fill: rgb("${textHex}"))\n` +
            '#show math.equation: set text(font: "New Computer Modern Math")\n' +
            src;
          ensureDiagramWorker(kind).postMessage({
            id,
            source: wrapped,
            pageIndex: 0,
          });
        }
      } catch (err) {
        pendingCode.delete(id);
        wasmExports.deliver_code_preview_error?.(kind, source, dark, dpr, String(err));
      }
    },
    mountHtmlEmbed(id, html, xOrRect, y, w, h) {
      const layer = globalThis.document?.getElementById('embed-layer');
      if (!layer) return;
      const htmlStr = String(html || '');
      const rect =
        xOrRect && typeof xOrRect === 'object'
          ? xOrRect
          : typeof xOrRect === 'number'
            ? { x: xOrRect, y, w, h }
            : null;
      let entry = mountedHtmlEmbeds.get(id);
      if (!entry) {
        const blobUrl = URL.createObjectURL(
          new Blob([wrapEmbedBlobHtml(htmlStr)], { type: 'text/html;charset=utf-8' })
        );
        const iframe = document.createElement('iframe');
        // Never include allow-same-origin for user-authored HTML embeds or ```html previews.
        iframe.setAttribute('sandbox', 'allow-scripts');
        iframe.setAttribute('referrerpolicy', 'no-referrer');
        iframe.style.position = 'absolute';
        iframe.style.border = '0';
        iframe.style.pointerEvents = 'none';
        if (typeof iframe.addEventListener === 'function') {
          iframe.addEventListener('pointerleave', () => {
            if (interactiveEmbedId === id) {
              deactivateInteractiveEmbed();
            }
          });
        }
        iframe.src = blobUrl;
        layer.append(iframe);
        entry = { iframe, blobUrl, html: htmlStr };
        mountedHtmlEmbeds.set(id, entry);
      } else if (entry.html !== htmlStr) {
        URL.revokeObjectURL(entry.blobUrl);
        const blobUrl = URL.createObjectURL(
          new Blob([wrapEmbedBlobHtml(htmlStr)], { type: 'text/html;charset=utf-8' })
        );
        entry.blobUrl = blobUrl;
        entry.html = htmlStr;
        entry.iframe.src = blobUrl;
      }
      entry.iframe.style.display = 'block';
      if (rect) {
        entry.iframe.style.left = `${rect.x}px`;
        entry.iframe.style.top = `${rect.y}px`;
        entry.iframe.style.width = `${rect.w}px`;
        entry.iframe.style.height = `${rect.h}px`;
      }
    },
    unmountHtmlEmbed(id) {
      const entry = mountedHtmlEmbeds.get(id);
      if (!entry) return;
      if (interactiveEmbedId === id) {
        interactiveEmbedId = null;
      }
      entry.iframe.remove();
      URL.revokeObjectURL(entry.blobUrl);
      mountedHtmlEmbeds.delete(id);
    },
    reconcileHtmlEmbeds(entriesOrJson) {
      let list = entriesOrJson;
      if (typeof entriesOrJson === 'string') {
        try {
          list = JSON.parse(entriesOrJson);
        } catch {
          return;
        }
      }
      if (!Array.isArray(list)) return;
      const keep = new Set();
      for (const item of list) {
        if (!item || typeof item.id !== 'string') continue;
        keep.add(item.id);
        if (item.visible && item.w > 0 && item.h > 0) {
          this.mountHtmlEmbed(item.id, item.html || '', {
            x: item.x,
            y: item.y,
            w: item.w,
            h: item.h,
          });
        } else {
          const existing = mountedHtmlEmbeds.get(item.id);
          if (existing) {
            existing.iframe.style.display = 'none';
          }
        }
      }
      for (const mountedId of Array.from(mountedHtmlEmbeds.keys())) {
        if (!keep.has(mountedId)) {
          this.unmountHtmlEmbed(mountedId);
        }
      }
    },
    shieldEmbeds(shielded) {
      embedsShielded = Boolean(shielded);
      if (embedsShielded) {
        interactiveEmbedId = null;
      }
      const layer = globalThis.document?.getElementById('embed-layer');
      if (!layer) return;
      layer.style.visibility = embedsShielded ? 'hidden' : 'visible';
      layer.style.pointerEvents = 'none';
      applyEmbedPointerEvents();
    },
  };
}
