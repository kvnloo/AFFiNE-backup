import type * as Y from 'yjs';

import type { blockAPI } from './blocks';
import { Lifetime, Signal } from './lifetime';
import { observe } from './observe';

export type WorkspaceInfo = { id: string; activeDocId?: string };

export type Change = {
  docId: string;
  added: string[];
  changed: string[];
  removed: string[];
  origin?: string;
};

export type Workspace = {
  id: string;
  flavour?: string;
  openOptions?: { isSharedMode?: boolean };
  rootYDoc: Y.Doc;
  docCollection: {
    meta?: { getDocMeta(id: string): { title?: string } | undefined };
    docs: Map<string, { spaceDoc: Y.Doc; load(): unknown; loaded: boolean }>;
    slots: {
      docListUpdated: { subscribe(cb: () => void): { unsubscribe(): void } };
    };
  };
  engine: {
    doc: {
      waitForDocLoaded(id: string): Promise<void>;
      storage: {
        getDoc(id: string): Promise<{ bin: Uint8Array } | null>;
        subscribeDocUpdate(cb: (event: { docId: string }) => void): () => void;
        subscribeDocDelete?(cb: (id: string) => void): () => void;
      };
    };
    blob: {
      get(
        id: string
      ): Promise<{ data: Uint8Array; mime: string } | null | undefined>;
      set(value: {
        key: string;
        data: Uint8Array;
        mime: string;
      }): Promise<unknown>;
    };
  };
};

export class WorkspaceBinding {
  editor?: (doc: Y.Doc) => ReturnType<Parameters<typeof blockAPI>[2]>;
  openDoc?: (docId: string, blockId?: string) => void;
  activeChanged = new Signal<WorkspaceInfo | undefined>();
  listWorkspaces?: () => WorkspaceInfo[];
  readOnly = false;
  canWriteWorkspace = true;
  docPermission?: (workspace: Workspace, id: string) => Promise<() => boolean>;

  writable() {
    const workspace = this.require();
    if (workspace.openOptions?.isSharedMode || !this.canWriteWorkspace) {
      throw new Error('Read-only workspace');
    }
    return workspace;
  }

  private readonly histories = new WeakMap<Y.Doc, Map<Y.UndoManager, number>>();
  private readonly writing = new WeakSet<Y.Doc>();

  attach(doc: Y.Doc, history: Y.UndoManager) {
    const active = this.histories.get(doc) ?? new Map<Y.UndoManager, number>();
    active.set(history, (active.get(history) ?? 0) + 1);
    this.histories.set(doc, active);
    // Snapshot imports and remote updates can introduce new roots after mount.
    // Scope them before the undo manager inspects the next local transaction,
    // including the transaction that first writes (or deletes) their data.
    let scopedRoots = 0;
    const scopeData = (transaction?: Y.Transaction) => {
      if (transaction?.local === false || scopedRoots === doc.share.size) {
        return;
      }
      for (const key of doc.share.keys()) {
        if (key.startsWith('ext:')) {
          history.addToScope(doc.getMap(key));
        }
      }
      scopedRoots = doc.share.size;
    };
    scopeData();
    doc.on('beforeObserverCalls', scopeData);
    return () => {
      doc.off('beforeObserverCalls', scopeData);
      const count = active.get(history) ?? 0;
      if (count <= 1) {
        active.delete(history);
      } else {
        active.set(history, count - 1);
      }
    };
  }

  transact(doc: Y.Doc, id: string, fn: () => void) {
    // Two handles may share one Y.Doc. A nested write would inherit the
    // outer plugin's origin and disturb its undo boundary.
    if (this.writing.has(doc)) {
      throw new Error('Nested transaction');
    }
    const histories = this.histories.get(doc);
    for (const history of histories?.keys() ?? []) {
      history.trackedOrigins.add(id);
      history.stopCapturing();
    }
    this.writing.add(doc);
    try {
      doc.transact(fn, id);
    } finally {
      this.writing.delete(doc);
      for (const history of histories?.keys() ?? []) {
        history.trackedOrigins.delete(id);
        history.stopCapturing();
      }
    }
  }

