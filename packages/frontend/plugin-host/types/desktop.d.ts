import type { IpcMainInvokeEvent as Event } from 'electron';

export function registerPluginProtocol(): void;
export const pluginHandlers: {
  safeMode(): Promise<boolean>;
  list(): Promise<{ id: string; enabled: boolean; manifest: unknown; bundled: boolean }[]>;
  choose(e: Event, folder: boolean): Promise<string | undefined>;
  enable(e: Event, id: string, value: boolean): Promise<void>;
  remove(e: Event, id: string): Promise<void>;
  install(e: Event, source: string, hash?: string): Promise<string>;
  call(
    e: Event,
    id: string,
    method: string,
    args: unknown[],
    event?: boolean
  ): Promise<unknown>;
  stop(e: Event, id: string): Promise<void>;
  events(e: Event, id: string): Promise<{ name: string; args: unknown[] }[]>;
};
