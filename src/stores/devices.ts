import { acceptHMRUpdate, defineStore } from 'pinia';
import { computed, ref } from 'vue';
import { api, type BootEvent, type Device } from '../api';
import { toAppError } from '../utils/errors';
import { loadSetting, saveSetting } from '../utils/persist';
import { useProjectStore } from './project';
import { useToastsStore } from './toasts';

const BOOT_STAGE_TEXT: Record<BootEvent['stage'], string> = {
  launching: 'запуск',
  waitingForDevice: 'ожидание устройства',
  booting: 'загрузка Android',
  ready: 'готов',
};

export function bootStageText(event: BootEvent): string {
  return `${BOOT_STAGE_TEXT[event.stage]}, ${event.elapsedSecs} с`;
}

export const useDevicesStore = defineStore('devices', () => {
  const project = useProjectStore();
  const toasts = useToastsStore();

  const devices = ref<Device[]>([]);
  const loading = ref(false);
  /** Why the list is empty (e.g. SDK not found). Shown inside the selector. */
  const error = ref<string | null>(null);

  const selectedId = ref<string | null>(null);
  /** AVD name of the selection, so it survives the emulator starting or stopping. */
  const selectedAvd = ref<string | null>(null);
  const selectedName = ref<string | null>(null);
  /**
   * The user picked this device, as opposed to it being the first one found. Such a choice is
   * never replaced on its own: Run must not install the app on some other device.
   */
  const chosen = ref(false);

  /** AVD being started from the selector, with its latest progress. */
  const booting = ref<{ avd: string; event: BootEvent | null } | null>(null);

  const running = computed(() => devices.value.filter((d) => d.state !== 'stopped'));
  const stopped = computed(() => devices.value.filter((d) => d.state === 'stopped'));
  const selected = computed(() => devices.value.find((d) => d.id === selectedId.value) ?? null);
  /** Name of the chosen device while it is not connected. */
  const missing = computed(() =>
    chosen.value && !selected.value ? (selectedName.value ?? selectedId.value) : null,
  );

  function point(device: Device) {
    selectedId.value = device.id;
    selectedAvd.value = device.avd;
    selectedName.value = device.name;
  }

  /** The user's choice; remembered between sessions. */
  function select(device: Device) {
    point(device);
    chosen.value = true;
    saveSetting('selectedDevice', { id: device.id, avd: device.avd, name: device.name });
  }

  /** Keeps the selection pointing at the same device after the list changes. */
  function reconcile() {
    const list = devices.value;
    const match =
      list.find((d) => d.id === selectedId.value) ??
      // Same AVD, different state: `avd:Pixel_7` became `emulator-5554` or vice versa.
      (selectedAvd.value ? list.find((d) => d.avd === selectedAvd.value) : undefined) ??
      (chosen.value ? undefined : (list.find((d) => d.state === 'online') ?? list[0]));
    if (match) point(match);
  }

  async function restore(): Promise<void> {
    const saved = await loadSetting('selectedDevice');
    if (saved && selectedId.value === null) {
      selectedId.value = saved.id;
      selectedAvd.value = saved.avd;
      selectedName.value = saved.name ?? saved.avd;
      chosen.value = true;
    }
  }

  /** The SDK a project points at is run to list devices, so only a trusted project has a say. */
  const sdkProject = () => (project.trusted ? project.path : null);

  async function refresh(opts: { notify?: boolean } = {}): Promise<void> {
    if (loading.value) return;
    loading.value = true;
    const from = sdkProject();
    try {
      devices.value = await api.listDevices(from);
      error.value = null;
      reconcile();
    } catch (e) {
      devices.value = [];
      error.value = toAppError(e).message;
      // On background refreshes the message stays in the selector; no toast on every focus.
      if (opts.notify) toasts.error(e, 'Устройства');
    } finally {
      loading.value = false;
    }
    // The project changed meanwhile and may use another SDK.
    if (sdkProject() !== from) await refresh(opts);
  }

  /** Starts a stopped AVD and resolves when Android has booted. */
  async function startAvd(device: Device): Promise<void> {
    const avd = device.avd;
    if (!avd || booting.value) return;
    select(device);
    booting.value = { avd, event: null };
    try {
      await api.startAvd(sdkProject(), avd, (event) => {
        if (booting.value?.avd === avd) booting.value = { avd, event };
      });
      toasts.success(`Эмулятор «${device.name}» запущен`);
    } catch (e) {
      toasts.error(e, `Эмулятор «${device.name}»`);
    } finally {
      booting.value = null;
      await refresh();
    }
  }

  return {
    devices,
    running,
    stopped,
    selected,
    missing,
    selectedId,
    loading,
    error,
    booting,
    select,
    restore,
    refresh,
    startAvd,
  };
});

// Without this, editing the store during development leaves the old instance in use.
if (import.meta.hot) import.meta.hot.accept(acceptHMRUpdate(useDevicesStore, import.meta.hot));
