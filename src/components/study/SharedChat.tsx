import { Plus, MoreHorizontal, ShieldCheck, Info, X, Search, ChevronDown, Sparkles, Copy, FileText, RotateCcw, Settings as SettingsIcon } from '../icons';
import { tauriAPI, type OmniRouteConfig, type ResearchDepth } from '../../types';
import { useContextMenu, type ContextMenuEntry } from '../../services/contextMenuBus';
import { copyText } from '../../utils/clipboard';
import { AgentReview } from './AgentReview';
import { ChatMarkdown, CopyButton, UserMarkdown } from './ChatMarkdown';
import { exportCitations } from '../../services/citationLookup';
import { useDialog } from '../DialogProvider';
import { memo, useEffect, useRef, useState, type RefObject } from 'react';
import { knowledge, type ChatLibraryMessage, type ChatLibrarySession } from '../../services/knowledge';
import { getStudyDraft, isErrorNotice, sharedStudy, study, useSharedStudy, useStudyDraft, type Collection } from '../../services/study';
import type { ModelPickerOption } from '../ui/ModelPicker';
import { PromptBar } from '../ui/PromptBar';
import { AiStatusLine } from '../ui/AiStatusLine';
import { ResearchPanel } from '../research/ResearchPanel';
import { ProviderOnboarding } from '../ProviderOnboarding';
import { appController } from '../../services/appController';
import { toast } from '../../services/toast';
import { PrismButton } from '../glisse';
import { useTrace } from '../trace/TraceProvider';
import { StudyMenu } from './StudyMenu';
import { MessageScrollerButton, MessageScrollerContent, MessageScrollerItem, MessageScrollerProvider, MessageScrollerViewport, MessageScroller } from '../ui/MessageScroller';
import { Bubble, BubbleContent, ChatEmpty, Message, MessageAvatar, MessageContent } from '../ui/Message';
import '../research/search-control.css';

/** Shared model-chooser configuration for a prompt bar. */
export interface ChatModelPicker { disabled?:boolean; value: string; options: ModelPickerOption[]; onChange: (value: string) => void | Promise<unknown> }

/** Notes about a message, kept beside its text so that copying and saving
 * leave them out. */
const messageNotice = (role: string, metadata?: string | null) => {
  if (!metadata) return '';
  try {
    const { excerpts, cutOff } = JSON.parse(metadata);
    return [
      excerpts ? 'Uses excerpts, not full sources.' : '',
      cutOff && role === 'assistant' ? 'Cut off at the model’s output limit. Ask to continue.' : '',
    ].filter(Boolean).join(' ');
  } catch {
    return '';
  }
};

// A long conversation is drawn from its newest messages; older ones on request.
const PAGE = 100;

interface TurnActions { save: (content: string) => void; retry: (messageId: string) => void }

// Memoized: a streaming answer must not redraw the messages above it.
const ChatTurn = memo(function ChatTurn({ message: m, vaultPath, last, actions }: { message: ChatLibraryMessage; vaultPath: string; last: boolean; actions: RefObject<TurnActions> }) {
 const excerpt = messageNotice(m.role, m.metadata);
 const note = excerpt && <small className="study-message-excerpt">{excerpt}</small>;
 const own = m.role === 'user';
 const row = <div className="study-message-actions" role="group" aria-label="Message actions" data-last={last || undefined}>
  <CopyButton label="Copy message" text={() => exportCitations(vaultPath, m.content)} />
  {!own && <button type="button" aria-label="Save as note" title="Save as note" disabled={!m.content.trim()} onClick={() => actions.current.save(m.content)}><FileText size={14} aria-hidden="true" /></button>}
  {!own && <button type="button" aria-label="Retry response" title="Retry response" onClick={() => actions.current.retry(m.id)}><RotateCcw size={14} aria-hidden="true" /></button>}
 </div>;
 if (own) return <MessageScrollerItem messageId={m.id} data-chat-message-id={m.id} scrollAnchor animated data-role="user">
  <Message align="end"><MessageContent><Bubble variant="secondary"><BubbleContent><UserMarkdown content={m.content} />{note}</BubbleContent></Bubble>{row}</MessageContent></Message>
 </MessageScrollerItem>;
 return <MessageScrollerItem messageId={m.id} data-chat-message-id={m.id} data-role="assistant">
  <Message align="start">
   <MessageAvatar><Sparkles size={15} filled /></MessageAvatar>
   <MessageContent>
    <span className="message__author">Prism</span>
    <Bubble variant="ghost"><BubbleContent><ChatMarkdown vaultPath={vaultPath} content={m.content} />{note}</BubbleContent></Bubble>
    {row}
   </MessageContent>
  </Message>
 </MessageScrollerItem>;
});

