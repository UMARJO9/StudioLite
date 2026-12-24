// Switching projects while requests of the previous one are still in flight.
import { createPinia, setActivePinia } from 'pinia';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChatRunResult, TaskEvent } from '../api';

const mocks = vi.hoisted(() => ({
  files: new Map<string, Map<string, unknown>>(),
  /** Lets a test hold back reading stored values. */
  readGate: Promise.resolve() as Promise<void>,
  api: {} as Record<string, unknown>,
}));

vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/plugin-store', () => ({
  LazyStore: class {
    data: Map<string, unknown>;
    constructor(name: string) {
      this.data = mocks.files.get(name) ?? new Map();
      mocks.files.set(name, this.data);
    }
    async get(key: string) {
      const value = structuredClone(this.data.get(key));
      await mocks.readGate;
      return value;
    }
    async set(key: string, value: unknown) {
      this.data.set(key, JSON.parse(JSON.stringify(value)));
    }
  },
}));
vi.mock('../api', () => ({ api: mocks.api }));

import { useChatsStore, type Chat } from './chats';
import { useGitStore } from './git';
import { useProjectStore } from './project';
import { useTreeStore } from './tree';

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}
const flush = () => new Promise((r) => setTimeout(r, 0));

const SESSION = 'e985accf-53a1-4cdd-b510-2790be8872d6';
const storedChats = (path: string) => mocks.files.get('chats.json')!.get(path) as Chat[];
const chat = (id: string, sessionId: string | null = null): Chat => ({
  id,
  title: id,
  sessionId,
  access: 'auto',
  model: null,
  effort: 'medium',
  createdAt: 1,
  updatedAt: 1,
  items: [{ id: 1, kind: 'user', text: 'hello' }],
});
const line = (data: unknown): TaskEvent => ({
  type: 'lines',
  lines: [{ stream: 'stdout', text: JSON.stringify(data) }],
});

beforeEach(() => {
  setActivePinia(createPinia());
  mocks.readGate = Promise.resolve();
  for (const data of mocks.files.values()) data.clear();
  Object.assign(mocks.api, {
    openProject: async (path: string) => ({
      path,
      name: path,
      hasGradlew: true,
      isGitRepo: true,
      gitRoot: path,
      gitAvailable: true,
    }),
    readDir: async (project: string) => [{ name: project, path: project + '/f', isDir: false }],
    gitBranch: async () => 'main',
    gitStatus: async () => [],
    gitLog: async (project: string) => [{ hash: project, parents: [] }],
    chatCheck: async () => '/bin/agent',
    chatStop: async () => true,
  });
});

describe('tree and git log', () => {
  it('load the new project while the old one is still loading', async () => {
    const project = useProjectStore();
    const tree = useTreeStore();
    const git = useGitStore();
    const oldDir = deferred<unknown>();
    const oldLog = deferred<unknown>();
    const newLog = deferred<unknown>();
    const { readDir } = mocks.api as { readDir: (p: string) => Promise<unknown> };
    mocks.api.readDir = (p: string) => (p === '/A' ? oldDir.promise : readDir(p));
    mocks.api.gitLog = (p: string) => (p === '/A' ? oldLog.promise : newLog.promise);

    await project.open('/A');
    const old = [tree.refresh(), git.refreshLog()];
    await project.open('/B');
    tree.reset();
    git.reset();
    await tree.refresh();
    const pending = git.refreshLog();
    expect(tree.rows.map((r) => r.entry.name)).toEqual(['/B']);

    // The old answers arrive late: they are dropped and don't end the new request.
    oldDir.resolve([{ name: 'old', path: '/A/old', isDir: false }]);
    oldLog.resolve([{ hash: 'old', parents: [] }]);
    await Promise.all(old);
    expect(git.commits).toEqual([]);
    expect(git.logLoading).toBe(true);

    newLog.resolve([{ hash: 'new', parents: [] }]);
    await pending;
    expect(git.commits.map((c) => c.hash)).toEqual(['new']);
    expect(git.logLoading).toBe(false);
    expect(tree.rows.map((r) => r.entry.name)).toEqual(['/B']);
  });
});

describe('chats', () => {
  async function startAnswer() {
    const files = mocks.files.get('chats.json')!;
    files.set('/A', [chat('a')]);
    files.set('/B', [chat('b', SESSION)]);
    const answer = deferred<ChatRunResult>();
    let emit!: (e: TaskEvent) => void;
    mocks.api.chatSend = (_: unknown, onEvent: (e: TaskEvent) => void) => {
      emit = onEvent;
      return answer.promise;
    };
    const project = useProjectStore();
    const chats = useChatsStore();
    await chats.setCommand('agent');
    await project.open('/A');
    project.trust();
    await chats.loadFor('/A');
    const sending = chats.send('a', 'question');
    emit(line({ type: 'system', subtype: 'init', session_id: SESSION }));
    const stop = async () => {
      answer.resolve({ exitCode: null, cancelled: true, durationMs: 1 });
      await sending;
    };
    return { project, chats, emit, stop };
  }

  it('save the session id as soon as it is known', async () => {
    const { stop } = await startAnswer();
    expect(storedChats('/A')[0].sessionId).toBe(SESSION);
    await stop();
  });

  it('keep both histories when an answer ends while the new project is being read', async () => {
    const { project, chats, emit, stop } = await startAnswer();
    const gate = deferred<void>();
    mocks.readGate = gate.promise;
    await project.open('/B');
    const loading = chats.loadFor('/B');
    emit(
      line({
        type: 'stream_event',
        event: { type: 'content_block_delta', delta: { type: 'text_delta', text: 'partial' } },
      }),
    );
    await stop();
    await flush();
    expect(storedChats('/B').map((c) => c.id)).toEqual(['b']);

    gate.resolve();
    await loading;
    expect(chats.chats.map((c) => c.id)).toEqual(['b']);
    expect(storedChats('/A')[0].items.map((i) => i.text)).toEqual([
      'hello',
      'question',
      'partial',
      'Ответ остановлен.',
    ]);

    await chats.loadFor('/A');
    expect(chats.chats[0].items).toHaveLength(4);
  });

  it('do not overwrite stored chats that could not be read', async () => {
    const files = mocks.files.get('chats.json')!;
    files.set('/A', [chat('a')]);
    mocks.readGate = Promise.reject(new Error('boom'));
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const chats = useChatsStore();
    await chats.loadFor('/A');
    chats.create();
    chats.remove(chats.chats[0].id);
    await flush();
    expect(storedChats('/A').map((c) => c.id)).toEqual(['a']);
  });

  it('keep a chat created while the stored ones are being read', async () => {
    mocks.files.get('chats.json')!.set('/A', [chat('a')]);
    const gate = deferred<void>();
    mocks.readGate = gate.promise;
    const chats = useChatsStore();
    const loading = chats.loadFor('/A');
    chats.create();
    gate.resolve();
    await loading;
    expect(chats.chats).toHaveLength(2);
  });
});
