import { invoke } from "@tauri-apps/api/core";
import {
  listen,
  type Event as TauriEvent,
  type UnlistenFn,
} from "@tauri-apps/api/event";
import type {
  BootstrapInfo,
  PasteOutcome,
  PluginSource,
  Scope,
  SearchResult,
} from "../types";

export function fetchBootstrap(): Promise<BootstrapInfo> {
  return invoke<BootstrapInfo>("bootstrap");
}

export function searchItems(
  query: string,
  scope: Scope,
): Promise<SearchResult[]> {
  return invoke<SearchResult[]>("search", { query, scope });
}

export function executeItem(itemId: string): Promise<void> {
  return invoke("execute", { itemId });
}

export function pasteClipboardItem(itemId: string): Promise<PasteOutcome> {
  return invoke<PasteOutcome>("clipboard_paste", { itemId });
}

export function hideLauncherPanel(): Promise<void> {
  return invoke("hide_panel");
}

export function setPanelHeight(height: number): Promise<void> {
  return invoke("set_panel_height", { height });
}

export function fetchPluginSource(id: string): Promise<PluginSource> {
  return invoke<PluginSource>("plugin_source", { id });
}

export function getPluginStorage(
  pluginId: string,
  key: string,
): Promise<string | null> {
  return invoke<string | null>("plugin_storage_get", { pluginId, key });
}

export function setPluginStorage(
  pluginId: string,
  key: string,
  value: string,
): Promise<void> {
  return invoke("plugin_storage_set", { pluginId, key, value });
}

export function createEventRegistry() {
  let disposed = false;
  const unlisteners: UnlistenFn[] = [];

  return {
    on<T = unknown>(
      eventName: string,
      handler: (event: TauriEvent<T>) => void,
    ) {
      void listen<T>(eventName, handler)
        .then((unlisten) => {
          if (disposed) {
            unlisten();
          } else {
            unlisteners.push(unlisten);
          }
        })
        .catch(() => {
          // Event registration failure should not break the launcher UI.
        });
    },
    dispose() {
      disposed = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
      unlisteners.length = 0;
    },
  };
}
