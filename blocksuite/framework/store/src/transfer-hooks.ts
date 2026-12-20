import type { Doc } from 'yjs';

import type { TransformerMiddleware } from './transformer';

// Embedders can carry metadata through block deletion and portable snapshots.
export const transferHooks = {
  beforeDelete: new Set<(doc: Doc | null, id: string) => void>(),
  snapshots: new Set<TransformerMiddleware>(),
};
