import { waitForAgentApproval,resolveAgentApproval } from '../services/agentApprovals';
import { study, type Collection } from '../services/study';
import { AgentReview } from './study/AgentReview';
import { runAgentTurn } from '../services/agentRunner';
import { needsAgent } from '../utils/agentIntent';
import { useDocumentImports } from './DocumentImports';
import { mergeAgentContext } from '../services/agentContext';
import React, { useState, useRef, useEffect, useCallback } from 'react';
import {
  Sparkles, Send, Loader2, RefreshCw, FileText,
  BookOpen, Link2, Hash, AlertTriangle, Search, ShieldCheck, Undo2, Eye, Check, X,
  ChevronDown, ChevronUp, History, Plus, Pencil, Trash2, ExternalLink
} from 'lucide-react';
import ReactMarkdown from 'react-markdown';
import { NoteFile, OmniRouteConfig } from '../types';
import { summarizeNote, suggestConnections, suggestMetadata, sendChatMessage, sendChatMessageWithRetrieval } from '../services/apiService';
import { CHAT_COLLAPSE_THRESHOLD } from '../services/knowledge';
import { buildAgentSystemPrompt, buildChatSystemPrompt } from '../services/systemMessages';
import { knowledge } from '../services/knowledge';
import { traceRuntime } from '../services/traceRuntime';
import type { AgentToolDefinition, ChatLibrarySession, Citation, RetrievedBlock } from '../services/knowledge';
import { useChatLibrary } from '../services/chatLibrary';
import { useDialog } from './DialogProvider';
import { createErrorDetails, createUserErrorDetails, ErrorDetails } from '../utils/errors';
import { PromptBar } from './ui/PromptBar';
import { useRequestActivity } from './ui/useRequestActivity';
import { AiStatusLine } from './ui/AiStatusLine';
import type { ChatModelPicker } from './study/SharedChat';
import { ResearchPanel } from './research/ResearchPanel';
import './research/search-control.css';
import './AISidebar.css';

interface AISidebarProps {
  vaultPath?:string;
  note: NoteFile | null;
  allNotes: NoteFile[];
  config: OmniRouteConfig;
  onOpenSettings: () => void;
  onInsertText: (text: string) => void;
  onOpenSource?: (source: Citation) => Promise<void>;
  /** Vault mutated by an approved/undone agent edit — refresh list + graph.
   *  Receives the affected absolute path when the tool result carries one. */
  onVaultChanged?: (affectedPath?: string) => void;
  /** Open a library session pushed from elsewhere (Notebook deep-link). */
  openRequest?: { sessionId: string; ts: number } | null;
  onOpenRequestConsumed?: () => void;
  /** Continue an AI assistant session in Notebook (App seeds a backend session). */
  onOpenInNotebook?: (entry: ChatLibrarySession) => void;
  /** Model chooser wired to the app's provider/route configuration. */
  modelPicker?: ChatModelPicker;
}

interface ChatMessage {
  role: 'user' | 'assistant';
  content: string;
  citations?: Citation[];
  degraded?: string | null;
  retrievedBlocks?: RetrievedBlock[];
}

/**
 * Assistant bubble content: responses longer than CHAT_COLLAPSE_THRESHOLD
 * start collapsed behind a "View response" toggle so long replies don't
 * flood the chat. The preview is a plain-text snippet; the full markdown
 * only renders when expanded, so formatting can never break mid-collapse.
 */
const AssistantMessage: React.FC<{ content: string }> = ({ content }) => {
  const [expanded, setExpanded] = useState(false);
  if (content.length <= CHAT_COLLAPSE_THRESHOLD) {
    return <ReactMarkdown>{content}</ReactMarkdown>;
  }
  return (
    <div className="min-w-0">
      {expanded
        ? <ReactMarkdown>{content}</ReactMarkdown>
        : <span className="whitespace-pre-wrap break-words">{content.slice(0, CHAT_COLLAPSE_THRESHOLD)}…</span>}
      <button
        type="button"
        onClick={() => setExpanded((v) => !v)}
        aria-expanded={expanded}
        className="mt-1.5 inline-flex items-center gap-1 text-xs font-semibold text-[var(--nb-focus)] hover:text-[var(--nb-focus)] transition-colors cursor-pointer"
      >
        {expanded ? <ChevronUp className="w-3 h-3" /> : <ChevronDown className="w-3 h-3" />}
        {expanded ? 'Show less' : `View response (${content.length} chars)`}
      </button>
    </div>
  );
};

const fmtChatDate = (epochSeconds: number) => {
  try {
    return new Date(epochSeconds * 1000).toLocaleString(undefined, {
      month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit',
    });
  } catch { return ''; }
};

/**
 * Shared chat library: every AI assistant + Notebook conversation in this vault.
 * Notebook rows are linked entries kept in sync by the Notebook view;
 * opening one loads its mirrored transcript (synced on demand there).
 */
