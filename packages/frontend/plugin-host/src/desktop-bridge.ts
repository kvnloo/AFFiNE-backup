import type { Handler } from './plugin';

type Listener = { name: string; fn: Handler };
type EventStream = {
  listeners: Set<Listener>;
  timer?: ReturnType<typeof setTimeout>;
};

const eventIntervalMs = 250;

export type Desktop = {
  safeMode(): Promise<boolean>;
  list(): Promise<
    { id: string; enabled: boolean; manifest: unknown; bundled?: boolean }[]
  >;
  choose(folder: boolean): Promise<string | undefined>;
  enable(id: string, value: boolean): Promise<void>;
  remove(id: string): Promise<void>;
  install(source: string, hash?: string): Promise<string>;
  call(
    id: string,
    method: string,
    args: unknown[],
    event?: boolean
  ): Promise<unknown>;
  stop(id: string): Promise<void>;
  events(id: string): Promise<{ name: string; args: unknown[] }[]>;
};

export const desktop = () =>
  (window as unknown as { __apis?: { plugins?: Desktop } }).__apis?.plugins;

export function nodeBridge(api: Desktop) {
  const streams = new Map<string, EventStream>();

  function clear(id: string) {
    const stream = streams.get(id);
    if (stream) {
      clearTimeout(stream.timer);
      stream.listeners.clear();
      streams.delete(id);
    }
  }

  // Only one IPC read per plugin can be in flight. A late reply from a
  // stopped process belongs to its original listeners, never a new stream.
  function schedule(id: string, stream: EventStream) {
    stream.timer = setTimeout(() => {
      poll(id, stream).catch(console.error);
    }, eventIntervalMs);
  }

  async function poll(id: string, stream: EventStream) {
    try {
      const events = await api.events(id);
      for (const event of events) {
        for (const listener of stream.listeners) {
          if (listener.name !== event.name) {
            continue;
          }
          Promise.resolve()
            .then(() => {
              if (stream.listeners.has(listener)) {
                return listener.fn(...event.args);
              }
              return undefined;
            })
            .catch(console.error);
        }
      }
    } finally {
      if (streams.get(id) === stream) {
        schedule(id, stream);
      }
    }
  }

  return {
    call: (id: string, method: string, args: unknown[]) =>
      api.call(id, method, args),
    emit: async (id: string, name: string, args: unknown[]) => {
      await api.call(id, name, args, true);
    },
    stop: (id: string) => {
      clear(id);
      return api.stop(id);
    },
    onEvent(id: string, name: string, fn: Handler) {
      let stream = streams.get(id);
      if (!stream) {
        stream = { listeners: new Set() };
        streams.set(id, stream);
        schedule(id, stream);
      }
      const listener = { name, fn };
      stream.listeners.add(listener);
      return () => {
        stream.listeners.delete(listener);
        if (!stream.listeners.size && streams.get(id) === stream) {
          clear(id);
        }
      };
    },
  };
}
