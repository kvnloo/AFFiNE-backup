import * as Y from 'yjs';

import { copy } from './json';
import type { WorkspaceBinding, WorkspaceInfo } from './workspace';

export function snapshot(id: string, block: Y.Map<unknown>) {
  const raw = block.toJSON();
  return copy({
    id,
    flavour: raw['sys:flavour'],
    children: raw['sys:children'] ?? [],
    text: String(raw['prop:text'] ?? raw['prop:title'] ?? ''),
    props: Object.fromEntries(
      Object.entries(raw)
        .filter(([key]) => key.startsWith('prop:'))
        .map(([key, value]) => [key.slice(5), value])
    ),
  });
}

export async function readBlocks(
  binding: WorkspaceBinding,
  check: () => void,
  ws: WorkspaceInfo,
  docId: string,
  ids?: string[]
) {
  check();
  const workspace = binding.require(ws);
  const document = workspace.docCollection.docs.get(docId);
  if (!document) {
    return undefined;
  }
  const keys = ids && new Set(ids);
  const validate = () => {
    check();
    if (
      binding.workspace !== workspace ||
      workspace.docCollection.docs.get(docId) !== document
    ) {
      throw new Error('Closed document');
    }
  };
  const read = (doc: Y.Doc) => {
    const blocks = doc.getMap<Y.Map<unknown>>('blocks');
    const result = [];
    for (const key of keys ?? blocks.keys()) {
      const block = blocks.get(key);
      if (block instanceof Y.Map) {
        result.push(snapshot(key, block));
      }
    }
    return result;
  };
  if (!document.loaded) {
    binding.watchStorage(workspace);
    const record = await workspace.engine.doc.storage.getDoc(docId);
    validate();
    // An editor may have opened during the storage read. Prefer its
    // current state, including edits that have not been flushed yet.
    if (!document.loaded) {
      if (!record) {
        return undefined;
      }
      const temporary = new Y.Doc({ guid: docId });
      try {
        Y.applyUpdate(temporary, record.bin);
        if (temporary.store.pendingStructs || temporary.store.pendingDs) {
          return undefined;
        }
        return read(temporary);
      } finally {
        temporary.destroy();
      }
    }
  }
  await workspace.engine.doc.waitForDocLoaded(docId);
  validate();
  return read(document.spaceDoc);
}
