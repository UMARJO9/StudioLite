import { createPinia, setActivePinia } from 'pinia';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Device } from '../api';

const mocks = vi.hoisted(() => ({ api: {} as Record<string, unknown>, settings: new Map() }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/plugin-store', () => ({
  LazyStore: class {
    get = async (key: string) => mocks.settings.get(key);
    set = async (key: string, value: unknown) => void mocks.settings.set(key, value);
  },
}));
vi.mock('../api', () => ({ api: mocks.api }));

import { useDevicesStore } from './devices';
import { useProjectStore } from './project';
import { useTasksStore } from './tasks';

const phone: Device = {
  id: 'PHONE',
  kind: 'physical',
  name: 'Pixel 7',
  serial: 'PHONE',
  avd: null,
  state: 'online',
};
const emulator: Device = {
  id: 'emulator-5554',
  kind: 'emulator',
  name: 'Pix',
  serial: 'emulator-5554',
  avd: 'Pix',
  state: 'online',
};
const stoppedEmulator: Device = { ...emulator, id: 'avd:Pix', serial: null, state: 'stopped' };

let connected: Device[] = [];
const listDevices = vi.fn(async (_project: string | null) => connected);

beforeEach(() => {
  setActivePinia(createPinia());
  mocks.settings.clear();
  listDevices.mockClear();
  mocks.api.listDevices = listDevices;
  mocks.api.openProject = async (path: string) => ({ path, name: path, hasGradlew: true });
});

describe('device selection', () => {
  it('never replaces the chosen device with another one', async () => {
    const devices = useDevicesStore();
    connected = [emulator, phone];
    await devices.refresh();
    devices.select(phone);

    connected = [emulator];
    await devices.refresh();
    expect(devices.selected).toBeNull();
    expect(devices.missing).toBe('Pixel 7');
    const project = useProjectStore();
    await project.open('/A');
    project.trust();
    expect(useTasksStore().blockedReason('run')).toContain('Pixel 7');
    expect(useTasksStore().blockedReason('build')).toBeNull();

    connected = [emulator, phone];
    await devices.refresh();
    expect(devices.selected?.id).toBe('PHONE');
    expect(devices.missing).toBeNull();
  });

  it('picks a device by itself only until the user chooses, and does not remember it', async () => {
    const devices = useDevicesStore();
    connected = [emulator];
    await devices.refresh();
    expect(devices.selected?.id).toBe('emulator-5554');
    expect(mocks.settings.has('selectedDevice')).toBe(false);
    connected = [phone];
    await devices.refresh();
    expect(devices.selected?.id).toBe('PHONE');
  });

  it('follows an emulator when it stops', async () => {
    const devices = useDevicesStore();
    connected = [emulator, phone];
    await devices.refresh();
    devices.select(emulator);
    connected = [phone, stoppedEmulator];
    await devices.refresh();
    expect(devices.selected?.id).toBe('avd:Pix');
  });
});

describe('project trust', () => {
  it('blocks tasks and the SDK path of a project until it is trusted, and is remembered', async () => {
    const project = useProjectStore();
    const devices = useDevicesStore();
    await project.restore();
    await project.open('/A');
    expect(useTasksStore().blockedReason('build')).toContain('доверяете');
    await devices.refresh();
    expect(listDevices).toHaveBeenLastCalledWith(null);

    project.trust();
    expect(useTasksStore().blockedReason('build')).toBeNull();
    await devices.refresh();
    expect(listDevices).toHaveBeenLastCalledWith('/A');

    setActivePinia(createPinia());
    await useProjectStore().restore();
    expect(useProjectStore().trusted).toBe(true);
    await useProjectStore().open('/B');
    expect(useProjectStore().trusted).toBe(false);
  });

  it('trusts the project in use when upgrading from a version without the question', async () => {
    mocks.settings.set('lastProject', '/A');
    await useProjectStore().restore();
    expect(useProjectStore().trusted).toBe(true);
  });

  it('lists devices again when trust is given while a list is loading', async () => {
    const project = useProjectStore();
    await project.open('/A');
    const pending = useDevicesStore().refresh();
    project.trust();
    await pending;
    expect(listDevices.mock.calls.map((c) => c[0])).toEqual([null, '/A']);
  });
});
