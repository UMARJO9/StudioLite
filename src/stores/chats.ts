import { acceptHMRUpdate, defineStore } from 'pinia';
import { computed, reactive, ref } from 'vue';
import { LazyStore } from '@tauri-apps/plugin-store';
import { api, type ChatAccess, type ChatEffort, type TaskEvent } from '../api';
import type { PreparedImage } from '../utils/images';
import { interpretChatLine, type ChatItemData, type ChatUpdate } from '../utils/chatProtocol';
import { errorMessage } from '../utils/errors';
import { loadSetting, saveSetting, type ChatModel } from '../utils/persist';
import { useGitStore } from './git';
import { useProjectStore } from './project';
import { useToastsStore } from './toasts';
import { useTreeStore } from './tree';
import { NO_TAB, useViewerStore } from './viewer';

export interface ChatItem extends ChatItemData {
  id: number;
}

export interface Chat {
  id: string;
  title: string;
  /** Session reported by the CLI; passing it back continues the conversation. */
  sessionId: string | null;
  access: ChatAccess;
  /** Id from the local model list; null means the program's default model. */
  model: string | null;
  effort: ChatEffort;
  createdAt: number;
  updatedAt: number;
  items: ChatItem[];
}

/** State that only exists while the app runs. */
interface ChatRuntime {
  running: boolean;
  stopping: boolean;
  /** Text of the answer being received right now. */
  streaming: string;
  /** Unsent message. Kept here so it survives switching to another tab and back. */
  draft: string;
  /** Pictures waiting to be sent with the next message. */
  attachments: PreparedImage[];
}

const NEW_CHAT_TITLE = 'Новый чат';
const MAX_TITLE_LENGTH = 60;
const MAX_STORED_CHATS = 100;
const MAX_STORED_ITEMS = 400;
const TAB_PREFIX = 'chat:';

/** Chats are kept per project in their own file, apart from the small settings file. */
const storage = new LazyStore('chats.json');

export const chatTabId = (chatId: string) => TAB_PREFIX + chatId;