  opened = new Signal<WorkspaceInfo>();
  closed = new Signal<WorkspaceInfo>();
  selected = new Signal<WorkspaceInfo>();
  changes = new Signal<Change>();
  private lifetime = new Lifetime();
  private watchingStorage = false;

  // Closed notes have no live Yjs updates. Subscribe lazily: the engine may
  // not be started when the workspace is first bound.
  watchStorage(workspace: Workspace) {
    if (this.watchingStorage) {
      return;
    }
    const storage = workspace.engine.doc.storage;
    const invalidate = (docId: string) => {
      if (this.workspace !== workspace) {
        return;
      }
      const doc = workspace.docCollection.docs.get(docId);
      if (doc && !doc.loaded) {
        this.changes.emit({ docId, added: [], changed: [], removed: [] });
      }
    };
    this.lifetime.add(
      storage.subscribeDocUpdate(({ docId }) => invalidate(docId))
    );
    if (storage.subscribeDocDelete) {
      this.lifetime.add(storage.subscribeDocDelete(invalidate));
    }
    this.watchingStorage = true;
  }

  private readonly observed = new Map<Y.Doc, () => void>();
  workspace?: Workspace;
  activeDocId?: string;

  get current() {
    return this.workspace
      ? { id: this.workspace.id, activeDocId: this.activeDocId }
      : undefined;
  }

  set(workspace?: Workspace, activeDocId?: string, readOnly = false) {
    // Apply the bound editor's permission before dispatching open/selection.
    // onDidOpen can synchronously reach a previously acquired handle.
    this.readOnly = readOnly;
    if (this.workspace !== workspace) {
      const previous = this.current;
      this.lifetime.dispose();
      this.watchingStorage = false;
      this.lifetime = new Lifetime();
      this.observed.forEach(off => off());
      this.observed.clear();
      this.workspace = workspace;
      // Cloud permission lookup is asynchronous. Close the write gate before
      // any onDidClose/onDidOpen subscriber can see the new workspace.
      this.canWriteWorkspace =
        !workspace?.openOptions?.isSharedMode &&
        (!workspace?.flavour || workspace.flavour === 'local');
      this.activeDocId = undefined;
      if (previous) {
        this.closed.emit(previous);
      }
      if (workspace) {
        const collection = workspace.docCollection;
        let known = new Set(collection.docs.keys());
        const refresh = () => {
          const current = new Set<Y.Doc>();
          for (const [docId, doc] of collection.docs) {
            const document = doc.spaceDoc;
            current.add(document);
            if (!this.observed.has(document)) {
              this.observed.set(
                document,
                observe(document, docId, this.changes.emit)
              );
            }
          }
          for (const [doc, off] of this.observed) {
            if (!current.has(doc)) {
              off();
              this.observed.delete(doc);
            }
          }
          const next = new Set(collection.docs.keys());
          for (const id of new Set([...known, ...next])) {
            if (known.has(id) !== next.has(id)) {
              this.changes.emit({
                docId: id,
                added: [],
                changed: [],
                removed: [],
              });
            }
          }
          known = next;
        };
        refresh();
        const subscription = collection.slots.docListUpdated.subscribe(refresh);
        this.lifetime.add(() => subscription.unsubscribe());
        this.activeDocId = activeDocId;
        this.opened.emit({ id: workspace.id, activeDocId });
        this.activeChanged.emit(this.current);
        if (activeDocId) {
          this.selected.emit({ id: workspace.id, activeDocId });
        }
        return;
      }
      this.activeChanged.emit(undefined);
    }
    if (workspace && activeDocId !== this.activeDocId) {
      this.activeDocId = activeDocId;
      this.activeChanged.emit(this.current);
      if (activeDocId) {
        this.selected.emit({ id: workspace.id, activeDocId });
      }
    }
  }

  require(ws?: WorkspaceInfo) {
    if (!this.workspace || (ws && ws.id !== this.workspace.id)) {
      throw new Error('Workspace unavailable');
    }
    return this.workspace;
  }
}