const ChatLibraryPanel: React.FC<{
  activeId: string | null;
  onOpen: (entry: ChatLibrarySession) => void;
  onNew: () => void;
  onDeleted: (id: string) => void;
  onOpenInNotebook?: (entry: ChatLibrarySession) => void;
}> = ({ activeId, onOpen, onNew, onDeleted, onOpenInNotebook }) => {
  const library = useChatLibrary();
  const dialogs = useDialog();

  const renameEntry = async (entry: ChatLibrarySession) => {
    const name = await dialogs.prompt('Chat title', { title: 'Rename chat', initialValue: entry.title });
    if (name?.trim() && name.trim() !== entry.title) {
      try { await library.rename(entry.id, name.trim()); }
      catch (e) { console.error('Rename chat failed:', e); }
    }
  };

  const deleteEntry = async (entry: ChatLibrarySession) => {
    const ok = await dialogs.confirm(`Delete "${entry.title}" and its history? This cannot be undone.`, { title: 'Delete chat', confirmLabel: 'Delete', danger: true });
    if (!ok) return;
    try {
      if (entry.origin === 'notebook' && entry.notebookSessionId) {
        // Linked entries mirror the backend: removing the link only detaches
        // it from the library, the Notebook session itself is untouched.
        await library.unlinkNotebook(entry.notebookSessionId);
      } else {
        await library.remove(entry.id);
      }
      onDeleted(entry.id);
    } catch (e) { console.error('Delete chat failed:', e); }
  };

  return (
    <div className="flex flex-col gap-2 min-h-0">
      <div className="flex items-center gap-2">
        <input
          value={library.search}
          onChange={(e) => library.setSearch(e.target.value)}
          placeholder="Search chats…"
          aria-label="Search chats"
          className="min-w-0 flex-1 bg-[var(--nb-card)] border border-border focus:border-[var(--nb-border)] text-xs rounded-xl px-3 py-1.5 text-[var(--nb-secondary)] focus:outline-none transition-colors"
        />
        <button
          type="button"
          onClick={onNew}
          title="Start a new chat"
          className="shrink-0 inline-flex items-center gap-1 text-xs font-semibold px-2 py-1.5 rounded-lg bg-[var(--nb-card)] border border-[var(--nb-border)] text-[var(--nb-secondary)] hover:bg-[var(--nb-card)] transition-colors cursor-pointer"
        >
          <Plus className="w-3 h-3" /> New
        </button>
      </div>
      <div className="flex items-center gap-1">
        {([['all', 'All'], ['copilot', 'AI assistant'], ['notebook', 'Notebook']] as const).map(([key, label]) => {
          const active = (library.originFilter ?? 'all') === key;
          return (
            <button
              key={key}
              type="button"
              onClick={() => library.setOriginFilter(key === 'all' ? null : key)}
              aria-pressed={active}
              className={`text-xs font-semibold px-2 py-1 rounded-full border transition-colors cursor-pointer ${active ? 'bg-brand-500/10 text-[var(--nb-focus)] border-brand-500/40' : 'text-[var(--nb-secondary)] border-[var(--nb-border)] hover:text-[var(--nb-secondary)]'}`}
            >
              {label}
            </button>
          );
        })}
        {library.loading && <span className="text-xs text-[var(--nb-secondary)] ml-auto">Loading…</span>}
      </div>
      <div className="flex flex-col gap-1.5 overflow-y-auto min-h-0">
        {!library.sessions.length && !library.loading && (
          <p className="text-xs text-[var(--nb-secondary)] text-center py-6">
            {library.search ? 'No chats match your search.' : 'No chats yet. New conversations appear here automatically.'}
          </p>
        )}
        {library.sessions.map((s) => {
          const isActive = s.id === activeId;
          return (
            <div
              key={s.id}
              className={`group flex items-center gap-1 rounded-xl border px-2.5 py-2 transition-colors ${isActive ? 'bg-brand-500/10 border-brand-500/40' : 'bg-[var(--nb-card)] border-[var(--nb-border)] hover:border-[var(--nb-border)]'}`}
            >
              <button type="button" onClick={() => onOpen(s)} className="flex-1 min-w-0 text-left cursor-pointer" title={`Open "${s.title}"`}>
                <div className="text-xs font-medium text-[var(--nb-secondary)] truncate">{s.title}</div>
                <div className="flex items-center gap-1.5 mt-0.5 text-xs text-[var(--nb-secondary)]">
                  <span className={`font-bold uppercase tracking-wide ${s.origin === 'notebook' ? 'text-violet-300/90' : 'text-[var(--nb-focus)]'}`}>
                    {s.origin === 'notebook' ? 'Notebook' : 'AI assistant'}
                  </span>
                  <span>·</span><span>{s.messageCount} msgs</span>
                  <span>·</span><span>{fmtChatDate(s.updatedAt)}</span>
                </div>
              </button>
              {s.origin === 'copilot' && onOpenInNotebook && (
                <button
                  type="button"
                  onClick={() => onOpenInNotebook(s)}
                  title="Continue in Notebook"
                  aria-label={`Continue "${s.title}" in Notebook`}
                  className="shrink-0 p-1.5 text-[var(--nb-secondary)] hover:text-[var(--nb-focus)] hover:bg-[var(--nb-card)] rounded-lg transition-colors cursor-pointer"
                >
                  <ExternalLink className="w-3.5 h-3.5" />
                </button>
              )}
              <button
                type="button"
                onClick={() => void renameEntry(s)}
                title="Rename chat"
                aria-label={`Rename "${s.title}"`}
                className="shrink-0 p-1.5 text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)] hover:bg-[var(--nb-card)] rounded-lg transition-colors cursor-pointer"
              >
                <Pencil className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                onClick={() => void deleteEntry(s)}
                title={s.origin === 'notebook' ? 'Remove from library (Notebook session is kept)' : 'Delete chat'}
                aria-label={`Delete "${s.title}"`}
                className="shrink-0 p-1.5 text-[var(--nb-secondary)] hover:text-rose-400 hover:bg-[var(--nb-card)] rounded-lg transition-colors cursor-pointer"
              >
                <Trash2 className="w-3.5 h-3.5" />
              </button>
            </div>
          );
        })}
      </div>
    </div>
  );
};