export const useChatsStore = defineStore('chats', () => {
  const project = useProjectStore();
  const viewer = useViewerStore();
  const toasts = useToastsStore();

  /**
   * Chats of every project opened in this session, by project path. A list stays here after
   * switching away, so an answer that ends later still lands in, and is saved to, its own project.
   */
  const byProject = reactive(new Map<string, Chat[]>());
  const currentPath = ref<string | null>(null);
  const chats = computed<Chat[]>(() =>
    currentPath.value === null ? [] : (byProject.get(currentPath.value) ?? []),
  );
  const runtime = reactive<Record<string, ChatRuntime>>({});
  /** Chats shown as tabs, in tab order. */
  const openIds = ref<string[]>([]);
  let nextItemId = 1;
  /** Projects whose stored chats have been read. Others must not be saved: it would erase them. */
  const loaded = new Set<string>();
  const loading = new Set<string>();

  /** Name or path of the chat program (a local setting), and where it was found. */
  const command = ref('');
  const commandPath = ref<string | null>(null);
  const commandError = ref<string | null>(null);
  /** Models to choose from, besides "default". Edited in the panel's settings. */
  const models = ref<ChatModel[]>([]);

  const byRecency = (list: Chat[]) => [...list].sort((a, b) => b.updatedAt - a.updatedAt);
  const sorted = computed(() => byRecency(chats.value));
  const openChats = computed(() =>
    openIds.value.map((id) => chats.value.find((c) => c.id === id)).filter((c): c is Chat => !!c),
  );
  const activeChat = computed(() =>
    viewer.active.startsWith(TAB_PREFIX)
      ? (chats.value.find((c) => chatTabId(c.id) === viewer.active) ?? null)
      : null,
  );
  const isConfigured = computed(() => commandPath.value !== null);
  /** Why a message can't be sent, or null if it can. */
  const blockedReason = computed(() => {
    if (!project.trusted) return 'Сначала подтвердите, что доверяете проекту';
    if (!isConfigured.value) return 'Сначала укажите программу чата в панели «Чаты»';
    return null;
  });

  function runtimeOf(id: string): ChatRuntime {
    runtime[id] ??= {
      running: false,
      stopping: false,
      streaming: '',
      draft: '',
      attachments: [],
    };
    return runtime[id];
  }

  // --- persistence ----------------------------------------------------------

  function save(path: string | null = currentPath.value) {
    if (path === null || !loaded.has(path)) return;
    const data = byRecency(byProject.get(path) ?? [])
      .slice(0, MAX_STORED_CHATS)
      // An untouched "new chat" is not worth keeping.
      .filter((chat) => chat.items.length > 0)
      .map((chat) => ({ ...chat, items: chat.items.slice(-MAX_STORED_ITEMS) }));
    storage.set(path, data).catch((e) => console.warn('chats: save failed', e));
  }

  async function loadFor(projectPath: string | null): Promise<void> {
    // Answers still arriving belong to the previous project; stop them.
    for (const chat of chats.value) {
      if (runtime[chat.id]?.running) void api.chatStop(chat.id).catch(() => undefined);
    }
    openIds.value = [];
    currentPath.value = projectPath;
    if (projectPath === null || loaded.has(projectPath) || loading.has(projectPath)) return;
    if (!byProject.has(projectPath)) byProject.set(projectPath, []);
    loading.add(projectPath);
    try {
      const stored = (await storage.get<Chat[]>(projectPath)) ?? [];
      for (const chat of stored) {
        for (const item of chat.items) nextItemId = Math.max(nextItemId, item.id + 1);
      }
      byProject.set(projectPath, [
        // Chats saved by an older version lack the newer fields.
        ...stored.map((chat) => ({
          ...chat,
          model: chat.model ?? null,
          effort: chat.effort ?? 'medium',
        })),
        // Chats started while the stored ones were being read.
        ...(byProject.get(projectPath) ?? []),
      ]);
      loaded.add(projectPath);
    } catch (e) {
      toasts.error(e, 'Чаты');
    } finally {
      loading.delete(projectPath);
    }
  }

  // --- chat program ---------------------------------------------------------

  async function setCommand(value: string, opts: { notify?: boolean } = {}): Promise<boolean> {
    command.value = value.trim();
    saveSetting('chatCommand', command.value);
    if (!command.value) {
      commandPath.value = null;
      commandError.value = null;
      return false;
    }
    try {
      commandPath.value = await api.chatCheck(command.value);
      commandError.value = null;
      if (opts.notify) toasts.success(`Программа чата найдена: ${commandPath.value}`);
      return true;
    } catch (e) {
      commandPath.value = null;
      commandError.value = errorMessage(e);
      return false;
    }
  }

  function setModels(list: ChatModel[]) {
    models.value = list;
    saveSetting('chatModels', list);
  }

  async function restore(): Promise<void> {
    const [saved, savedModels] = await Promise.all([
      loadSetting('chatCommand'),
      loadSetting('chatModels'),
    ]);
    if (Array.isArray(savedModels)) models.value = savedModels;
    if (saved) await setCommand(saved);
  }

  // --- tabs -----------------------------------------------------------------

  function openTab(id: string) {
    if (!openIds.value.includes(id)) openIds.value.push(id);
    viewer.active = chatTabId(id);
  }

  function closeTab(id: string) {
    const index = openIds.value.indexOf(id);
    if (index === -1) return;
    openIds.value.splice(index, 1);
    if (viewer.active === chatTabId(id)) {
      const neighbour = openIds.value[index] ?? openIds.value[index - 1];
      viewer.active = neighbour ? chatTabId(neighbour) : NO_TAB;
    }
  }

  /** For the toolbar button: go to an unused chat if there is one, otherwise start a new one. */
  function openNew(): void {
    if (!isConfigured.value) {
      toasts.warning('Сначала укажите программу чата в панели «Чаты» (шестерёнка)');
      return;
    }
    const unused = chats.value.find((c) => c.items.length === 0);
    if (unused) openTab(unused.id);
    else create();
  }

  function create(): void {
    const list = currentPath.value === null ? undefined : byProject.get(currentPath.value);
    if (!list) return;
    const now = Date.now();
    const chat: Chat = {
      id: crypto.randomUUID(),
      title: NEW_CHAT_TITLE,
      sessionId: null,
      access: 'auto',
      // A new chat starts with the settings of the most recent one.
      model: sorted.value[0]?.model ?? null,
      effort: sorted.value[0]?.effort ?? 'medium',
      createdAt: now,
      updatedAt: now,
      items: [],
    };
    list.push(chat);
    openTab(chat.id);
  }

  /** Removes the chat from StudioLite's list. The CLI keeps its own copy of the session. */
  function remove(id: string) {
    if (runtime[id]?.running) void api.chatStop(id).catch(() => undefined);
    closeTab(id);
    if (currentPath.value !== null) {
      byProject.set(
        currentPath.value,
        chats.value.filter((c) => c.id !== id),
      );
    }
    delete runtime[id];
    save();
  }

  function update(id: string, changes: Partial<Pick<Chat, 'access' | 'model' | 'effort'>>) {
    const chat = chats.value.find((c) => c.id === id);
    if (!chat) return;
    Object.assign(chat, changes);
    save();
  }

  // --- messaging ------------------------------------------------------------

  function addItem(chat: Chat, item: ChatItemData) {
    chat.items.push({ ...item, id: nextItemId++ });
    chat.updatedAt = Date.now();
  }

  async function send(id: string, text: string, images: PreparedImage[] = []): Promise<void> {
    const chat = chats.value.find((c) => c.id === id);
    const projectPath = currentPath.value;
    const prompt = text.trim();
    if (!chat || !projectPath || (!prompt && !images.length)) return;
    const rt = runtimeOf(id);
    if (rt.running) return;
    if (blockedReason.value) {
      toasts.warning(blockedReason.value);
      return;
    }

    if (chat.items.length === 0) {
      const firstLine = prompt.split('\n')[0] || 'Изображение';
      chat.title =
        firstLine.length > MAX_TITLE_LENGTH
          ? firstLine.slice(0, MAX_TITLE_LENGTH - 1) + '…'
          : firstLine;
    }
    addItem(chat, {
      kind: 'user',
      text: prompt,
      // Only the small previews are kept in the history, not the full pictures.
      ...(images.length ? { images: images.map((image) => image.preview) } : {}),
    });
    rt.running = true;
    rt.stopping = false;
    rt.streaming = '';
    save(projectPath);

    let finished = false;
    const stderr: string[] = [];

    const apply = (update: ChatUpdate) => {
      switch (update.type) {
        case 'session':
          // Saved at once: without it an interrupted conversation could not be continued.
          if (chat.sessionId !== update.id) {
            chat.sessionId = update.id;
            save(projectPath);
          }
          break;
        case 'streamReset':
          rt.streaming = '';
          break;
        case 'streamDelta':
          rt.streaming += update.text;
          break;
        case 'item':
          addItem(chat, update.item);
          break;
        case 'done':
          finished = true;
          break;
      }
    };
    const onEvent = (event: TaskEvent) => {
      if (event.type !== 'lines') return;
      for (const line of event.lines) {
        if (line.stream === 'stdout') interpretChatLine(line.text).forEach(apply);
        else if (line.text.trim()) stderr.push(line.text);
      }
    };

    try {
      const result = await api.chatSend(
        {
          project: projectPath,
          chatId: id,
          command: command.value,
          prompt,
          images: images.map(({ mediaType, data }) => ({ mediaType, data })),
          sessionId: chat.sessionId,
          access: chat.access,
          model: chat.model,
          effort: chat.effort,
        },
        onEvent,
      );
      if (result.cancelled) {
        // Keep what had already been written when Stop was pressed.
        if (rt.streaming.trim()) addItem(chat, { kind: 'assistant', text: rt.streaming });
        addItem(chat, { kind: 'info', text: 'Ответ остановлен.' });
      } else if (!finished) {
        const details = stderr.slice(-8).join('\n');
        addItem(chat, {
          kind: 'error',
          text: details || `Программа чата завершилась с кодом ${result.exitCode ?? '?'} без ответа.`,
        });
      }
    } catch (e) {
      addItem(chat, { kind: 'error', text: errorMessage(e) });
      toasts.error(e, 'Чат');
    } finally {
      rt.running = false;
      rt.stopping = false;
      rt.streaming = '';
      save(projectPath);
    }

    // The agent may have changed files in the project.
    if (project.path === projectPath) {
      await Promise.all([
        useGitStore().refreshStatus(),
        useTreeStore().refresh(),
        viewer.reloadActive(),
      ]);
    }
  }

  async function stop(id: string): Promise<void> {
    const rt = runtime[id];
    if (!rt?.running || rt.stopping) return;
    rt.stopping = true;
    try {
      await api.chatStop(id);
    } catch (e) {
      rt.stopping = false;
      toasts.error(e, 'Чат');
    }
  }

  return {
    chats,
    sorted,
    openChats,
    activeChat,
    command,
    commandPath,
    commandError,
    isConfigured,
    blockedReason,
    models,
    setModels,
    runtimeOf,
    loadFor,
    restore,
    setCommand,
    openTab,
    closeTab,
    create,
    openNew,
    remove,
    update,
    send,
    stop,
  };
});

// Without this, editing the store during development leaves the old instance in use.
if (import.meta.hot) import.meta.hot.accept(acceptHMRUpdate(useChatsStore, import.meta.hot));
