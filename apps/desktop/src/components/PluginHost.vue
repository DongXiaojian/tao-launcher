<script setup lang="ts">
import { onUnmounted, ref } from "vue";
import { getPluginStorage, setPluginStorage } from "../lib/ipc";
import type { PluginSource } from "../types";

interface PluginRequest {
  jsonrpc?: string;
  id?: string;
  method?: string;
  params?: Record<string, unknown>;
}

const props = defineProps<{
  plugin: PluginSource;
}>();

const emit = defineEmits<{
  close: [];
}>();

const frameEl = ref<HTMLIFrameElement | null>(null);
let port: MessagePort | undefined;
let initialized = false;
let unmounted = false;

function onFrameLoad() {
  const targetWindow = frameEl.value?.contentWindow;
  if (!targetWindow || initialized) return;

  // Same-frame navigation inside the plugin fires `load` again; only bind once.
  initialized = true;
  port?.close();
  const channel = new MessageChannel();
  port = channel.port1;
  channel.port1.onmessage = (event) => {
    void handleMessage(event.data, channel.port1);
  };

  targetWindow.postMessage(
    {
      type: "tao:init",
      pluginId: props.plugin.id,
      apiVersion: 1,
    },
    "*",
    [channel.port2],
  );
}

async function handleMessage(raw: unknown, activePort: MessagePort) {
  const message = raw as PluginRequest;
  if (!message || message.jsonrpc !== "2.0" || !message.id) return;
  if (message.method === "ready") return;

  const isCurrent = () => !unmounted && port === activePort;
  const respond = (result: unknown) => {
    if (isCurrent()) {
      activePort.postMessage({ jsonrpc: "2.0", id: message.id, result });
    }
  };
  const fail = (error: unknown) => {
    if (isCurrent()) {
      activePort.postMessage({
        jsonrpc: "2.0",
        id: message.id,
        error: { code: "PLUGIN_ERROR", message: String(error) },
      });
    }
  };

  const key = typeof message.params?.key === "string" ? message.params.key : "";
  const value =
    typeof message.params?.value === "string" ? message.params.value : "";

  try {
    switch (message.method) {
      case "storage.get": {
        const stored = await getPluginStorage(props.plugin.id, key);
        respond({ value: stored });
        return;
      }
      case "storage.set": {
        await setPluginStorage(props.plugin.id, key, value);
        respond({});
        return;
      }
      case "ui.close": {
        emit("close");
        return;
      }
      default:
        fail(`unknown method: ${message.method}`);
    }
  } catch (error) {
    fail(error);
  }
}

onUnmounted(() => {
  unmounted = true;
  port?.close();
  port = undefined;
});
</script>

<template>
  <section class="plugin-view">
    <header class="plugin-header" data-tauri-drag-region="deep">
      <button
        class="plugin-back"
        type="button"
        aria-label="返回搜索"
        @click="emit('close')"
      >
        <svg class="stroke-icon" aria-hidden="true">
          <use href="#i-back" />
        </svg>
      </button>
      <span class="plugin-name">{{ plugin.name }}</span>
      <span class="plugin-meta">
        <span>插件</span>
        <kbd>⎋</kbd>
      </span>
    </header>
    <iframe
      ref="frameEl"
      class="plugin-frame"
      sandbox="allow-scripts"
      :srcdoc="plugin.html"
      title="插件"
      @load="onFrameLoad"
    ></iframe>
  </section>
</template>