export const AISidebar: React.FC<AISidebarProps> = ({
  note,
  allNotes,
  config,
  onOpenSettings,
  onInsertText,
  onOpenSource,
  onVaultChanged,
  openRequest,
  onOpenRequestConsumed,
  onOpenInNotebook,
  modelPicker:defaultModelPicker, vaultPath,
}) => {
  const documentImports = useDocumentImports();
  const dialogs = useDialog();
  const library = useChatLibrary();
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [inputValue, setInputValue] = useState('');
  const [isLoading, setIsLoading] = useState(false);
  // High-level processing phase for the thinking indicator, set from the real
  // request/tool lifecycle (never a timer). Cleared when a request settles.
  const {phase,setPhase,activity,settle}=useRequestActivity();
  const [webEnabled, setWebEnabled] = useState(false);
  const [discoverMode, setDiscoverMode] = useState(false);
  const [searchMenu, setSearchMenu] = useState(false);
  const searchMenuRoot = useRef<HTMLDivElement>(null);
  const searchMenuTrigger = useRef<HTMLButtonElement>(null);
  const searchMenuBody = useRef<HTMLDivElement>(null);
  const [researchRun, setResearchRun] = useState<{ key: number; query: string } | null>(null);
  const [researchCollections, setResearchCollections] = useState<Collection[] | undefined>(undefined);
  const [researchLibraryError, setResearchLibraryError] = useState('');
  useEffect(() => {
    if (!searchMenu) return;
    const outside = (event: PointerEvent) => {
      if (!searchMenuRoot.current?.contains(event.target as Node)) setSearchMenu(false);
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        setSearchMenu(false);
        searchMenuTrigger.current?.focus();
        return;
      }
      const items = Array.from(searchMenuBody.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemcheckbox"]:not(:disabled), [role="menuitem"]:not(:disabled)') ?? []);
      if (!items.length) return;
      const index = items.indexOf(document.activeElement as HTMLButtonElement);
      let next: number | undefined;
      if (event.key === 'ArrowDown') next = (index + 1) % items.length;
      if (event.key === 'ArrowUp') next = (index - 1 + items.length) % items.length;
      if (event.key === 'Home') next = 0;
      if (event.key === 'End') next = items.length - 1;
      if (next !== undefined) { event.preventDefault(); items[next]?.focus(); }
    };
    document.addEventListener('pointerdown', outside);
    document.addEventListener('keydown', keydown);
    requestAnimationFrame(() => searchMenuBody.current?.querySelector<HTMLButtonElement>('[role="menuitemcheckbox"]')?.focus());
    return () => { document.removeEventListener('pointerdown', outside); document.removeEventListener('keydown', keydown); };
  }, [searchMenu]);
  const chooseSearchOption = (apply: () => void) => {
    apply();
    setSearchMenu(false);
    requestAnimationFrame(() => searchMenuTrigger.current?.focus());
  };
  const [error, setError] = useState<ErrorDetails | null>(null);
  const [agentMode, setAgentMode] = useState(false);
  const [agentPrompt, setAgentPrompt] = useState<string | null>(null);
  const agentDialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (!agentPrompt) return;
    const previous = document.activeElement as HTMLElement | null;
    agentDialog.current?.showModal();
    return () => { agentDialog.current?.close(); previous?.focus(); };
  }, [agentPrompt]);
  const [view, setView] = useState<'chat' | 'library'>('chat');
  // Active library session backing this chat. Null = ephemeral draft that
  // becomes a persisted session on its first message.
  const [librarySessionId, setLibrarySessionId] = useState<string | null>(null);
  const [selectedProvider,setSelectedProvider]=useState<string|null>(null);
  const providerRef=useRef<string|null>(null);providerRef.current=selectedProvider;
  const modelPicker=defaultModelPicker?{...defaultModelPicker,value:selectedProvider??defaultModelPicker.value,onChange:async(value:string)=>{if(vaultPath&&librarySessionId)await study.request(vaultPath,'setChatProvider',{id:librarySessionId,providerId:value});setSelectedProvider(value);}}:undefined;
  const [autoApprove,setAutoApprove]=useState(false);const autoApproveRef=useRef(false);autoApproveRef.current=autoApprove;
  const approvalController=useRef(new AbortController());
  useEffect(()=>()=>approvalController.current.abort(),[]);
  const librarySessionIdRef = useRef<string | null>(null);
  const persistedCount = useRef(0);
  const persistenceQueue = useRef(Promise.resolve());
  const persistenceTarget = useRef<{ id: string | null }>({ id: null });
  const cancelledRequest=useRef(false);
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);

  const serializeMeta = (m: ChatMessage): string | null => {
    const meta: Record<string, unknown> = {};
    if (m.citations?.length) meta.citations = m.citations;
    if (m.degraded) meta.degraded = m.degraded;
    return Object.keys(meta).length ? JSON.stringify(meta) : null;
  };

  // Persist every posted turn to the shared chat library. Centralized here so
  // chat, agent, search and quick-action paths all persist identically: only
  // the delta since the last sync is appended, and a shorter list means the
  // chat was replaced (session opened / new chat) and only re-anchors.
  useEffect(() => {
    if (messages.length < persistedCount.current) {
      persistedCount.current = messages.length;
      return;
    }
    if (messages.length === persistedCount.current) return;
    const delta = messages.slice(persistedCount.current);
    persistedCount.current = messages.length;
    const target = persistenceTarget.current;
    persistenceQueue.current = persistenceQueue.current.then(async () => {
      if (!mounted.current) return;
      try {
        let sid = target.id;
        if (!sid) {
          const firstUser = messages.find((m) => m.role === 'user');
          const title = (firstUser?.content ?? 'Conversation').slice(0, 60);
          const row = await library.create(title, 'copilot');
          sid = row.id;
          target.id = sid;
          if (mounted.current && persistenceTarget.current === target) {
            librarySessionIdRef.current = sid;
            setLibrarySessionId(sid);
            if(vaultPath){const providerId=providerRef.current??defaultModelPicker?.value??'';await study.request(vaultPath,'setChatProvider',{id:sid,providerId});setSelectedProvider(providerId);}
          }
        }
        for (const m of delta) {
          if (!mounted.current) return;
          await library.append(sid, m.role, m.content, serializeMeta(m));
        }
      } catch (e) {
        showError(e, 'Chat could not be saved. Keep this conversation open and retry.');
      }
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [messages]);

  const openLibrarySession = useCallback(async (entry: ChatLibrarySession) => {
    approvalController.current.abort();setAutoApprove(false);
    if(vaultPath){const detail=await study.request<{providerId?:string}>(vaultPath,'chat',{id:entry.id});setSelectedProvider(detail.providerId??null);}
    const rows = await library.loadMessages(entry.id);
    if (!rows.length && entry.origin === 'notebook') {
      setError(createUserErrorDetails('No synced transcript yet for this Notebook chat. Open it in Notebook (or press “Continue in AI assistant” there) to sync it here.'));
    }
    persistedCount.current = rows.length;
    persistenceTarget.current = {id: entry.id};
    librarySessionIdRef.current = entry.id;
    setLibrarySessionId(entry.id);
    setMessages(
      rows.map((r) => {
        let citations: Citation[] | undefined;
        let degraded: string | null = null;
        try {
          const meta = r.metadata ? JSON.parse(r.metadata) : null;
          if (Array.isArray(meta?.citations)) citations = meta.citations;
          if (typeof meta?.degraded === 'string') degraded = meta.degraded;
        } catch { /* untyped legacy metadata */ }
        return { role: r.role, content: r.content, citations, degraded } as ChatMessage;
      }),
    );
    setView('chat');
  }, [library]);

  const startNewChat = useCallback(() => {
    approvalController.current.abort();setAutoApprove(false);setSelectedProvider(null);
    persistenceTarget.current = {id: null};
    librarySessionIdRef.current = null;
    setLibrarySessionId(null);
    setMessages([]);
  }, []);

  // Deep-link from the Notebook library: open a shared session here.
  // Guarded: StrictMode double-invokes effects in dev; opening is idempotent
  // but should still run once per request.
  const openConsumedTs = useRef<number | null>(null);
  useEffect(() => {
    if (!openRequest || openConsumedTs.current === openRequest.ts) return;
    openConsumedTs.current = openRequest.ts;
    void (async () => {
      try {
        // Fresh list (the panel's may predate the link) + panel sync.
        const rows = await knowledge.listChats(null, null, 200);
        await library.refresh();
        const entry = rows.find((s) => s.id === openRequest.sessionId);
        if (!entry) throw new Error('Shared chat not found in this vault.');
        await openLibrarySession(entry);
      } catch (e) {
        showError(e, 'Could not open the shared chat.');
      } finally {
        onOpenRequestConsumed?.();
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openRequest?.ts]);

  const showError = (errorValue: unknown, fallback: string) => {
    setError(createErrorDetails(errorValue, fallback));
  };

  const chatEndRef = useRef<HTMLDivElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  // Stick-to-bottom: follow new messages only while the user is already near
  // the bottom. Scrolling up to read history un-sticks (no more yank-down);
  // sending a message re-sticks.
  const [stickToBottom, setStickToBottom] = useState(true);

  useEffect(() => {
    if (stickToBottom) chatEndRef.current?.scrollIntoView({ behavior: 'smooth' });
  }, [messages, isLoading, stickToBottom, researchRun]);

  const handleViewportScroll = () => {
    const el = viewportRef.current;
    if (!el) return;
    setStickToBottom(el.scrollHeight - el.scrollTop - el.clientHeight < 48);
  };

  const isConfigured = !!config.baseUrl && !!config.model;

  const handleSend = async (text: string = inputValue) => {
    const trimmed = text.trim();
    if (!trimmed || isLoading) return;

    if (!isConfigured) {          setError(createUserErrorDetails('AI is not configured. Please enter your API Key and Base URL in Settings.'));
      return;
    }

    cancelledRequest.current=false;approvalController.current=new AbortController();
    setError(null);
    setMessages((prev) => [...prev, { role: 'user', content: trimmed }]);
    if (text === inputValue) setInputValue('');
    setIsLoading(true);
    setPhase('Thinking…');

    try {
      // Build a full prompt context using the active note if it exists
      const fullMessages: Array<{ role: 'user' | 'assistant' | 'system'; content: string }> = [
        {
          role: 'system',
          content: buildChatSystemPrompt(note),
        },
      ];

      // Add chat history — capped to the last 12 turns so long sessions
      // don't overflow the model's context window (Gemini surfaces that as
      // "Error code: Out of Memory").
      messages.slice(-12).forEach((msg) => {
        fullMessages.push({ role: msg.role, content: msg.content });
      });

      // Add current message
      fullMessages.push({ role: 'user', content: trimmed });

      // Retrieval-augmented: vault-aware context (active note + linked + backlinks + semantic + tags) is injected server-side.
      const activeForRetrieval = note ? { title: note.title, path: note.path, content: note.content } : null;
      const traceId = traceRuntime.begin('chat');
      const { text: response, retrieval } = await sendChatMessageWithRetrieval(config, fullMessages, activeForRetrieval, 'CHAT', setPhase, modelPicker?.value, undefined, traceId);
      if(cancelledRequest.current||!mounted.current)return;
      setMessages((prev) => [...prev, { role: 'assistant', content: response, citations: retrieval?.contextCitations ?? retrieval?.citations ?? undefined, degraded: retrieval?.degraded ?? null, retrievedBlocks: retrieval?.blocks ?? undefined }]);
    } catch (err: any) {
      if(!cancelledRequest.current){settle('failed');showError(err, 'An error occurred.');}
    } finally {
      setIsLoading(false);
      setPhase('');
    }
  };

  const postApprovalMessage = async (tool: string, preview: string | null, context: {citations: Citation[]; degraded: string | null} = {citations: [], degraded: null}) => {
    setMessages((prev) => [...prev, { ...context, role: 'assistant', content: `Agent prepared \`${tool}\` — review the preview below and Approve to apply.\n\nPreview:\n\`\`\`diff\n${preview ?? '(no preview)'}\n\`\`\`` }]);
  };

  // Model-driven tool turn: posts the user bubble, builds the chat + agent
  // system prompt for the supplied registry and runs the loop. Writes still
  // stop at the preview + user-approval gate; allowedTools enforces the scope
  // chosen by the caller (chat-with-web vs. full Agent mode).
  const runToolTurn = async (trimmed: string, registry: AgentToolDefinition[], webEnabled: boolean, readOnly: boolean) => {
    setMessages((prev) => [...prev, { role: 'user', content: trimmed }]);
    setIsLoading(true);
    setPhase('Thinking…');
    try {
      const activeForRetrieval = note ? { title: note.title, path: note.path, content: note.content } : null;
      const history = messages.slice(-12).map((m) => ({ role: m.role as 'user' | 'assistant', content: m.content }));
      const work: Array<{ role: 'user' | 'assistant' | 'system'; content: string }> = [
        { role: 'system', content: `${buildChatSystemPrompt(note)}\n\n${buildAgentSystemPrompt(registry)}` },
        ...history,
        { role: 'user', content: trimmed },
      ];
      let context: {citations: Citation[]; degraded: string | null} = {citations: [], degraded: null};
      const traceId = traceRuntime.begin('agent');
      await runAgentTurn({
        traceId,
        messages: work,
        complete: async messages => {
          const { text, retrieval } = await sendChatMessageWithRetrieval(config, messages, activeForRetrieval, 'CHAT', setPhase, modelPicker?.value, undefined, traceId);
          context = mergeAgentContext(context, retrieval);
          return text;
        },
        check: () => { if (!mounted.current||cancelledRequest.current) throw new Error('Agent cancelled'); },
        onTool:tool=>setPhase(`Running ${tool}`),
        post: (content, progress) => { setPhase(progress ? 'Using tool…' : 'Finalizing…'); setMessages(previous => [...previous, { role: 'assistant', content, ...(progress ? {} : context) }]); },
        approval: async response => {if(autoApproveRef.current){const result=await resolveAgentApproval(response.approvalId!,true);onVaultChanged?.();return result;}setPhase('Waiting for approval');const waiting=waitForAgentApproval(response.approvalId!,approvalController.current.signal);void postApprovalMessage(response.tool,response.preview,context);return waiting;},
        webEnabled,
        readOnly,
        allowedTools: new Set(registry.map(t => t.name)),
      });
    } catch (err: any) {
      if(!cancelledRequest.current){settle('failed');showError(err, 'Agent turn failed.');}
    } finally {
      setIsLoading(false);
      setPhase('');
    }
  };

  const handleAgentTurn = async (trimmed: string) => {
    if (isLoading) return true;
    cancelledRequest.current=false;approvalController.current=new AbortController();
    // Manual fast-path: a raw {"tool":..., "input":...} message dispatches
    // directly to the Tool Bus without involving the model.
    let asTool: any = null;
    try { asTool = JSON.parse(trimmed); } catch { asTool = null; }
    if (asTool && typeof asTool.tool === 'string' && asTool.input !== undefined) {
      setMessages((prev) => [...prev, { role: 'user', content: trimmed }]);
      setInputValue(''); setIsLoading(true); setPhase('Using tool…');
      try {
        const traceId = traceRuntime.begin('agent');
        const res = await knowledge.agentCall(asTool.tool, asTool.input, { webEnabled, readOnly: false, traceId });
        if(cancelledRequest.current||!mounted.current)return true;
        if (res.requiresApproval && res.approvalId) {
          await postApprovalMessage(res.tool, res.preview);
        } else {
          setMessages((prev) => [...prev, { role: 'assistant', content: `Tool \`${res.tool}\` result:\n\`\`\`json\n${JSON.stringify(res.result, null, 2)}\n\`\`\`` }]);
        }
      } catch (err: any) { showError(err, 'Agent tool failed.'); } finally { setIsLoading(false); setPhase(''); }
      return true;
    }
    // Model-driven loop: the model gets the Tool Bus registry (reads + edit
    // tools) so agent mode can read and edit notes through conversation.
    // Writes still stop at the preview + user-approval gate — the model can
    // prepare edits, never apply them silently.
    if (!isConfigured) {
      setError(createUserErrorDetails('AI is not configured. Please enter your API Key and Base URL in Settings.'));
      return true;
    }
    setInputValue(''); setError(null);
    // Fetch the Tool Bus registry first: when it is unreachable we fall back
    // to plain chat (`handleSend` posts the user bubble itself).
    let registry: AgentToolDefinition[] = [];
    try { registry = await knowledge.agentTools(); } catch { registry = []; }
    if (!webEnabled) registry = registry.filter(t => t.name !== 'web_search');
    if(cancelledRequest.current||!mounted.current)return true;
    if (!registry.length) { await handleSend(trimmed); return true; }
    await runToolTurn(trimmed, registry, webEnabled, false);
    return true;
  };

  // Chat with Web on: read-only tools plus web_search, no vault writes. The
  // Web button is a permission toggle, not a direct search action.
  const handleChatWithWeb = async (trimmed: string) => {
    if (!trimmed || isLoading) return;
    if (!isConfigured) {
      setError(createUserErrorDetails('AI is not configured. Please enter your API Key and Base URL in Settings.'));
      return;
    }
    cancelledRequest.current=false;approvalController.current=new AbortController();
    setInputValue(''); setError(null);
    let tools: AgentToolDefinition[] = [];
    try { tools = await knowledge.agentTools(); } catch { tools = []; }
    if(cancelledRequest.current||!mounted.current)return;
    const scoped = tools.filter(t => !t.requiresApproval);
    if (!scoped.some(t => t.name === 'web_search')) { await handleSend(trimmed); return; }
    await runToolTurn(trimmed, scoped, true, true);
  };

  const handleSubmit = async () => {
    setStickToBottom(true);
    if (isLoading || agentPrompt) return;
    if (!discoverMode && !agentMode && needsAgent(inputValue)) { setAgentPrompt(inputValue); return; }
    if (discoverMode) {
      const query = inputValue.trim();
      if (!query) return;
      setInputValue('');
      setResearchRun({ key: Date.now(), query });
      setResearchLibraryError('');
      if (vaultPath) {
        void study.request<Collection[]>(vaultPath, 'collections', {})
          .then((rows) => { if (mounted.current) setResearchCollections(rows); })
          .catch((e) => { if (mounted.current) setResearchLibraryError(String(e)); });
      } else {
        setResearchLibraryError('Open a vault to file researched sources in a notebook.');
      }
    } else if (agentMode) {
      const v = inputValue.trim();
      if (!v) return;
      if (await handleAgentTurn(v)) return;
      await handleSend(v);
    } else if (webEnabled) {
      const v = inputValue.trim();
      if (!v) return;
      await handleChatWithWeb(v);
    } else {
      await handleSend();
    }
  };

  const runQuickAction = async (action: 'summarize' | 'connect' | 'metadata') => {
    if (!note) return;
    if (!isConfigured) {          setError(createUserErrorDetails('AI is not configured. Please enter your API Key and Base URL in Settings.'));
      return;
    }

    setError(null);
    setIsLoading(true);
    setPhase('Generating…');
    setStickToBottom(true);

    const userMessageContent = 
      action === 'summarize' ? `Summarize this note: "${note.title}"` :
      action === 'connect' ? `Suggest wiki-link connections for note: "${note.title}"` :
      `Generate Frontmatter / tags metadata for note: "${note.title}"`;

    setMessages((prev) => [...prev, { role: 'user', content: userMessageContent }]);

    try {
      let response = '';
      if (action === 'summarize') {
        response = await summarizeNote(config, note.title, note.content ?? '');
      } else if (action === 'connect') {
        response = await suggestConnections(
          config,
          note.title,
          note.content ?? '',
          allNotes.map((n) => ({ title: n.title, content: n.content ?? '' }))
        );
      } else {
        response = await suggestMetadata(config, note.title, note.content ?? '');
      }

      if(cancelledRequest.current||!mounted.current)return;
      setMessages((prev) => [...prev, { role: 'assistant', content: response }]);
    } catch (err: any) {
      if(!cancelledRequest.current){settle('failed');showError(err, 'An error occurred.');}
    } finally {
      setIsLoading(false);
      setPhase('');
    }
  };

  return (
    <div className="ai-sidebar w-full min-w-0 box-border border-l border-[var(--color-border)] bg-panel flex flex-col h-full select-none rounded-l-2xl">
      {/* Header */}
      <div className="p-4 border-b border-[var(--color-border)] flex flex-wrap gap-3 items-center justify-between bg-panel">
        <div className="flex items-center gap-2">
          <Sparkles className="w-4.5 h-4.5 text-[var(--nb-focus)] animate-pulse" />
          <h2 className="ui-heading text-sm font-bold text-[var(--nb-secondary)]">AI assistant</h2>
        </div>
        <div className="flex items-center gap-2">
          <button
            onClick={() => setView('chat')}
            aria-pressed={view === 'chat'}
            className="runtime-button"
            title="Current conversation"
          >
            Chat
          </button>
          <button
            onClick={() => { setView('library'); void library.refresh(); }}
            aria-pressed={view === 'library'}
            className="runtime-button"
            title="Shared chat library (AI assistant + Notebook history)"
          >
            <History className="w-3 h-3" /> Library
          </button>

          <button
            onClick={startNewChat}
            className="gloss-text-button ai-reset-button text-xs font-semibold text-[var(--nb-secondary)] hover:text-[var(--nb-secondary)] transition-colors"
            title="Start a new chat (history is kept in the Library)"
          >
            <Plus className="w-3 h-3" /> New
          </button>
        </div>
      </div>

      {!agentMode && <p className="agent-mode-hint">{webEnabled ? 'Chat — web search enabled' : 'Chat only — tools disabled'}</p>}
      <dialog ref={agentDialog} className="runtime-dialog runtime-surface" aria-labelledby="agent-enable-title" onCancel={() => setAgentPrompt(null)}>
        <h2 id="agent-enable-title">Turn on Agent?</h2>
        <p>This request may need tools. Turn on Agent to let Prism prepare the action?</p>
        <div className="runtime-actions">
          <button className="runtime-button" autoFocus onClick={() => setAgentPrompt(null)}>Cancel</button>
          <button className="runtime-button" onClick={() => { const prompt = agentPrompt; setAgentPrompt(null); if (prompt) void (webEnabled ? handleChatWithWeb(prompt) : handleSend(prompt)); }}>Send as chat</button>
          <button className="runtime-button runtime-primary" onClick={() => { const prompt = agentPrompt; setAgentPrompt(null); setAgentMode(true); if (prompt) void handleAgentTurn(prompt); }}>Turn on Agent and send</button>
        </div>
      </dialog>
      {/* Connection warning */}
      {!isConfigured && (
        <div className="ai-integration-warning m-3 p-3 bg-brand-950/20 border border-brand-900/50 rounded-xl flex items-start gap-2.5">
          <AlertTriangle className="w-4 h-4 text-[var(--nb-focus)] shrink-0 mt-0.5" />
          <div className="space-y-1.5">
            <h4 className="ai-integration-title text-xs font-semibold text-[var(--nb-focus)] leading-none">AI Integration Offline</h4>
            <p className="ai-integration-copy text-xs text-[var(--nb-secondary)] leading-relaxed">
              API keys or endpoints are missing. Paste your credentials to enable chat & note analysis.
            </p>
            <button
              onClick={onOpenSettings}
              className="ai-integration-action text-xs font-bold text-[var(--nb-focus)] hover:text-[var(--nb-focus)] flex items-center gap-0.5"
            >
              Configure Now →
            </button>
          </div>
        </div>
      )}

      {/* Main chat viewport */}
      <div ref={viewportRef} onScroll={handleViewportScroll} className="flex-1 overflow-y-auto p-4 space-y-4 select-text">
        {view === 'library' ? (
          <ChatLibraryPanel
            activeId={librarySessionId}
            onOpen={(entry) => { void openLibrarySession(entry); }}
            onNew={() => { startNewChat(); setView('chat'); }}
            onDeleted={(id) => { if (id === librarySessionIdRef.current) startNewChat(); }}
            onOpenInNotebook={onOpenInNotebook}
          />
        ) : messages.length === 0 ? (
          <div className="h-full flex flex-col justify-center text-center space-y-4 py-8 select-none">
            <div className="w-12 h-12 rounded-full bg-[var(--color-surface)] border border-[var(--color-border)] flex items-center justify-center mx-auto text-[var(--nb-focus)]">
              <Sparkles className="w-5 h-5" />
            </div>
            <div className="space-y-1 max-w-xs mx-auto">
              <h3 className="text-xs font-semibold text-[var(--nb-secondary)]">Ask Prism AI assistant</h3>
              <p className="text-xs text-[var(--nb-secondary)] leading-relaxed">
                Connect ideas, find links, generate summaries, or chat recursively with your note's context using AI routing.
              </p>
            </div>
            
            {/* Quick Actions drawer if a note is selected */}
            {note && isConfigured && (
              <div className="pt-4 max-w-xs mx-auto space-y-2">
                <span className="text-xs font-bold text-[var(--nb-secondary)] tracking-wider uppercase block text-left">QUICK NOTE ACTIONS</span>
                
                <button
                  onClick={() => runQuickAction('summarize')}
                  className="w-full bg-[var(--nb-card)] hover:bg-[var(--nb-card)] border border-border text-xs text-[var(--nb-secondary)] rounded-lg p-2 flex items-center gap-2 transition-all text-left"
                >
                  <BookOpen className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
                  <div>
                    <div className="font-semibold text-[var(--nb-secondary)]">Summarize Note</div>
                    <div className="text-xs text-[var(--nb-secondary)]">Create beautiful summary blocks</div>
                  </div>
                </button>

                <button
                  onClick={() => runQuickAction('connect')}
                  className="w-full bg-[var(--nb-card)] hover:bg-[var(--nb-card)] border border-border text-xs text-[var(--nb-secondary)] rounded-lg p-2 flex items-center gap-2 transition-all text-left"
                >
                  <Link2 className="w-3.5 h-3.5 text-[var(--nb-focus)] shrink-0" />
                  <div>
                    <div className="font-semibold text-[var(--nb-secondary)]">Suggest Connections</div>
                    <div className="text-xs text-[var(--nb-secondary)]">Find files to link via [[WikiLinks]]</div>
                  </div>
                </button>

                <button
                  onClick={() => runQuickAction('metadata')}
                  className="w-full bg-[var(--nb-card)] hover:bg-[var(--nb-card)] border border-border text-xs text-[var(--nb-secondary)] rounded-lg p-2 flex items-center gap-2 transition-all text-left"
                >
                  <Hash className="w-3.5 h-3.5 text-[var(--nb-focus)] shrink-0" />
                  <div>
                    <div className="font-semibold text-[var(--nb-secondary)]">Generate Frontmatter</div>
                    <div className="text-xs text-[var(--nb-secondary)]">Paste tags & YAML headers at top</div>
                  </div>
                </button>
              </div>
            )}
          </div>
        ) : (
          messages.map((msg, index) => {
            const isUser = msg.role === 'user';
            return (
              <div 
                key={index} 
                className={`flex flex-col max-w-[85%] ${isUser ? 'ml-auto items-end' : 'mr-auto items-start'}`}
              >
                <span className="text-xs font-bold text-[var(--nb-secondary)] mb-0.5">
                  {isUser ? 'YOU' : 'PRISM AI'}
                </span>
<div 
                   className={`text-xs p-3 rounded-2xl leading-relaxed ${
                     isUser 
                       ? 'bg-brand-500 text-[color:var(--color-brand-contrast)] font-semibold rounded-tr-none' 
                       : 'bg-surface border border-border text-[var(--nb-secondary)] rounded-tl-none font-sans prose prose-invert prose-sm max-w-none'
                   }`}
                 >
                    {!isUser && <AssistantMessage content={msg.content} />}
                    {isUser && msg.content}
                 </div>
                 {!isUser && msg.degraded && (
                   <div className="mt-1 text-xs text-amber-400/80 bg-amber-950/20 border border-amber-900/40 rounded-lg px-2 py-1 max-w-full">{msg.degraded}</div>
                 )}
                 {!isUser && msg.citations && msg.citations.length > 0 && (
                   <div className="mt-1.5 flex flex-wrap gap-1 max-w-full" aria-label="Retrieved sources">
                     <span className="w-full text-xs">Retrieved sources</span>
                     {msg.citations.slice(0, 6).map((c, ci) => {
                       const label = c.blockId ? `${c.title}#${c.blockId.slice(0, 6)}` : c.title || c.path.split('/').pop() || c.path;
                       const hover = c.anchor ? `${c.path}#^${c.anchor}` : c.blockId ? `${c.path}#${c.blockId}` : c.path;
                       return (
                         <span key={ci} className="inline-flex max-w-full gap-1"><button type="button" title={hover} onClick={() => void onOpenSource?.(c).catch(e => showError(e, 'Source is no longer available.'))} className="inline-flex items-center gap-1 text-xs font-medium px-2 py-0.5 rounded-full bg-[var(--nb-card)] border border-[var(--nb-border)] text-[var(--nb-secondary)] hover:bg-[var(--nb-card)] cursor-pointer transition-colors">
                           <FileText className="w-3 h-3 shrink-0" />
                           <span className="truncate max-w-[18ch]">{label}</span>
                         </button>{c.blockId && <button className="runtime-button" aria-label={`Source details: ${c.title}`} onClick={() => documentImports.source(c.blockId!)}>Source</button>}</span>
                       );
                     })}
                   </div>
                 )}
              </div>
            );
          })
        )}

        {/* Thinking / processing status — high-level phases only */}
        {activity && (
          <div className="flex flex-col items-start max-w-[85%] mr-auto">
            <span className="text-xs font-bold text-[var(--nb-secondary)] mb-0.5">PRISM AI</span>
            <div className="bg-[var(--nb-card)] border border-border p-3.5 rounded-2xl rounded-tl-none flex items-center gap-2.5">
              <AiStatusLine phase={phase} activity={activity} />
            </div>
          </div>
        )}

        {/* Errors display */}
        {error && (
          <div className="p-3 bg-rose-950/20 border border-rose-900/50 rounded-xl flex items-start gap-2.5 text-rose-300 text-xs">
            <AlertTriangle className="w-4 h-4 text-rose-400 shrink-0 mt-0.5" />
            <div className="space-y-1">
              <span className="font-bold leading-none block">Error</span>
              <span>{error.human}</span>
              <details className="pt-1 text-xs text-rose-400/70">
                <summary className="cursor-pointer hover:text-rose-300">Raw error</summary>
                <pre className="mt-1 max-h-28 overflow-auto whitespace-pre-wrap break-words font-mono">{error.raw}</pre>
              </details>
            </div>
          </div>
        )}

        {view === 'chat' && researchRun && (
          <div className="ai-research-embed">
            <ResearchPanel
              key={researchRun.key}
              vaultPath={vaultPath ?? ''}
              collections={researchCollections}
              initialQuery={researchRun.query}
              includeWebDefault
              useSourcesDefault={false}
              autoStart
              onClose={() => setResearchRun(null)}
              onVaultChanged={() => onVaultChanged?.()}
            />
            {researchLibraryError && <p role="alert">{researchLibraryError}</p>}
          </div>
        )}

        <div ref={chatEndRef} />
        {!stickToBottom && messages.length > 0 && (
          <div className="sticky bottom-1 flex justify-center pt-1">
            <button
              type="button"
              onClick={() => setStickToBottom(true)}
              className="inline-flex items-center gap-1 text-xs font-semibold px-2.5 py-1 rounded-full bg-[var(--nb-card)] border border-[var(--nb-border)] text-[var(--nb-secondary)] hover:bg-[var(--nb-card)] transition-colors cursor-pointer"
            >
              <ChevronDown className="w-3 h-3" /> Latest
            </button>
          </div>
        )}
      </div>

      {/* Input section */}
      {agentMode && <AgentReview onVaultChanged={onVaultChanged} onMessage={async content => { setMessages(previous=>[...previous,{role:'assistant',content}]); }} />}
      {view === 'chat' && <PromptBar value={inputValue} onChange={setInputValue} onSend={handleSubmit} running={isLoading} onStop={()=>{cancelledRequest.current=true;approvalController.current.abort();settle('cancelled');}} model={modelPicker} agent={agentMode} onAgent={setAgentMode} context={note?'Active note context':'Vault context'} placeholder={discoverMode?'Research a topic…':webEnabled?'Ask Prism — web search on…':note?'Chat with active note context...':'Ask Prism AI anything...'} extra={<>{agentMode&&<button type="button" aria-pressed={autoApprove} onClick={()=>setAutoApprove(v=>!v)}>Approve for me {autoApprove?'ON':'OFF'}</button>}<div className="ai-search-control" ref={searchMenuRoot}><button type="button" title="Let the AI search the web" aria-label="Web search" aria-pressed={webEnabled} onClick={()=>setWebEnabled(m=>!m)}><Search size={14} aria-hidden="true"/></button><button ref={searchMenuTrigger} type="button" className="ai-search-caret" aria-label="Search options" aria-haspopup="menu" aria-expanded={searchMenu} aria-controls={searchMenu?'ai-search-menu':undefined} onClick={()=>setSearchMenu(v=>!v)}><ChevronDown size={13} aria-hidden="true"/></button>{searchMenu&&<div id="ai-search-menu" ref={searchMenuBody} className="ai-search-menu" role="menu" aria-label="Search options"><button type="button" role="menuitemcheckbox" aria-checked={webEnabled} tabIndex={-1} onClick={()=>chooseSearchOption(()=>setWebEnabled(v=>!v))}>Web search<span className="ai-search-menu__state">{webEnabled?'On':'Off'}</span></button><button type="button" role="menuitemcheckbox" aria-checked={discoverMode} tabIndex={-1} onClick={()=>chooseSearchOption(()=>setDiscoverMode(v=>!v))}>Discover sources<span className="ai-search-menu__state">{discoverMode?'On':'Off'}</span></button><button type="button" role="menuitem" tabIndex={-1} disabled>Deep research (soon)</button></div>}</div></>}/> }
    </div>
  );
};