// The answer being streamed subscribes to its own draft, so each piece
// redraws this bubble only, never the rest of the chat.
function StreamingAnswer({vaultPath,id}:{vaultPath:string;id:string}){
 const draft=useStudyDraft(vaultPath,id);
 return draft?<ChatMarkdown vaultPath={vaultPath} content={draft} streaming/>:<p className="study-thinking" role="status">Thinking…</p>;
}

export function SharedChat({vaultPath,collectionId=null,onOpenSettings,onConfigChange,config,modelPicker,onVaultChanged,onSources,onViewTraceInGraph}:{vaultPath:string;collectionId?:string|null;onOpenSettings?:()=>void;onConfigChange?:(patch:Partial<OmniRouteConfig>)=>void|Promise<unknown>;config:OmniRouteConfig;modelPicker?:ChatModelPicker;onVaultChanged?:()=>void;onSources?:()=>void;onViewTraceInGraph?:()=>void}){
 const dialogs=useDialog();const trace=useTrace();const [draftAgent,setDraftAgent]=useState(true);const sending=useRef(false);
 const shared=useSharedStudy(vaultPath);const id=shared.active;const detail=id?shared.details[id]:null;
 const conversation=useRef<string|null>(id);const creating=useRef<Promise<string>|null>(null);
 useEffect(()=>{conversation.current=id;},[id]);
 const draftKey=id??'new';const input=shared.inputs[draftKey]??'';const setInput=(value:string|((previous:string)=>string))=>sharedStudy.setInput(vaultPath,draftKey,typeof value==='function'?value(input):value);const [sessions,setSessions]=useState<ChatLibrarySession[]>([]);const [collections,setCollections]=useState<Collection[]>([]);
 const reportError=(e:unknown)=>toast.error(String((e as Error)?.message??e),{key:'chat-error',title:'Chat error',action:onOpenSettings?{label:'AI settings',onClick:onOpenSettings}:undefined});
 const refresh=()=>knowledge.listChats(null,null,200).then(setSessions).catch(e=>reportError(e));
 useEffect(()=>{void refresh();void study.request<Collection[]>(vaultPath,'collections').then(setCollections).catch(()=>{});},[vaultPath,id,detail?.messages.length]);
 useEffect(()=>{if(detail?.managed)return;const pending=detail?.messages.some(m=>m.role==='user')??false;if(!pending||!id)return;let active=true;const entry=sessions.find(row=>row.id===id);if(!entry)return;const timer=window.setTimeout(()=>{void study.adopt(vaultPath,entry).then(()=>study.request<boolean>(vaultPath,'isManaged',{id})).then(managed=>{if(active&&managed)void sharedStudy.open(vaultPath,id);}).catch(e=>reportError(e));},0);return()=>{active=false;clearTimeout(timer);};},[vaultPath,id,detail?.managed,detail?.messages.length,sessions]);
 const sharedError=id?shared.errors[id]:'';
 useEffect(()=>{toast.dismissKey('chat-error');},[id]);
  useEffect(()=>{if(isErrorNotice(sharedError??''))toast.error(sharedError,{key:'chat-error',title:'Chat error',action:onOpenSettings?{label:'AI settings',onClick:onOpenSettings}:undefined});},[sharedError,id,onOpenSettings]);
 const [draftProvider,setDraftProvider]=useState<string|null>(null);
 const provider=detail?.providerId??draftProvider??modelPicker?.value??'';
 const unavailable=!!modelPicker&&!modelPicker.options.some(option=>option.value===provider);
 // The assistant can only run once a model is actually configured: either a
 // saved provider is picked for this conversation, or the default provider
 // has both an endpoint and a model. Nothing is filled in automatically.
 const configuredDefault=!!(config.baseUrl?.trim()&&config.model?.trim());
 const unconfigured=!provider&&!configuredDefault;
 // A first-run onboarding session stays open after OAuth sign-in so the user
 // can pick a free model or disconnect. Returning OAuth users (mounted while
 // already configured) never get trapped in onboarding.
 const sawUnconfiguredRef=useRef(unconfigured);
 const latchedCredentialRef=useRef<string|null>(null);
 const [oauthOnboardingLatch,setOauthOnboardingLatch]=useState(false);
 if(unconfigured){
  sawUnconfiguredRef.current=true;
  latchedCredentialRef.current=null;
  if(oauthOnboardingLatch)setOauthOnboardingLatch(false);
 }else if(
  sawUnconfiguredRef.current&&
  config.credentialRef?.startsWith('oauth:')&&
  latchedCredentialRef.current!==config.credentialRef
 ){
  latchedCredentialRef.current=config.credentialRef;
  if(!oauthOnboardingLatch)setOauthOnboardingLatch(true);
 }
 const autoApprove=!!(id&&shared.autoApprove[id]);
 // Choosing a model persists it for this conversation only: the conversation is
 // materialised on demand (like Approve for me), and a failed save propagates to
 // the picker, which surfaces the error and retains the previous selection.
 const createChat=async(agent=true)=>{const target=await sharedStudy.create(vaultPath,collectionId);sharedStudy.setAgent(vaultPath,target,agent);conversation.current=target;return target;};
 // One creation path for sends, model selection and auto-approval. Without the
 // shared promise/ref, two handlers started before React re-rendered could each
 // create a chat and the auto-approval flag could land on the abandoned one.
 const ensureConversation=async(agent=true)=>{const current=conversation.current??id;if(current)return current;creating.current??=createChat(agent);try{return await creating.current;}finally{creating.current=null;}};
 const conversationModel=modelPicker?{...modelPicker,value:provider,onChange:async(value:string)=>{
  // Downloaded Qwen 3.5 tiers (Prism Local) must be registered in the saved
  // provider registry (and routed) before a conversation can reference them.
  // Ordinary conversation picks stay out of the shared chat route.
  if(value.startsWith('prism-local:')) await modelPicker.onChange(value);
  const target=await ensureConversation();
  await sharedStudy.setProvider(vaultPath,target,value);
}}:undefined;
 const [retryText,setRetryText]=useState('');  const run=async(fn:()=>Promise<unknown>)=>{try{toast.dismissKey('chat-error');await fn();await refresh();}catch(e){reportError(e);}};
 const [researchDepth,setResearchDepth]=useState<ResearchDepth|null>(null);
 const [researchRun,setResearchRun]=useState<{key:number;query:string;depth:ResearchDepth}|null>(null);
 const send=async()=>{if(!input.trim()||sending.current||(id&&shared.running[id]))return;
  if(researchDepth){const query=input.trim();const depth=researchDepth;setInput('');setResearchDepth(null);setResearchRun({key:Date.now(),query,depth});return;}
  sending.current=true;try{const target=await ensureConversation(sharedStudyMode(conversation.current??id??'new'));const targetAgent=sharedStudyMode(target);if(unavailable)throw new Error('Choose an available model before sending.');
  if(unconfigured)throw new Error('Configure an AI provider and model before sending.');if(shared.details[target]?.providerId==null)await sharedStudy.setProvider(vaultPath,target,provider);const text=input;setInput('');setRetryText(text);const accepted=await (targetAgent?sharedStudy.sendAgent(vaultPath,target,text,config,provider,false,{webEnabled,readOnly:false}):sharedStudy.send(vaultPath,target,text,provider,{webEnabled}));if(accepted===false)setInput(current=>current||text);}catch(e){reportError(e);}finally{sending.current=false;}};
 const sharedStudyMode=(target:string)=>shared.agentModes[target]??draftAgent;
 // A conversation's own Agent flag wins when set; reopened/existing
 // conversations inherit the draft default consistently for both the menu
 // control and the AgentReview / approval UI.
 const agent=id?(shared.agentModes[id]??draftAgent):draftAgent;
 const setAgentEnabled=(enabled:boolean)=>{if(id)sharedStudy.setAgent(vaultPath,id,enabled);else setDraftAgent(enabled);};
 const [noticeOpen,setNoticeOpen]=useState(false);const noticeRef=useRef<HTMLDivElement>(null);
 const [webEnabled,setWebEnabled]=useState(false);const [searchMenu,setSearchMenu]=useState(false);const searchMenuRoot=useRef<HTMLDivElement>(null);const searchMenuTrigger=useRef<HTMLSpanElement>(null);const searchMenuBody=useRef<HTMLDivElement>(null);
 useEffect(()=>{if(!searchMenu)return;const outside=(event:PointerEvent)=>{if(!searchMenuRoot.current?.contains(event.target as Node))setSearchMenu(false);};const keydown=(event:KeyboardEvent)=>{if(event.key==='Escape'){event.preventDefault();setSearchMenu(false);searchMenuTrigger.current?.querySelector<HTMLButtonElement>('button')?.focus();return;}const items=Array.from(searchMenuBody.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemcheckbox"]:not(:disabled), [role="menuitem"]:not(:disabled)')??[]);if(!items.length)return;const index=items.indexOf(document.activeElement as HTMLButtonElement);let next:number|undefined;if(event.key==='ArrowDown')next=(index+1)%items.length;if(event.key==='ArrowUp')next=(index-1+items.length)%items.length;if(event.key==='Home')next=0;if(event.key==='End')next=items.length-1;if(next!==undefined){event.preventDefault();items[next]?.focus();}};document.addEventListener('pointerdown',outside);document.addEventListener('keydown',keydown);requestAnimationFrame(()=>searchMenuBody.current?.querySelector<HTMLButtonElement>('[role="menuitemcheckbox"]')?.focus());return()=>{document.removeEventListener('pointerdown',outside);document.removeEventListener('keydown',keydown);};},[searchMenu]);
 const chooseSearchOption=(apply:()=>void)=>{apply();setSearchMenu(false);requestAnimationFrame(()=>searchMenuTrigger.current?.querySelector<HTMLButtonElement>('button')?.focus());};
 // Auto-approval is a consent change, so enabling it surfaces the disclaimer
 // in a popover instead of leaving it parked under the composer.
 const toggleAutoApprove=()=>void run(async()=>{const target=await ensureConversation();const enabled=!shared.autoApprove[target];sharedStudy.setAutoApprove(vaultPath,target,enabled);setNoticeOpen(enabled);});
 // The disclaimer only makes sense while auto-approval is on. Switching
 // conversations closes it explicitly (below) rather than by watching the
 // conversation id, which also changes when enabling it creates a draft chat.
 useEffect(()=>{if(!autoApprove)setNoticeOpen(false);},[autoApprove]);
 useEffect(()=>{if(!noticeOpen)return;const onDown=(event:PointerEvent)=>{const target=event.target as Element|null;if(!target)return;if(noticeRef.current?.contains(target)||target.closest?.('[data-approval-control]'))return;setNoticeOpen(false);};const onKey=(event:KeyboardEvent)=>{if(event.key!=='Escape')return;event.stopPropagation();setNoticeOpen(false);};document.addEventListener('pointerdown',onDown,true);document.addEventListener('keydown',onKey,true);return()=>{document.removeEventListener('pointerdown',onDown,true);document.removeEventListener('keydown',onKey,true);};},[noticeOpen]);

 const linked=collections.find(c=>c.id===detail?.collectionId);
 const researchMode=researchDepth!==null;
 const running=!!(id&&shared.running[id]);
 const showFirstRunOnboarding=unconfigured||oauthOnboardingLatch;
 const emptyConversation=!detail?.messages.length&&!researchRun&&!running;
 const showOnboarding=showFirstRunOnboarding&&!researchMode;
 const onboardingInEmpty=showOnboarding&&emptyConversation;
 const newChat=()=>{setNoticeOpen(false);void run(async()=>{setDraftProvider(null);setDraftAgent(true);await createChat();});};
 const resendMessage=(content:string)=>{
  if(!content.trim()||!id||shared.running[id])return;
  void ((agent)
   ?sharedStudy.sendAgent(vaultPath,id,content,config,provider,false,{webEnabled,readOnly:false})
   :sharedStudy.send(vaultPath,id,content,provider,{webEnabled}));
 };
 const saveMessageAsNote=async(answer:string)=>{
  const content=await exportCitations(vaultPath,answer);
  const firstLine=content.split('\n').map(line=>line.trim()).find(Boolean)??'Saved message';
  const title=firstLine.replace(/^#+\s*/,'').replace(/[<>:"/\\|?*\u0000-\u001f]/g,'').replace(/[. ]+$/g,'').trim().slice(0,60)||'Saved message';
  try{
   // An existing note is never written over: the next free name is used.
   for(let n=1;;n++){
    const name=n===1?title:`${title} ${n}`;
    const result=await tauriAPI.createFile({vaultPath,relativePath:`${name}.md`,content});
    if(!result.success){if(n<200&&/already exists/i.test(result.error??''))continue;throw new Error(result.error||'Could not save note');}
    const path=result.fullPath??`${name}.md`;
    toast.success(`Saved “${name}” to the vault.`,{key:'chat-save-note',durationMs:10000,action:{label:'Open',onClick:()=>{window.dispatchEvent(new CustomEvent('prism-open-citation',{detail:{path}}));}}});
    break;
   }
   onVaultChanged?.();
  }catch(e){
   toast.error(String((e as Error)?.message??e),{key:'chat-error',title:'Save failed'});
  }
 };
 const messages=detail?.messages??[];
 const retryMessage=(messageId:string)=>{const index=messages.findIndex(message=>message.id===messageId);resendMessage(messages.slice(0,Math.max(0,index)).filter(entry=>entry.role==='user').at(-1)?.content??retryText);};
 const turnActions=useRef<TurnActions>(null!);turnActions.current={save:content=>{void saveMessageAsNote(content);},retry:retryMessage};
 const lastAnswer=[...messages].reverse().find(message=>message.role!=='user')?.id;
 // Counted once per conversation, so new messages do not push old ones off the top.
 const shown=useRef({id:'',hidden:0});const [,setShownRevision]=useState(0);
 if(detail&&id&&shown.current.id!==id)shown.current={id,hidden:Math.max(0,messages.length-PAGE)};
 const hidden=id&&shown.current.id===id?Math.min(shown.current.hidden,messages.length):0;
 const showEarlier=()=>{shown.current={id:shown.current.id,hidden:Math.max(0,hidden-PAGE)};setShownRevision(value=>value+1);};
 useContextMenu('assistant',(event,target)=>{
  if(!target)return null;
  const bubble=target.closest?.('[data-chat-message-id]') as HTMLElement|null;
  if(bubble){
   const messageId=bubble.getAttribute('data-chat-message-id')||'';
   const index=messages.findIndex(message=>message.id===messageId);
   const message=index>=0?messages[index]:undefined;
   const isStreaming=!message&&messageId===`stream-${id??''}`;
   const content=message?.content??(isStreaming?getStudyDraft(vaultPath,id??'') :'');
   if(!message&&!isStreaming)return 'suppress';
   const role=message?.role==='user'?'user':'assistant';
   const items:ContextMenuEntry[]=[
    {kind:'item',id:'copy-message',label:'Copy Message (Markdown)',icon:Copy,onSelect:()=>{void exportCitations(vaultPath,content).then(copyText);}},
    {kind:'item',id:'save-as-note',label:'Save as New Note',icon:FileText,disabled:!content.trim(),onSelect:()=>{void saveMessageAsNote(content);}},
   ];
   if(role==='assistant'){
    items.push({kind:'item',id:'retry-response',label:'Retry Response',icon:RotateCcw,onSelect:()=>retryMessage(messageId)});
   }
   items.push(
    {kind:'separator',id:'sep-message'},
    {kind:'item',id:'toggle-agent',label:'Toggle Agent Mode',icon:ShieldCheck,checked:agent,onSelect:()=>setAgentEnabled(!agent)},
    {kind:'item',id:'toggle-web',label:'Toggle Web Search',icon:Search,checked:webEnabled,onSelect:()=>setWebEnabled(value=>!value)},
    {kind:'item',id:'new-chat',label:'New Chat',icon:Plus,onSelect:newChat},
   );
   return {items,ariaLabel:'Message actions'};
  }
  if(target.closest?.('input, textarea, select, [contenteditable="true"], [contenteditable=""]'))return 'native';
  if(target.closest?.('.study-chat')&&!target.closest?.('.study-chat-header, .prompt-bar, .ai-search-control, .study-menu, button, a, summary, [role="menu"]')){
   return {ariaLabel:'Chat actions',items:[
    {kind:'item',id:'new-chat',label:'New Chat',icon:Plus,onSelect:newChat},
    {kind:'item',id:'toggle-agent',label:'Toggle Agent Mode',icon:ShieldCheck,checked:agent,onSelect:()=>setAgentEnabled(!agent)},
    {kind:'item',id:'toggle-web',label:'Toggle Web Search',icon:Search,checked:webEnabled,onSelect:()=>setWebEnabled(value=>!value)},
    {kind:'item',id:'open-ai-settings',label:'Open AI Settings',icon:SettingsIcon,disabled:!onOpenSettings,onSelect:()=>onOpenSettings?.()},
   ]};
  }
  return 'suppress';
 });
 const researchPanelState=useRef({run:researchRun,depth:researchDepth});
 researchPanelState.current={run:researchRun,depth:researchDepth};
 useEffect(()=>appController.registerPanel('research',{
  open:()=>setResearchRun({key:Date.now(),query:'',depth:researchPanelState.current.depth??'discover'}),
  close:()=>{setResearchRun(null);setResearchDepth(null);},
  isOpen:()=>researchPanelState.current.run!==null,
 }),[]);
 const hideComposerForOnboarding=showOnboarding&&unconfigured;
 const retryLastResponse=()=>{const last=retryText||detail?.messages.filter(m=>m.role==='user').at(-1)?.content;if(last)void ((agent)?sharedStudy.sendAgent(vaultPath,id!,last,config,provider,false,{webEnabled,readOnly:false}):sharedStudy.send(vaultPath,id!,last,provider,{webEnabled}));};
 return <section className="study-chat" data-region="assistant" aria-label="Shared conversation">
  <div className="study-chat-header"><select aria-label="Conversation" value={id??''} onChange={e=>{const row=sessions.find(s=>s.id===e.target.value);if(row){setNoticeOpen(false);void run(async()=>{await study.adopt(vaultPath,row);await sharedStudy.open(vaultPath,row.id);});}}}><option value="">Choose a conversation</option>{sessions.map(s=><option key={s.id} value={s.id}>{s.title}</option>)}</select><PrismButton aria-label="New chat" title="New chat" onClick={()=>{setNoticeOpen(false);void run(async()=>{setDraftProvider(null);setDraftAgent(true);await createChat();});}} icon={<Plus size={17}/>} /><StudyMenu label="Conversation actions" icon={<MoreHorizontal size={18}/>}><PrismButton type="button" aria-pressed={agent} aria-label={`Agent ${agent?'ON':'OFF'}`} title={`Agent ${agent?'ON':'OFF'}`} onClick={()=>{setAgentEnabled(!agent);}}>Agent <span className="study-menu-state" data-on={agent?'':undefined}>{agent?'ON':'OFF'}</span></PrismButton><PrismButton type="button" disabled={!detail} onClick={()=>{void run(async()=>{const title=await dialogs.prompt('Conversation title',{initialValue:detail?.session.title});if(title?.trim()&&id){await knowledge.renameChat(id,title.trim());await sharedStudy.open(vaultPath,id);}});}}>Rename conversation</PrismButton></StudyMenu></div>
  {collectionId&&detail&&detail.collectionId!==collectionId&&<PrismButton className="study-collection-chip" disabled={shared.running[id!]} onClick={()=>void run(async()=>{await study.request(vaultPath,'adoptChat',{id,collectionId});await sharedStudy.open(vaultPath,id!);})}>Use this collection for future messages</PrismButton>}
  {onboardingInEmpty ? (
   <div className="study-chat__onboarding study-chat__onboarding--full">
    <ProviderOnboarding variant="first-run" config={config} onChange={onConfigChange} onOpenSettings={onOpenSettings} />
    {oauthOnboardingLatch&&!unconfigured&&<PrismButton type="button" className="study-chat__start-chatting" onClick={()=>setOauthOnboardingLatch(false)}>Start chatting</PrismButton>}
   </div>
  ) : (
  <MessageScrollerProvider key={id??'draft'} autoScroll defaultScrollPosition="last-anchor" scrollPreviousItemPeek={64}>
   <MessageScroller>
    <MessageScrollerViewport aria-label="Conversation">
     <MessageScrollerContent streaming={running}>
      {emptyConversation&&!showOnboarding&&<ChatEmpty title="Ask your sources" description="Answers grounded in your notes." />}
      {hidden>0&&<div className="study-chat-earlier"><button type="button" onClick={showEarlier}>Show earlier messages</button></div>}
      {messages.slice(hidden).map(m=><ChatTurn key={m.id} message={m} vaultPath={vaultPath} last={m.id===lastAnswer} actions={turnActions}/>)}
      {running&&<MessageScrollerItem key={`stream-${id}`} messageId={`stream-${id}`} data-chat-message-id={`stream-${id}`} data-role="assistant">
       <Message align="start">
        <MessageAvatar><Sparkles size={15} filled /></MessageAvatar>
        <MessageContent>
         <span className="message__author">Prism</span>
         <Bubble variant="ghost">
          <BubbleContent>
           <StreamingAnswer vaultPath={vaultPath} id={id!}/>
          </BubbleContent>
         </Bubble>
         <div className="study-message-actions" aria-hidden="true"/>
        </MessageContent>
       </Message>
      </MessageScrollerItem>}
      {researchRun&&<div className="study-chat-research" key={`research-${researchRun.key}`}><ResearchPanel key={researchRun.key} vaultPath={vaultPath} collections={collections} collectionId={collectionId??undefined} initialQuery={researchRun.query} initialDepth={researchRun.depth} includeWebDefault useSourcesDefault={!!collectionId} autoStart onClose={()=>{setResearchRun(null);setResearchDepth(null);}} onVaultChanged={onVaultChanged} onOpenSettings={onOpenSettings} onAdded={collection=>setCollections(current=>current.some(c=>c.id===collection.id)?current.map(c=>c.id===collection.id?collection:c):[...current,collection])} /></div>}
     </MessageScrollerContent>
    </MessageScrollerViewport>
    <MessageScrollerButton />
   </MessageScroller>
  </MessageScrollerProvider>
  )}
  {(id&&shared.activity[id]||trace.active)&&<div className="study-chat__status-row">
   {id&&shared.activity[id]?<AiStatusLine activity={shared.activity[id]} phase={shared.phases[id]||''}/>:<span className="study-chat__status-spacer" aria-hidden="true"/>}
   {trace.active&&<PrismButton type="button" className="study-trace-button study-chat__view-graph" aria-label="View retrieval trace in graph" title="View retrieval trace in graph" onClick={()=>{if(onViewTraceInGraph)onViewTraceInGraph();else trace.viewInGraph();}}>View in graph</PrismButton>}
  </div>}
  {!hideComposerForOnboarding&&id&&shared.errors[id]&&<div className="study-chat__error-row"><PrismButton type="button" className="study-chat__retry" onClick={retryLastResponse}>Retry response</PrismButton></div>}
  {!emptyConversation&&unconfigured&&!researchMode&&<div className="study-chat__config-callout" role="alert">
   <span>No AI model is configured yet.</span>
   {onOpenSettings&&<PrismButton type="button" onClick={onOpenSettings}>AI settings</PrismButton>}
  </div>}
  {agent&&id&&<AgentReview key={vaultPath} onVaultChanged={onVaultChanged} onMessage={async text=>{const row=await knowledge.appendChat(id,'assistant',text,JSON.stringify({agent:true}));await sharedStudy.refreshMessage(vaultPath,id,row);}}/>}
  {!hideComposerForOnboarding&&<PromptBar value={input} onChange={setInput} onSend={send} running={running} onStop={()=>id?sharedStudy.cancel(vaultPath,id):Promise.resolve()} model={conversationModel} disabled={!researchMode&&(unavailable||unconfigured)} placeholder={researchDepth==='deep'?'Deep research a topic…':researchDepth==='discover'?'Research a topic…':undefined} extra={<>
   {agent&&<>
   <span data-approval-control><PrismButton type="button" aria-pressed={autoApprove} aria-label={`Approve for me ${autoApprove?'ON':'OFF'}`} aria-description={!autoApprove?'Vault changes wait for your approval.':undefined} title={`Approve for me ${autoApprove?'ON':'OFF'}`} onClick={toggleAutoApprove} icon={<ShieldCheck size={14} aria-hidden="true" filled={autoApprove}/>} /></span>
   {autoApprove&&<span data-approval-control><PrismButton type="button" className="prompt-bar__info" aria-label="Approval details" title="Approval details" aria-expanded={noticeOpen} onClick={()=>setNoticeOpen(open=>!open)} icon={<Info size={14} aria-hidden="true"/>} /></span>}
   {autoApprove&&noticeOpen&&<div ref={noticeRef} className="prompt-bar__notice" role="dialog" aria-label="Approval details">
    <div className="prompt-bar__notice-head"><strong>Approve for me</strong><PrismButton type="button" aria-label="Close approval details" title="Close" onClick={()=>setNoticeOpen(false)} icon={<X size={14} aria-hidden="true"/>} /></div>
    <p>Vault changes auto-approve here; external requests still ask.</p>
   </div>}
   </>}
   <div className="ai-search-control" ref={searchMenuRoot}><PrismButton type="button" title="Let the AI search the web" aria-label="Web search" aria-pressed={webEnabled} onClick={()=>setWebEnabled(value=>!value)} icon={<Search size={14} aria-hidden="true" filled={webEnabled}/>}/><span ref={searchMenuTrigger}><PrismButton type="button" className="ai-search-caret" aria-label="Search options" aria-haspopup="menu" aria-expanded={searchMenu} aria-controls={searchMenu?'ai-search-menu':undefined} onClick={()=>setSearchMenu(value=>!value)} icon={<ChevronDown size={13} aria-hidden="true"/>}/></span>{searchMenu&&<div id="ai-search-menu" ref={searchMenuBody} className="ai-search-menu" role="menu" aria-label="Search options"><PrismButton type="button" role="menuitemcheckbox" aria-checked={webEnabled} tabIndex={-1} onClick={()=>chooseSearchOption(()=>setWebEnabled(value=>!value))}>Web search<span className="ai-search-menu__state">{webEnabled?'On':'Off'}</span></PrismButton><PrismButton type="button" role="menuitemcheckbox" aria-checked={researchDepth==='discover'} tabIndex={-1} onClick={()=>chooseSearchOption(()=>setResearchDepth(depth=>depth==='discover'?null:'discover'))}>Quick research<span className="ai-search-menu__state">{researchDepth==='discover'?'On':'Off'}</span></PrismButton><PrismButton type="button" role="menuitemcheckbox" aria-checked={researchDepth==='deep'} tabIndex={-1} onClick={()=>chooseSearchOption(()=>setResearchDepth(depth=>depth==='deep'?null:'deep'))}>Deep research<span className="ai-search-menu__state">{researchDepth==='deep'?'On':'Off'}</span></PrismButton></div>}</div>
  </>} onContext={onSources} context={linked?`${linked.sourceIds.length} sources`:collectionId&&!detail?`${collections.find(c=>c.id===collectionId)?.sourceIds.length??0} sources`:undefined}/>}
  {!hideComposerForOnboarding&&unavailable&&!researchMode&&<p role="alert">This model was removed. Choose another.</p>}
  {!hideComposerForOnboarding&&id&&shared.paused[id]&&<PrismButton disabled={shared.running[id]} onClick={()=>void sharedStudy.sendAgent(vaultPath,id,'Continue the paused task',config,provider,true,{webEnabled,readOnly:!agent})}>Continue agent</PrismButton>}
 </section>;
}
