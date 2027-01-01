import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { knowledge } from '../../services/knowledge';
import { listen } from '@tauri-apps/api/event';
import { study, sharedStudy, useSharedStudy, STUDY_TOOLS, type Artifact, type ArtifactDetail, type Collection, type StudySource, type ToolKind } from '../../services/study';
import { useDialog } from '../DialogProvider';
import { SharedChat, type ChatModelPicker } from './SharedChat';
import { ArtifactView, STUDY_EXPORT_FORMATS, studyExportLabel } from './ArtifactView';
import { normalizeNoteSourceId, normalizeSourceId, normalizeSourcePath } from '../../utils/sourcePaths';
import { parentRelativePathOf } from '../../utils/vaultTree';
import './study.css';
import '../ui/notebook-tokens.css';
import { NotebookLibrary } from './NotebookLibrary';
import { StudyPanels, type StudyPane } from './StudyPanels';
import { Plus, ArrowLeft, FileText, FilePlus, MoreHorizontal, Table2, ListChecks, Layers, Headphones, Presentation, Network, SlidersHorizontal, ChevronDown, Search, Telescope, Globe, ArrowUp, ArrowDown, RotateCcw, Download, Trash2, Eye, Upload, X } from '../icons';
import { StatusMark, type StatusState } from '../ui/StatusMark';
import { useContextMenu, type ContextMenuEntry } from '../../services/contextMenuBus';
import type { NotebookResearchRequest, NotebookSourceChooserActions, NotebookSourceChooserState, NotebookSourceTreeInvalidation, NotebookWebSourcePreview, OmniRouteConfig, ResearchDepth, StudyFolderSourceIdsResponse, StudySourceIdsForPathsResponse, StudyTaskProgressEvent } from '../../types';
import { normalizeVaultPath } from '../../types';
import { ResearchPanel } from '../research/ResearchPanel';
import { PrismButton, PrismInput } from '../glisse';
import { StudyMenu } from './StudyMenu';
import { toast } from '../../services/toast';
import { appController, type UiNotebookAction } from '../../services/appController';

/** One study-tool generation run with its own lifecycle status. */
interface GenerationTask { id: string; jobId?:string; progress?:number; collectionId: string; instructions: string; artifactId?: string; kind: ToolKind; parentId: string | null; status: 'preparing' | 'generating' | 'done' | 'failed' | 'cancelled'; error?: string; tier?: 'quick'|'standard'|'heavy'; stage?: string }
const TASK_STATUS: Record<GenerationTask['status'], StatusState> = { preparing: 'pending', generating: 'running', done: 'done', failed: 'failed', cancelled: 'cancelled' };
const TIER_FOR_KIND: Record<ToolKind, 'quick'|'standard'|'heavy'> = { flashcards: 'quick', quiz: 'quick', table: 'quick', mindmap: 'quick', slides: 'standard', podcast: 'heavy' };
const TIER_LABEL: Record<'quick'|'standard'|'heavy', string> = { quick: 'Quick', standard: 'Standard', heavy: 'Heavy' };
const STUDY_TOOL_ICONS = {table:Table2,quiz:ListChecks,flashcards:Layers,podcast:Headphones,slides:Presentation,mindmap:Network};

export function StudyWorkspace({vaultPath,onImport,onOpenNote,onOpenSettings,unsavedPaths=[],config,modelPicker,onVaultChanged,onConfigChange,onSourceChooserStateChange,registerSourceChooserActions,onRevealSourcesSidebar,researchRequest,onResearchRequestHandled,workspaceOpen=true,sourceInvalidation=null}:{vaultPath:string;onImport:()=>void;onOpenNote:(path:string)=>void;onOpenSettings:()=>void;unsavedPaths?:string[];config:OmniRouteConfig;modelPicker?:ChatModelPicker;onVaultChanged?:()=>void;onConfigChange?:(patch:Partial<OmniRouteConfig>)=>void|Promise<unknown>;onSourceChooserStateChange?:(state:NotebookSourceChooserState)=>void;registerSourceChooserActions?:(actions:NotebookSourceChooserActions|null)=>void;onRevealSourcesSidebar?:()=>void;researchRequest?:NotebookResearchRequest|null;onResearchRequestHandled?:()=>void;workspaceOpen?:boolean;sourceInvalidation?:NotebookSourceTreeInvalidation|null}){
 const [library,setLibrary]=useState(true);const [allMaterials,setAllMaterials]=useState<Artifact[]>([]);
 const dialogs=useDialog();const shared=useSharedStudy(vaultPath);
 const [collections,setCollections]=useState<Collection[]>([]);const [selected,setSelected]=useState('');const [sources,setSources]=useState<StudySource[]>([]);const [notes,setNotes]=useState<StudySource[]>([]);const [pane,setPane]=useState<StudyPane>('chat');
 const [viewers,setViewers]=useState<Record<string,ArtifactDetail>>({});const [artifactByNotebook,setArtifactByNotebook]=useState<Record<string,string>>({});
 const [artifacts,setArtifacts]=useState<Artifact[]>([]);const [detail,setDetail]=useState<ArtifactDetail|null>(null);const [instructions,setInstructions]=useState('');const [busy,setBusy]=useState(false);const [tasks,setTasks]=useState<GenerationTask[]>([]);const cancelled=useRef(new Set<string>());const [sourcePreview,setSourcePreview]=useState<StudySource|null>(null);const [workers,setWorkers]=useState<{active:number|null;max:number}>({active:null,max:4});
 const [pendingSourcePaths,setPendingSourcePaths]=useState<Map<string,boolean>>(()=>new Map());
 const [pendingArtifact,setPendingArtifact]=useState('');
 const [justCreated,setJustCreated]=useState<string[]>([]);
 const justCreatedTimers=useRef(new Map<string, number>());
 const [revealRevision,setRevealRevision]=useState(0);
 const [configure,setConfigure]=useState<ToolKind|null>(null);const generationDialog=useRef<HTMLDialogElement>(null);
 const [research,setResearch]=useState<{key:number;query:string;depth:ResearchDepth;autoStart?:boolean}|null>(null);const [researchMenu,setResearchMenu]=useState(false);const researchMenuRoot=useRef<HTMLDivElement>(null);const researchMenuBody=useRef<HTMLDivElement>(null);const researchTrigger=useRef<HTMLSpanElement>(null);const [researchPos,setResearchPos]=useState({left:0,top:0});
 useLayoutEffect(()=>{
  if(!researchMenu)return;
  const rect=researchTrigger.current?.getBoundingClientRect();if(!rect)return;
  const width=researchMenuBody.current?.offsetWidth??184;const height=researchMenuBody.current?.offsetHeight??0;const margin=8;const gap=4;
  const left=Math.max(margin,Math.min(rect.right-width,window.innerWidth-width-margin));
  let top=rect.bottom+gap;if(top+height>window.innerHeight-margin)top=Math.max(margin,rect.top-height-gap);
  setResearchPos({left,top});
 },[researchMenu]);
 useEffect(()=>{
  if(!researchMenu)return;
  const outside=(event:PointerEvent)=>{const target=event.target as Node;if(!researchMenuRoot.current?.contains(target)&&!researchMenuBody.current?.contains(target))setResearchMenu(false);};
  const escape=(event:KeyboardEvent)=>{if(event.key==='Escape'){setResearchMenu(false);researchTrigger.current?.querySelector<HTMLButtonElement>('button')?.focus();}};
  document.addEventListener('pointerdown',outside);document.addEventListener('keydown',escape);
  return()=>{document.removeEventListener('pointerdown',outside);document.removeEventListener('keydown',escape);};
 },[researchMenu]);
 const isWebSource=(source:StudySource)=>source.kind==='web'||source.id.startsWith('web:');
 useEffect(()=>{if(configure){generationDialog.current?.showModal();return()=>generationDialog.current?.close();}},[configure]);
 const alive=useRef(true);const workspaceActiveRef=useRef(workspaceOpen);workspaceActiveRef.current=workspaceOpen;const current=useRef(selected);current.current=selected;const operation=useRef(0);const previewOperation=useRef(0);const notesRevision=useRef(0);
 const addImportsRef=useRef<(found:StudySource[])=>Promise<void>>(async()=>{});
 useEffect(()=>{alive.current=true;return()=>{alive.current=false;operation.current++;justCreatedTimers.current.forEach(timer=>window.clearTimeout(timer));justCreatedTimers.current.clear();};},[]);
 function notifyError(e:unknown){if(alive.current)toast.error(String((e as Error)?.message??e),{key:'study-error',title:'Notebook error'});}
 const active=collections.find(c=>c.id===selected);
 const openResearchRun=(depth:ResearchDepth)=>{setResearchMenu(false);setResearch({key:Date.now(),query:active?.title??'',depth,autoStart:false});};
 // Vault Sidebar Research action: open straight into the active notebook (or
 // attach to the first notebook when arriving from another view). Each request
 // key is consumed exactly once; subsequent library/back-navigation changes
 // must never re-trigger the handler and snap the user back into the notebook.
 const handledResearchRequest=useRef<number|null>(null);
 const selectFirstAfterCollectionsLoad=useRef(false);
 const researchRequestHandledRef=useRef(onResearchRequestHandled);researchRequestHandledRef.current=onResearchRequestHandled;
 useEffect(()=>{
  if(!researchRequest)return;
  if(handledResearchRequest.current===researchRequest.key)return;
  handledResearchRequest.current=researchRequest.key;
  setLibrary(false);
  if(selected){
   selectFirstAfterCollectionsLoad.current=false;
  } else if(collections.length){
   setSelected(collections[0].id);
   selectFirstAfterCollectionsLoad.current=false;
  } else {
   selectFirstAfterCollectionsLoad.current=true;
  }
  const target=collections.find(c=>c.id===selected)??collections[0];
  setResearch({key:researchRequest.key,query:researchRequest.query??target?.title??'',depth:researchRequest.depth,autoStart:false});
  researchRequestHandledRef.current?.();
 },[researchRequest?.key,researchRequest?.depth,researchRequest?.query,collections,selected]);
 const announceCollectionsChanged=()=>{try{window.dispatchEvent(new CustomEvent('study-collections-changed',{detail:{vaultPath}}));}catch{/* non-browser environment */}};
 const lastSession=useRef<string|null>(null);useEffect(()=>{const session=shared.active;if(session&&session!==lastSession.current){const linked=shared.details[session]?.collectionId;if(linked){setSelected(linked);setLibrary(false);}lastSession.current=session;}},[shared.active,shared.details]);
 // Server-confirmed collections vs optimistic source overrides live in refs so
 // queued saves always diff against the real revision while the UI updates on
 // click. `collections` state is the effective (optimistic) view.
 const serverCollectionsRef=useRef<Collection[]>([]);
 const optimisticSourceIdsRef=useRef<Map<string,string[]>>(new Map());
 const resolvedSourcesRef=useRef<Map<string,StudySource>>(new Map());
 const collectionsRef=useRef<Collection[]>([]);
 const normalizeCollection=(row:Collection):Collection=>({...row,sourceIds:(row.sourceIds??[]).map(normalizeSourceId).filter(Boolean)});
 const sameIdList=(a:string[],b:string[])=>{const left=a.map(normalizeSourceId).filter(Boolean);const right=b.map(normalizeSourceId).filter(Boolean);return left.length===right.length&&left.every((id,index)=>id===right[index]);};
 const syncCollectionsView=()=>{
  const effective=serverCollectionsRef.current.map(row=>{
   const override=optimisticSourceIdsRef.current.get(row.id);
   return override?{...row,sourceIds:override}:row;
  });
  collectionsRef.current=effective;
  if(alive.current)setCollections(effective);
 };
 const commitServerCollection=(rowRaw:Collection)=>{
  const row=normalizeCollection(rowRaw);
  serverCollectionsRef.current=serverCollectionsRef.current.some(item=>item.id===row.id)?serverCollectionsRef.current.map(item=>item.id===row.id?row:item):[...serverCollectionsRef.current,row];
  const override=optimisticSourceIdsRef.current.get(row.id);
  if(override&&sameIdList(override,row.sourceIds))optimisticSourceIdsRef.current.delete(row.id);
  syncCollectionsView();
  return row;
 };
 const applyOptimisticSourceIds=(collectionId:string,nextIds:string[])=>{
  const normalized=Array.from(new Set(nextIds.map(normalizeSourceId).filter(Boolean)));
  const server=serverCollectionsRef.current.find(row=>row.id===collectionId);
  if(server&&sameIdList(server.sourceIds,normalized))optimisticSourceIdsRef.current.delete(collectionId);
  else optimisticSourceIdsRef.current.set(collectionId,normalized);
  syncCollectionsView();
 };
 const loadCollections=useCallback(async()=>{
  const rows=await study.request<Collection[]>(vaultPath,'collections');
  if(!alive.current)return;
  serverCollectionsRef.current=(Array.isArray(rows)?rows:[]).map(normalizeCollection);
  for(const [id,override] of Array.from(optimisticSourceIdsRef.current)){
   const server=serverCollectionsRef.current.find(row=>row.id===id);
   if(!server||sameIdList(server.sourceIds,override))optimisticSourceIdsRef.current.delete(id);
  }
  syncCollectionsView();
  if(selectFirstAfterCollectionsLoad.current&&serverCollectionsRef.current.length){
   selectFirstAfterCollectionsLoad.current=false;
   const first=serverCollectionsRef.current[0].id;
   setSelected(current=>current||first);
  }
  // eslint-disable-next-line react-hooks/exhaustive-deps
 },[vaultPath]);
 useEffect(()=>{void study.request<Artifact[]>(vaultPath,'artifacts').then(setAllMaterials).catch(()=>{});void loadCollections().catch(e=>notifyError(e));},[loadCollections]);
 // App-level notebook toggles (context-menu Add to Notebook / New notebook)
 // announce their saves so the open notebook refreshes its sources.
 useEffect(()=>{
  const onCollectionsChanged=(event:Event)=>{
   const detail=(event as CustomEvent<{vaultPath?:string;fromApp?:boolean}>).detail;
   if(!detail?.fromApp)return;
   if(detail.vaultPath&&normalizeVaultPath(detail.vaultPath)!==normalizeVaultPath(vaultPath))return;
   void loadCollections().catch(e=>notifyError(e));
   void refreshSelectionRef.current().catch(()=>{});
  };
  window.addEventListener('study-collections-changed',onCollectionsChanged);
  return ()=>window.removeEventListener('study-collections-changed',onCollectionsChanged);
 },[vaultPath,loadCollections]);
 const loadNotes=useCallback(async()=>{const revision=++notesRevision.current;const page=await study.request<{items:StudySource[]}>(vaultPath,'notes',{query:'',offset:0});if(alive.current&&revision===notesRevision.current){setNotes(page.items);}},[vaultPath]);
 useEffect(()=>{const timer=setTimeout(()=>void loadNotes().catch(e=>notifyError(e)),180);return()=>clearTimeout(timer);},[loadNotes]);
 const refreshSelection=useCallback(async()=>{if(!selected){setSources([]);setArtifacts([]);return;}const [sourceRows,materials]=await Promise.all([study.request<StudySource[]>(vaultPath,'sources',{collectionId:selected}),study.request<Artifact[]>(vaultPath,'artifacts',{collectionId:selected})]);if(alive.current&&current.current===selected){setSources(sourceRows);setArtifacts(materials);}},[vaultPath,selected]);
 useEffect(()=>{operation.current++;previewOperation.current++;setDetail(viewers[artifactByNotebook[selected]]??null);setSourcePreview(null);void refreshSelection().catch(e=>notifyError(e));},[refreshSelection]);
 useEffect(()=>{
  let timer:number|null=null;
  const subscription=listen('knowledge-event',()=>{
   if(!workspaceActiveRef.current)return;
   if(timer!==null)window.clearTimeout(timer);
   timer=window.setTimeout(()=>{
    timer=null;
    if(!workspaceActiveRef.current)return;
    void loadNotes().catch(()=>{});
    void refreshSelection().catch(()=>{});
    if(detail)void openArtifact(detail.artifact.id).catch(()=>{});
   },300);
  });
  return()=>{if(timer!==null)window.clearTimeout(timer);void subscription.then(stop=>stop()).catch(()=>{});};
 },[loadNotes,refreshSelection,detail?.artifact.id]);
 useEffect(()=>{
  const handler=(event:Event)=>{
   const {paths,vault}=(event as CustomEvent<{paths:string[];vault:string}>).detail;
   if(vault!==vaultPath||!current.current)return;
   void study.request<StudySource[]>(vaultPath,'importedPaths',{paths}).then(found=>{
    if(!alive.current||!found.length)return;
    toast.success(`${found.length} imported ${found.length===1?'note is':'notes are'} ready.`,{
     key:'study-new-imports',
     title:'Imports ready',
     action:{label:'Add to collection',onClick:()=>addImportsRef.current(found)},
    });
   }).catch(e=>notifyError(e));
  };
  window.addEventListener('study-import-published',handler);return()=>window.removeEventListener('study-import-published',handler);
 },[vaultPath]);
 const run=async(fn:()=>Promise<unknown>)=>{setBusy(true);toast.dismissKey('study-error');try{await fn();}catch(e){notifyError(e);}finally{if(alive.current)setBusy(false);}};
 const validateTitle=(title:string,id?:string)=>{if(collections.some(c=>c.id!==id&&c.title.trim().toLowerCase()===title.trim().toLowerCase()))throw new Error('A notebook with this name already exists');};
 const renameNotebook=(notebook:Collection)=>run(async()=>{const title=await dialogs.prompt('Notebook name',{initialValue:notebook.title,title:'Rename notebook',confirmLabel:'Rename'});if(!title?.trim())return;validateTitle(title,notebook.id);const row=await study.request<Collection>(vaultPath,'saveCollection',{...notebook,sourceIds:(notebook.sourceIds??[]).map(normalizeSourceId),title:title.trim()});if(alive.current){commitServerCollection(row);announceCollectionsChanged();}});
 const coverNotebook=async(notebook:Collection,cover:string)=>{const row=await study.request<Collection>(vaultPath,'setCollectionCover',{id:notebook.id,revision:notebook.revision,cover});if(alive.current)commitServerCollection(row);};
 const deleteNotebook=(notebook:Collection)=>run(async()=>{
  if(tasks.some(t=>t.collectionId===notebook.id&&(t.status==='preparing'||t.status==='generating')))throw new Error('Wait for this notebook’s tools to finish or cancel them before deleting.');
  if(!await dialogs.confirm(`Delete “${notebook.title}” and its study materials? Source notes and chat history will be kept.`,{title:'Delete notebook',confirmLabel:'Delete notebook',danger:true}))return;
  await study.request(vaultPath,'deleteCollection',{id:notebook.id,revision:notebook.revision});if(!alive.current)return;
  serverCollectionsRef.current=serverCollectionsRef.current.filter(c=>c.id!==notebook.id);optimisticSourceIdsRef.current.delete(notebook.id);syncCollectionsView();
  setAllMaterials(rows=>rows.filter(a=>a.collectionId!==notebook.id));setViewers(rows=>Object.fromEntries(Object.entries(rows).filter(([,v])=>v.artifact.collectionId!==notebook.id)));setTasks(rows=>rows.filter(t=>t.collectionId!==notebook.id));setArtifactByNotebook(rows=>Object.fromEntries(Object.entries(rows).filter(([id])=>id!==notebook.id)));
  if(selected===notebook.id){setSelected('');setDetail(null);setSources([]);setArtifacts([]);}setLibrary(true);
  announceCollectionsChanged();
  sharedStudy.detachCollection(vaultPath,notebook.id);
 });
 const saveCollection=async(sourceIds:string[],title=active?.title)=>{if(!active||!title)return;validateTitle(title,active.id);const row=await study.request<Collection>(vaultPath,'saveCollection',{...active,title,sourceIds:sourceIds.map(normalizeSourceId)});if(alive.current){commitServerCollection(row);announceCollectionsChanged();await refreshSelection();}};
 // --- Notebook sidebar source chooser bridge --------------------------------
 // The sidebar speaks vault-relative note paths, while a collection stores
 // resolved source IDs. These helpers map between the two (normalizing bare
 // note IDs to `note:<id>`), serialize source saves with revision-conflict
 // retry, and publish the active selection for App -> Sidebar checkboxes.
 const sourceSaveQueue=useRef<Promise<unknown>>(Promise.resolve());
 const selectedRef=useRef(selected);selectedRef.current=selected;
 const sourcesRef=useRef(sources);sourcesRef.current=sources;
 const notesRef=useRef(notes);notesRef.current=notes;
 const activeRef=useRef(active);activeRef.current=active;
 const refreshSelectionRef=useRef(refreshSelection);refreshSelectionRef.current=refreshSelection;
 const pendingPathTokensRef=useRef<Map<string,number>>(new Map());
 const toggleTokenRef=useRef(0);
 const showSourceNotice=(message:string)=>{
  if(!alive.current)return;
  toast.success(message,{key:'study-source-notice',durationMs:4200});
 };
 const toRelativeVaultPath=(ref:string,vault:string)=>{
  const raw=String(ref??'').trim().replace(/\\/g,'/');
  if(!raw)return '';
  const normalizedVault=String(vault??'').trim().replace(/\\/g,'/').replace(/^\/\/\?[\\/]/,'').replace(/\/+$/,'');
  let relative=raw;
  if(normalizedVault){
   const vaultLower=normalizedVault.toLowerCase();
   const rawLower=raw.toLowerCase();
   if(rawLower===vaultLower)relative='';
   else if(rawLower.startsWith(`${vaultLower}/`))relative=raw.slice(normalizedVault.length+1);
  }
  return relative.replace(/^\/+/,'');
 };
 const sourceIdPathCacheRef=useRef<Map<string,string>>(new Map());
 const sourceIdPathPendingRef=useRef<Set<string>>(new Set());
 const sourceIdPathRequestSeqRef=useRef<Map<string,number>>(new Map());
 const sourceIdPathRequestCounterRef=useRef(0);
 const [sourceIdPathCacheVersion,setSourceIdPathCacheVersion]=useState(0);
 const requestSourceIdsForPaths=(rawPaths:string[]):Promise<boolean>=>{
  const vault=vaultPath;
  if(!vault||!Array.isArray(rawPaths)||rawPaths.length===0)return Promise.resolve(true);
  const entries:Array<{path:string;norm:string}>=[];const seen=new Set<string>();
  for(const raw of rawPaths){
   const clean=String(raw??'').trim();if(!clean)continue;
   const relative=toRelativeVaultPath(clean,vault)||clean;
   const norm=normalizeSourcePath(relative);
   if(!norm||seen.has(norm)||sourceIdPathCacheRef.current.has(norm)||sourceIdPathPendingRef.current.has(norm))continue;
   seen.add(norm);entries.push({path:relative,norm});
  }
  if(entries.length===0)return Promise.resolve(true);
  const tasks:Promise<boolean>[]=[];
  for(let offset=0;offset<entries.length;offset+=1000){
   const chunk=entries.slice(offset,offset+1000);
   const seqs=new Map<string,number>();
   for(const entry of chunk){
    sourceIdPathPendingRef.current.add(entry.norm);
    const seq=++sourceIdPathRequestCounterRef.current;
    seqs.set(entry.norm,seq);
    sourceIdPathRequestSeqRef.current.set(entry.norm,seq);
   }
   tasks.push(study.request<StudySourceIdsForPathsResponse>(vault,'sourceIdsForPaths',{paths:chunk.map(entry=>entry.path)})
    .then(response=>{
     if(!alive.current)return true;
     const items=Array.isArray(response?.items)?response.items:[];
     let changed=false;
     for(const item of items){
      if(!item?.path||!item?.sourceId)continue;
      const relative=toRelativeVaultPath(String(item.path),vault)||String(item.path);
      const norm=normalizeSourcePath(relative);
      const id=normalizeNoteSourceId(item.sourceId);
      if(!norm||!id)continue;
      const expectedSeq=seqs.get(norm);
      if(expectedSeq===undefined||sourceIdPathRequestSeqRef.current.get(norm)!==expectedSeq)continue;
      if(sourceIdPathCacheRef.current.get(norm)!==id){
       sourceIdPathCacheRef.current.set(norm,id);changed=true;
      }
     }
     for(const entry of chunk){
      if(sourceIdPathRequestSeqRef.current.get(entry.norm)===seqs.get(entry.norm)){
       sourceIdPathRequestSeqRef.current.delete(entry.norm);
       sourceIdPathPendingRef.current.delete(entry.norm);
      }
     }
     if(changed)setSourceIdPathCacheVersion(version=>version+1);
     return true;
    })
    .catch(()=>{
     for(const entry of chunk){
      if(sourceIdPathRequestSeqRef.current.get(entry.norm)===seqs.get(entry.norm)){
       sourceIdPathRequestSeqRef.current.delete(entry.norm);
       sourceIdPathPendingRef.current.delete(entry.norm);
      }
     }
     return false;
    }));
  }
  return Promise.all(tasks).then(results=>results.every(Boolean));
 };
 const findKnownSourceId=(ref:string)=>{
  const clean=ref.trim();if(!clean)return null;
  if(/^(web|doc):/.test(clean))return clean;
  if(clean.startsWith('note:')){
   const normalized=normalizeSourceId(clean);
   const all=[...sourcesRef.current,...notesRef.current,...resolvedSourcesRef.current.values()];
   if(all.some(source=>normalizeNoteSourceId(source.id)===normalized))return normalized;
   if((activeRef.current?.sourceIds??[]).some(id=>normalizeSourceId(id)===normalized))return normalized;
   return normalized;
  }
  const relative=toRelativeVaultPath(clean,vaultPath)||clean;
  const relNorm=normalizeSourcePath(relative);
  const wantedId=normalizeNoteSourceId(clean);
  const all=[...sourcesRef.current,...notesRef.current,...resolvedSourcesRef.current.values()];
  const direct=all.find(source=>normalizeNoteSourceId(source.id)===wantedId);
  if(direct)return normalizeNoteSourceId(direct.id);
  const byPath=relNorm?all.find(source=>!isWebSource(source)&&normalizeSourcePath(source.path)===relNorm):undefined;
  if(byPath)return normalizeNoteSourceId(byPath.id);
  const bySuffix=relNorm?all.find(source=>!isWebSource(source)&&normalizeSourcePath(source.path).endsWith(`/${relNorm}`)):undefined;
  if(bySuffix)return normalizeNoteSourceId(bySuffix.id);
  if((activeRef.current?.sourceIds??[]).some(id=>normalizeNoteSourceId(id)===wantedId))return wantedId;
  return null;
 };
 const rememberResolvedSource=(source:StudySource)=>{
  const pathNorm=normalizeSourcePath(source.path);
  const id=normalizeNoteSourceId(source.id);
  if(pathNorm)resolvedSourcesRef.current.set(pathNorm,{...source,id});
  else resolvedSourcesRef.current.set(id,{...source,id});
 };
 const resolveSourceId=async(ref:string):Promise<string|null>=>{
  const clean=ref.trim();if(!clean)return null;
  if(/^(web|doc):/.test(clean))return clean;
  const known=findKnownSourceId(clean);if(known)return known;
  if(clean.startsWith('note:'))return normalizeNoteSourceId(clean);
  const relative=toRelativeVaultPath(clean,vaultPath)||clean;
  const relNorm=normalizeSourcePath(relative);
  const wantedId=normalizeNoteSourceId(clean);
  const base=(relNorm.split('/').pop()??relNorm).replace(/\.md$/i,'');
  const requests:Record<string,unknown>[]=[];
  if(relative)requests.push({path:relative,offset:0});
  requests.push({query:relNorm,offset:0});
  if(base&&base!==relNorm)requests.push({query:base,offset:0});
  requests.push({query:'',offset:0});
  const matchIn=(items:StudySource[])=>{
   return items.find(source=>normalizeNoteSourceId(source.id)===wantedId)??items.find(source=>!isWebSource(source)&&normalizeSourcePath(source.path)===relNorm)??items.find(source=>!isWebSource(source)&&normalizeSourcePath(source.path).endsWith(`/${relNorm}`))??items.find(source=>normalizeSourcePath(source.id)===relNorm);
  };
  for(const payload of requests){
   try{
    const page=await study.request<{items:StudySource[]}>(vaultPath,'notes',payload);
    const items=page?.items??[];
    const match=matchIn(items);
    if(match){rememberResolvedSource(match);return normalizeNoteSourceId(match.id);}
   }catch{/* try the next lookup */}
  }
  return null;
 };
 const isRevisionConflict=(error:unknown)=>{
  const message=String((error as Error)?.message??error);
  return message.includes('Collection changed')||message.includes('before saving');
 };
 const runSourceMutation=async(collectionId:string,transform:(ids:string[],collection:Collection)=>string[])=>{
  let refreshed=false;
  for(;;){
   const server=serverCollectionsRef.current.find(row=>row.id===collectionId);
   if(!server)throw new Error('Open a notebook before changing sources.');
   const current=server.sourceIds.map(normalizeSourceId).filter(Boolean);
   const next=Array.from(new Set(transform(current,server).map(normalizeSourceId).filter(Boolean)));
   if(sameIdList(current,next)){
    const override=optimisticSourceIdsRef.current.get(collectionId);
    if(override&&sameIdList(override,current)){optimisticSourceIdsRef.current.delete(collectionId);syncCollectionsView();}
    return server;
   }
   try{
    const rowRaw=await study.request<Collection>(vaultPath,'saveCollection',{...server,sourceIds:next});
    const row=commitServerCollection(rowRaw);
    if(alive.current){announceCollectionsChanged();if(selectedRef.current===row.id)await refreshSelectionRef.current().catch(()=>{});}
    return row;
   }catch(error){
    if(!refreshed&&isRevisionConflict(error)){
     refreshed=true;
     try{
      const rows=await study.request<Collection[]>(vaultPath,'collections');
      serverCollectionsRef.current=(Array.isArray(rows)?rows:[]).map(normalizeCollection);
      syncCollectionsView();
     }catch{/* surface the original save failure below */}
     continue;
    }
    optimisticSourceIdsRef.current.delete(collectionId);
    syncCollectionsView();
    throw error;
   }
  }
 };
 const queueSourceMutation=(collectionId:string,transform:(ids:string[],collection:Collection)=>string[])=>{
  const task=()=>runSourceMutation(collectionId,transform);
  const queued=sourceSaveQueue.current.then(task,task);
  sourceSaveQueue.current=queued.then(()=>undefined,()=>undefined);
  return queued;
 };
 const folderSourceCacheRef=useRef<Map<string,StudyFolderSourceIdsResponse>>(new Map());
 const folderSourcePendingRef=useRef<Map<string,Promise<StudyFolderSourceIdsResponse|null>>>(new Map());
 const folderSourceRequestSeqRef=useRef<Map<string,number>>(new Map());
 const folderSourceRequestCounterRef=useRef(0);
 const showSourceLimitNotice=(message:string)=>{
  if(!alive.current)return;
  toast.error(message,{key:'study-source-limit',title:'Notebook source limit',durationMs:6000});
 };
 const resolveFolderSourceIdsList=async(folder:string,collectionId?:string,fresh=false):Promise<StudyFolderSourceIdsResponse|null>=>{
  const vault=vaultPath;const cid=collectionId??selectedRef.current;
  if(!vault||!cid)return null;
  const key=`${cid}\u0000${folder}`;
  if(!fresh){
   const cached=folderSourceCacheRef.current.get(key);
   if(cached)return cached;
   const pending=folderSourcePendingRef.current.get(key);
   if(pending)return pending;
  }
  const seq=++folderSourceRequestCounterRef.current;
  folderSourceRequestSeqRef.current.set(key,seq);
  const request=study.request<StudyFolderSourceIdsResponse>(vault,'folderSourceIds',{folder,limit:500})
   .then(response=>{
    if(folderSourceRequestSeqRef.current.get(key)!==seq)return null;
    folderSourceRequestSeqRef.current.delete(key);
    folderSourcePendingRef.current.delete(key);
    if(!response||!Array.isArray(response.sourceIds))return null;
    const normalized:StudyFolderSourceIdsResponse={
     sourceIds:response.sourceIds.map(normalizeNoteSourceId).filter(Boolean),
     paths:Array.isArray(response.paths)?response.paths:[],
     totalInFolder:Math.max(0,Number(response.totalInFolder)||0),
     truncated:!!response.truncated,
    };
    folderSourceCacheRef.current.set(key,normalized);
    return normalized;
   })
   .catch(()=>{
    if(folderSourceRequestSeqRef.current.get(key)===seq){
     folderSourceRequestSeqRef.current.delete(key);
     folderSourcePendingRef.current.delete(key);
    }
    return null;
   });
  if(!fresh)folderSourcePendingRef.current.set(key,request);
  return request;
 };
 const toggleFolderSource=async(folder:string,checked:boolean)=>{
  const cid=selectedRef.current;
  const collection=collectionsRef.current.find(c=>c.id===cid);
  if(!collection){notifyError(new Error('Open a notebook before changing sources.'));return;}
  try{
   // Always fetch fresh ids so a folder toggle never misses notes added since
   // the cached folder summary was read.
   const info=await resolveFolderSourceIdsList(folder,cid,true);
   const complete=!!info&&!info.truncated&&info.sourceIds.length>=info.totalInFolder;
   if(!complete){
    showSourceLimitNotice('This folder has more than the 500-source limit or an incomplete source list. Narrow the selection to a smaller folder; nothing was changed.');
    return;
   }
   const folderIds=new Set(info.sourceIds.map(normalizeSourceId).filter(Boolean));
   const latest=collectionsRef.current.find(c=>c.id===cid)??collection;
   const current=latest.sourceIds.map(normalizeSourceId).filter(Boolean);
   if(checked){
    const union=Array.from(new Set([...current,...folderIds]));
    if(info.totalInFolder>500||union.length>500){
     showSourceLimitNotice(`Selecting this folder would exceed the 500-source notebook limit (${Math.max(union.length,info.totalInFolder)} sources including those already selected). Nothing was changed.`);
     return;
    }
    applyOptimisticSourceIds(cid,union);
    await queueSourceMutation(cid,ids=>Array.from(new Set([...ids.map(normalizeSourceId).filter(Boolean),...folderIds])));
   }else{
    const next=current.filter(id=>!folderIds.has(id));
    applyOptimisticSourceIds(cid,next);
    await queueSourceMutation(cid,ids=>ids.map(normalizeSourceId).filter(id=>id&&!folderIds.has(id)));
    showSourceNotice('Removed folder sources from this notebook.');
   }
  }catch(e){notifyError(e);}
 };
 useEffect(()=>{
  if(!sourceInvalidation||!sourceInvalidation.token)return;
  const vault=vaultPath;
  const pathKey=(raw:string)=>normalizeSourcePath(toRelativeVaultPath(raw,vault)||raw);
  if(sourceInvalidation.clearAll){
   folderSourceRequestSeqRef.current.clear();
   folderSourcePendingRef.current.clear();
   folderSourceCacheRef.current.clear();
   sourceIdPathRequestSeqRef.current.clear();
   sourceIdPathPendingRef.current.clear();
   sourceIdPathCacheRef.current.clear();
   resolvedSourcesRef.current.clear();
   setSourceIdPathCacheVersion(version=>version+1);
   return;
  }
  const clearFolders=new Set<string>();
  const addFolderChain=(raw:string)=>{
   let folder=normalizeSourcePath(raw);
   while(folder){clearFolders.add(folder);folder=parentRelativePathOf(folder);}
  };
  for(const folder of sourceInvalidation.folders)addFolderChain(folder);
  const folderPrefixes=sourceInvalidation.folderPrefixes.map(folder=>normalizeSourcePath(folder)).filter(Boolean);
  for(const move of sourceInvalidation.movedFolders){addFolderChain(move.oldRelativePath);addFolderChain(move.newRelativePath);}
  for(const folder of sourceInvalidation.removedFolders)addFolderChain(folder);
  for(const folder of sourceInvalidation.addedFolders)addFolderChain(folder);
  const folderMatches=(folder:string)=>{
   const lower=normalizeSourcePath(folder);
   return clearFolders.has(lower)||folderPrefixes.some(prefix=>lower===prefix||lower.startsWith(`${prefix}/`));
  };
  const folderKeyName=(key:string)=>{const sep=key.indexOf('\u0000');return sep>=0?key.slice(sep+1):key;};
  for(const key of Array.from(folderSourceCacheRef.current.keys())){
   if(folderMatches(folderKeyName(key)))folderSourceCacheRef.current.delete(key);
  }
  for(const key of Array.from(folderSourcePendingRef.current.keys())){
   if(folderMatches(folderKeyName(key)))folderSourcePendingRef.current.delete(key);
  }
  for(const key of Array.from(folderSourceRequestSeqRef.current.keys())){
   if(folderMatches(folderKeyName(key)))folderSourceRequestSeqRef.current.delete(key);
  }
  let pathChanged=false;
  const deletePath=(norm:string)=>{
   if(!norm)return;
   if(sourceIdPathCacheRef.current.delete(norm))pathChanged=true;
   if(resolvedSourcesRef.current.delete(norm))pathChanged=true;
   sourceIdPathPendingRef.current.delete(norm);
   sourceIdPathRequestSeqRef.current.delete(norm);
  };
  const movePath=(oldRaw:string,newRaw:string)=>{
   const from=pathKey(oldRaw);const to=pathKey(newRaw);
   if(!from||!to||from===to)return;
   const id=sourceIdPathCacheRef.current.get(from);
   if(id!==undefined){sourceIdPathCacheRef.current.delete(from);sourceIdPathCacheRef.current.set(to,id);pathChanged=true;}
   else if(sourceIdPathCacheRef.current.delete(to))pathChanged=true;
   const resolved=resolvedSourcesRef.current.get(from);
   if(resolved){resolvedSourcesRef.current.delete(from);resolvedSourcesRef.current.set(to,{...resolved,path:newRaw});pathChanged=true;}
   else resolvedSourcesRef.current.delete(to);
   sourceIdPathPendingRef.current.delete(from);sourceIdPathPendingRef.current.delete(to);
   sourceIdPathRequestSeqRef.current.delete(from);sourceIdPathRequestSeqRef.current.delete(to);
  };
  const moveFolderPrefix=(oldRaw:string,newRaw:string)=>{
   const oldPrefix=normalizeSourcePath(oldRaw);const newPrefix=normalizeSourcePath(newRaw);
   if(!oldPrefix||!newPrefix||oldPrefix===newPrefix)return;
   for(const [norm,id] of Array.from(sourceIdPathCacheRef.current)){
    if(norm===oldPrefix||norm.startsWith(`${oldPrefix}/`)){
     const suffix=norm===oldPrefix?'':norm.slice(oldPrefix.length);
     sourceIdPathCacheRef.current.delete(norm);
     sourceIdPathCacheRef.current.set(`${newPrefix}${suffix}`,id);
     pathChanged=true;
    }
   }
   for(const [norm,resolved] of Array.from(resolvedSourcesRef.current)){
    if(norm===oldPrefix||norm.startsWith(`${oldPrefix}/`)){
     const suffix=norm===oldPrefix?'':norm.slice(oldPrefix.length);
     resolvedSourcesRef.current.delete(norm);
     resolvedSourcesRef.current.set(`${newPrefix}${suffix}`,{...resolved,path:`${newRaw}${suffix}`});
     pathChanged=true;
    }
   }
   for(const norm of Array.from(sourceIdPathPendingRef.current)){
    if(norm===oldPrefix||norm.startsWith(`${oldPrefix}/`)||norm===newPrefix||norm.startsWith(`${newPrefix}/`))sourceIdPathPendingRef.current.delete(norm);
   }
   for(const norm of Array.from(sourceIdPathRequestSeqRef.current.keys())){
    if(norm===oldPrefix||norm.startsWith(`${oldPrefix}/`)||norm===newPrefix||norm.startsWith(`${newPrefix}/`))sourceIdPathRequestSeqRef.current.delete(norm);
   }
  };
  const deleteFolderPrefix=(folderRaw:string)=>{
   const prefix=normalizeSourcePath(folderRaw);
   if(!prefix)return;
   for(const norm of Array.from(sourceIdPathCacheRef.current.keys())){
    if(norm===prefix||norm.startsWith(`${prefix}/`))deletePath(norm);
   }
   for(const norm of Array.from(resolvedSourcesRef.current.keys())){
    if(norm===prefix||norm.startsWith(`${prefix}/`))deletePath(norm);
   }
   for(const norm of Array.from(sourceIdPathPendingRef.current)){
    if(norm===prefix||norm.startsWith(`${prefix}/`))deletePath(norm);
   }
  };
  for(const raw of sourceInvalidation.removedPaths)deletePath(pathKey(raw));
  for(const raw of sourceInvalidation.addedPaths)deletePath(pathKey(raw));
  for(const move of sourceInvalidation.movedNotes)movePath(move.oldRelativePath,move.newRelativePath);
  for(const move of sourceInvalidation.movedFolders)moveFolderPrefix(move.oldRelativePath,move.newRelativePath);
  for(const folder of sourceInvalidation.removedFolders)deleteFolderPrefix(folder);
  for(const folder of sourceInvalidation.addedFolders)deleteFolderPrefix(folder);
  if(pathChanged)setSourceIdPathCacheVersion(version=>version+1);
 },[sourceInvalidation]);
 addImportsRef.current=async(found:StudySource[])=>{
  try{
   if(!found.length)return;
   const cid=selectedRef.current;
   const collection=collectionsRef.current.find(c=>c.id===cid);
   if(!collection)throw new Error('Open a notebook before changing sources.');
   const incoming=found.map(n=>normalizeNoteSourceId(n.id)).filter(Boolean);
   const current=collection.sourceIds.map(normalizeSourceId);
   const union=Array.from(new Set([...current,...incoming]));
   if(union.length>500){
    showSourceLimitNotice(`Adding these notes would exceed the 500-source notebook limit (${union.length} sources including those already selected). Nothing was changed.`);
    return;
   }
   applyOptimisticSourceIds(cid,union);
   await queueSourceMutation(cid,ids=>Array.from(new Set([...ids.map(normalizeSourceId),...incoming])));
   toast.success(`Added ${found.length} ${found.length===1?'source':'sources'} to the notebook.`,{key:'study-source-notice',durationMs:4200});
  }catch(e){notifyError(e);}
 };
 const toggleNoteSource=async(notePathOrId:string,checked:boolean)=>{
  const clean=String(notePathOrId??'').trim();if(!clean)return;
  const cid=selectedRef.current;
  if(!collectionsRef.current.some(c=>c.id===cid)){if(checked)notifyError(new Error('Open a notebook before changing sources.'));return;}
  const isPathRef=!/^(note|web|doc):/.test(clean);
  const relNorm=isPathRef?normalizeSourcePath(toRelativeVaultPath(clean,vaultPath)||clean):'';
  const token=++toggleTokenRef.current;
  if(isPathRef&&relNorm){
   pendingPathTokensRef.current.set(relNorm,token);
   setPendingSourcePaths(prev=>{const next=new Map(prev);next.set(relNorm,checked);return next;});
  }
  const clearPending=()=>{
   if(!isPathRef||!relNorm||pendingPathTokensRef.current.get(relNorm)!==token)return;
   pendingPathTokensRef.current.delete(relNorm);
   setPendingSourcePaths(prev=>{if(!prev.has(relNorm))return prev;const next=new Map(prev);next.delete(relNorm);return next;});
  };
  try{
   let id=findKnownSourceId(clean);
   if(!id)id=await resolveSourceId(clean);
   if(isPathRef&&relNorm&&pendingPathTokensRef.current.get(relNorm)!==token)return;
   if(!id){if(checked)throw new Error(`Could not find “${notePathOrId}” in the vault index.`);return;}
   id=normalizeNoteSourceId(id);
   const latest=collectionsRef.current.find(c=>c.id===cid);
   if(!latest)throw new Error('Open a notebook before changing sources.');
   const current=latest.sourceIds.map(normalizeSourceId);
   if(checked&&!current.includes(id)&&current.length>=500){
    showSourceLimitNotice('This notebook already has 500 sources. Remove a source before adding more; nothing was changed.');
    return;
   }
   const nextIds=checked?(current.includes(id)?current:[...current,id]):current.filter(entry=>entry!==id);
   applyOptimisticSourceIds(cid,nextIds);
   await queueSourceMutation(cid,ids=>checked?(ids.includes(id)?ids:[...ids,id]):ids.filter(entry=>entry!==id));
  }catch(e){notifyError(e);}
  finally{clearPending();}
 };
 const removeSource=async(sourceId:string)=>{
  try{
   const id=normalizeSourceId(sourceId);
   const cid=selectedRef.current;
   const collection=collectionsRef.current.find(c=>c.id===cid);
   if(!collection)throw new Error('Open a notebook before changing sources.');
   applyOptimisticSourceIds(cid,collection.sourceIds.map(normalizeSourceId).filter(entry=>entry!==id));
   await queueSourceMutation(cid,ids=>ids.filter(entry=>normalizeSourceId(entry)!==id));
   showSourceNotice('Removed source from this notebook.');
  }catch(e){notifyError(e);}
 };
 const previewSourceForChooser=async(sourceId:string):Promise<NotebookWebSourcePreview|null>=>{
  const fallbackPreview=(row:StudySource):NotebookWebSourcePreview=>({id:row.id,title:row.title,url:row.url??(/^https?:\/\//i.test(row.path)?row.path:undefined),text:row.text??'',missing:row.missing});
  const normalizedId=normalizeSourceId(sourceId);
  try{
   const source=await study.request<StudySource>(vaultPath,'previewSource',{id:sourceId});
   const fallback=sourcesRef.current.find(entry=>normalizeSourceId(entry.id)===normalizedId);
   const row=source??fallback;
   return row?fallbackPreview(row):null;
  }catch(e){
   const fallback=sourcesRef.current.find(entry=>normalizeSourceId(entry.id)===normalizedId);
   if(fallback)return fallbackPreview(fallback);
   notifyError(e);
   return null;
  }
 };
 const webSources=useMemo(()=>sources.filter(isWebSource).map(source=>({id:source.id,title:source.title,url:source.url??(/^https?:\/\//i.test(source.path)?source.path:undefined)})),[sources]);
 const sourceChooserState=useMemo<NotebookSourceChooserState>(()=>{
  const selectedIds=new Set((active?.sourceIds??[]).map(normalizeSourceId).filter(Boolean));
  const sourceIdByPath=new Map<string,string>();
  const selectedPaths=new Set<string>();
  const registerSource=(source:StudySource)=>{
   if(!source||!source.id)return;
   if(!source.path||isWebSource(source))return;
   const norm=normalizeSourcePath(source.path);
   if(!norm)return;
   const id=normalizeNoteSourceId(source.id);
   sourceIdByPath.set(norm,id);
   if(selectedIds.has(id))selectedPaths.add(norm);
  };
  for(const source of notes)registerSource(source);
  for(const source of sources)registerSource(source);
  for(const source of resolvedSourcesRef.current.values())registerSource(source);
  for(const [path,id] of sourceIdPathCacheRef.current){
   const normalizedId=normalizeNoteSourceId(id);
   if(!path||!normalizedId)continue;
   sourceIdByPath.set(path,normalizedId);
   if(selectedIds.has(normalizedId))selectedPaths.add(path);
  }
  for(const [path,checked] of pendingSourcePaths){
   if(checked)selectedPaths.add(path);
   else selectedPaths.delete(path);
  }
  return {enabled:!!active&&!library,notebookId:active?.id??null,notebookTitle:active?.title??'',selectedSourceIds:selectedIds,sourceIdByPath,selectedSourcePaths:selectedPaths,webSources};
 },[active,library,sources,notes,webSources,pendingSourcePaths,sourceIdPathCacheVersion]);
 const sourceChooserStateRef=useRef(onSourceChooserStateChange);sourceChooserStateRef.current=onSourceChooserStateChange;
 useEffect(()=>{sourceChooserStateRef.current?.(sourceChooserState);},[sourceChooserState]);
 useEffect(()=>{if(sourceChooserState.enabled)toast.dismissKey('study-source-notice');},[sourceChooserState.enabled,sourceChooserState.notebookId]);
 const registerSourceRef=useRef(registerSourceChooserActions);registerSourceRef.current=registerSourceChooserActions;
 // Stable action surface for App -> Sidebar; callbacks live in refs so they
 // always see this render's latest vaultPath/selection/collections.
 const toggleNoteSourceRef=useRef(toggleNoteSource);toggleNoteSourceRef.current=toggleNoteSource;
 const removeSourceRef=useRef(removeSource);removeSourceRef.current=removeSource;
 const previewSourceForChooserRef=useRef(previewSourceForChooser);previewSourceForChooserRef.current=previewSourceForChooser;
 const requestSourceIdsForPathsRef=useRef(requestSourceIdsForPaths);requestSourceIdsForPathsRef.current=requestSourceIdsForPaths;
 const resolveFolderSourceIdsRef=useRef(resolveFolderSourceIdsList);resolveFolderSourceIdsRef.current=resolveFolderSourceIdsList;
 const toggleFolderSourceRef=useRef(toggleFolderSource);toggleFolderSourceRef.current=toggleFolderSource;
 const sourceChooserActions=useMemo<NotebookSourceChooserActions>(()=>({
  toggleNoteSource:(notePathOrId,checked)=>{void toggleNoteSourceRef.current(notePathOrId,checked);},
  removeSource:(sourceId)=>{void removeSourceRef.current(sourceId);},
  previewSource:(sourceId)=>previewSourceForChooserRef.current(sourceId),
  requestSourceIdsForPaths:(paths)=>{requestSourceIdsForPathsRef.current(paths);},
  resolveFolderSourceIds:(folder)=>resolveFolderSourceIdsRef.current(folder),
  toggleFolderSource:(folder,checked)=>{void toggleFolderSourceRef.current(folder,checked);},
 }),[]);
 useEffect(()=>{
  const register=registerSourceRef.current;if(!register)return;
  register(sourceChooserActions);
  return ()=>register(null);
 },[sourceChooserActions]);
 const create=()=>run(async()=>{const title=await dialogs.prompt('Notebook name');if(!title?.trim())return;validateTitle(title);const row=await study.request<Collection>(vaultPath,'saveCollection',{title:title.trim(),sourceIds:[]});await loadCollections();setSelected(row.id);setLibrary(false);announceCollectionsChanged();});
 const openArtifact=async(id:string)=>{const revision=++operation.current;const d=await study.request<ArtifactDetail>(vaultPath,'artifact',{id});if(alive.current&&revision===operation.current){setDetail(d);setViewers(rows=>({...rows,[d.artifact.id]:d}));setArtifactByNotebook(rows=>({...rows,[d.artifact.collectionId]:d.artifact.id}));setPane('tools');setRevealRevision(r=>r+1);}};
 useEffect(()=>{if(pendingArtifact){void openArtifact(pendingArtifact).catch(e=>notifyError(e));setPendingArtifact('');}},[pendingArtifact,selected]);
 useEffect(()=>{
  setTasks(rows=>{
   const next=rows.filter(t=>!(t.status==='done'&&t.artifactId&&artifacts.some(a=>a.id===t.artifactId)));
   return next.length===rows.length?rows:next;
  });
 },[artifacts]);
 const markJustCreated=(id:string)=>{
  if(!id)return;
  setJustCreated(rows=>rows.includes(id)?rows:[...rows,id]);
  const existing=justCreatedTimers.current.get(id);
  if(existing)window.clearTimeout(existing);
  const timer=window.setTimeout(()=>{
   justCreatedTimers.current.delete(id);
   if(alive.current)setJustCreated(rows=>rows.filter(entry=>entry!==id));
  },4000);
  justCreatedTimers.current.set(id,timer);
 };
 const generate=async(kind:ToolKind,parentId:string|null=null,origin=selected,prompt=instructions)=>{
  if(!origin)return;const collectionId=origin;const id=crypto.randomUUID();const tier=TIER_FOR_KIND[kind];
  setTasks(rows=>[...rows,{id,kind,parentId,collectionId,instructions:prompt,status:'preparing',tier}]);toast.dismissKey('study-error');
  try{
   if(!alive.current)return;
   setTasks(rows=>rows.map(t=>t.id===id?{...t,status:'generating'}:t));
   const a=await study.generate(vaultPath,collectionId,kind,prompt,parentId,id);
   if(cancelled.current.has(id))return;
   if(alive.current){
    markJustCreated(a.id);
    setAllMaterials(rows=>[...rows.filter(row=>row.id!==a.id),a]);
    // Mark the task done as soon as the artifact exists so hydrating the
    // Saved materials list swaps the row atomically (never two rows).
    setTasks(rows=>rows.map(t=>t.id===id?{...t,status:'done',artifactId:a.id,progress:1}:t));
    if(current.current===collectionId)await refreshSelection();
   }
  }catch(e){
   if(alive.current&&!cancelled.current.has(id)){
    const message=String((e as Error)?.message??e);
    // The inline task row carries the assertive alert; the toast is a
    // persistent secondary notice so role=alert stays unambiguous.
    toast.show(message,{key:'study-error',title:'Notebook error',tone:'warning'});
    setTasks(rows=>rows.map(t=>t.id===id?{...t,status:'failed',error:message}:t));
   }
  }
 };
 useEffect(()=>{
  const subscription=listen<StudyTaskProgressEvent>('study-task-progress',({payload:p})=>{
   if(!p||normalizeVaultPath(p.vaultPath)!==normalizeVaultPath(vaultPath)||!alive.current)return;
   const activeWorkers=typeof p.activeWorkers==='number'&&Number.isFinite(p.activeWorkers)?p.activeWorkers:undefined;
   const maxWorkers=typeof p.maxWorkers==='number'&&Number.isFinite(p.maxWorkers)?p.maxWorkers:undefined;
   if(activeWorkers!==undefined||maxWorkers!==undefined){
    setWorkers(prev=>({active:activeWorkers??prev.active,max:maxWorkers??prev.max}));
   }
   const taskId=p.requestId;
   if(!taskId)return;
   if(cancelled.current.has(taskId)){void knowledge.cancel(p.jobId).catch(()=>{});return;}
   const state=p.state??undefined;
   setTasks(rows=>rows.map(t=>{
    if(t.id!==taskId)return t;
    const status=state==='queued'?'preparing':state==='running'?'generating':state==='cancelled'?'cancelled':t.status;
    return {...t,jobId:p.jobId??t.jobId,progress:typeof p.progress==='number'?p.progress:t.progress,stage:p.stage??t.stage,tier:p.tier??t.tier,status};
   }));
  });
  return()=>{void subscription.then(stop=>stop()).catch(()=>{});};
 },[vaultPath]);
 const cancelTask=async(task:GenerationTask)=>{cancelled.current.add(task.id);setTasks(rows=>rows.map(t=>t.id===task.id?{...t,status:'cancelled'}:t));try{if(task.jobId)await knowledge.cancel(task.jobId);}catch(e){notifyError(e);}};
 const previewSource=async(id:string)=>{const revision=++previewOperation.current;try{const source=await study.request<StudySource>(vaultPath,'previewSource',{id});const fallback=sourcesRef.current.find(entry=>normalizeSourceId(entry.id)===normalizeSourceId(id));if(alive.current&&revision===previewOperation.current)setSourcePreview(source??fallback??null);}catch(e){const fallback=sourcesRef.current.find(entry=>normalizeSourceId(entry.id)===normalizeSourceId(id));if(fallback){setSourcePreview(fallback);}else notifyError(e);}};
 const move=(index:number,delta:number)=>{if(!active)return;const ids=[...active.sourceIds];[ids[index],ids[index+delta]]=[ids[index+delta],ids[index]];void run(()=>saveCollection(ids));};
 // Parallel multi-material generation: concurrent tasks are allowed, so the
 // generate lock never blocks starting another material while one runs.
 const canGenerate=!!active?.sourceIds.length&&!sources.some(s=>s.missing);
 const handleNotebookAction=async(action:UiNotebookAction,input:Record<string,unknown>):Promise<unknown>=>{
  const findCollection=(ref:unknown)=>collections.find(c=>c.id===ref)??(typeof ref==='string'?collections.find(c=>c.title.toLowerCase()===ref.trim().toLowerCase()):undefined);
  if(action==='create'){
   const title=String(input.title??input.name??'').trim()||`Notebook ${collections.length+1}`;
   validateTitle(title);
   const rowRaw=await study.request<Collection>(vaultPath,'saveCollection',{title,sourceIds:[]});
   const row=alive.current?commitServerCollection(rowRaw):normalizeCollection(rowRaw);
   if(alive.current){setSelected(row.id);setLibrary(false);}
   announceCollectionsChanged();
   return {collection:row};
  }
  if(action==='open'){
   const found=findCollection(input.collectionId??input.id??input.title??input.name);if(!found)throw new Error('Notebook not found');
   setSelected(found.id);setLibrary(false);return {collection:found};
  }
  if(action==='toggle_source'){
   const collectionId=foundCollectionId(input.collectionId)??selected;
   const collection=findCollection(collectionId);
   if(!collection)throw new Error('Open or create a notebook before toggling sources.');
   const sourceRef=String(input.sourceId??input.noteId??input.source??input.path??input.title??'').trim();
   if(!sourceRef)throw new Error('toggle_source requires a sourceId, noteId, path or title.');
   const wantedPath=normalizeSourcePath(toRelativeVaultPath(sourceRef,vaultPath)||sourceRef);
   const currentSources=await study.request<StudySource[]>(vaultPath,'sources',{collectionId:collection.id}).catch(()=>[]);
   const findSource=(rows:StudySource[])=>rows.find(s=>normalizeSourceId(s.id)===normalizeSourceId(sourceRef)||normalizeSourcePath(s.path)===wantedPath||normalizeSourcePath(s.path)===normalizeSourcePath(sourceRef)||s.title===sourceRef||s.title.toLowerCase()===sourceRef.toLowerCase());
   let found=findSource(currentSources);
   if(!found){
    const page=await study.request<{items:StudySource[]}>(vaultPath,'notes',{path:wantedPath,query:sourceRef,offset:0}).catch(()=>({items:[] as StudySource[]}));
    found=findSource(page.items??[]);
   }
   const sourceId=normalizeSourceId(found?.id??sourceRef);
   const currentIds=collection.sourceIds.map(normalizeSourceId);
   const exists=currentIds.includes(sourceId);
   if(!exists&&currentIds.length>=500){
    showSourceLimitNotice('This notebook already has 500 sources. Remove a source before adding more; nothing was changed.');
    return {collection,added:false,sourceId};
   }
   const nextIds=exists?currentIds.filter(id=>id!==sourceId):[...currentIds,sourceId];
   applyOptimisticSourceIds(collection.id,nextIds);
   try{
    const row=await queueSourceMutation(collection.id,ids=>exists?ids.filter(id=>normalizeSourceId(id)!==sourceId):(ids.includes(sourceId)?ids:[...ids,sourceId]));
    if(alive.current)announceCollectionsChanged();
    if(selected===row.id)await refreshSelection().catch(()=>{});
    return {collection:row,added:!exists,sourceId};
   }catch(e){
    if(alive.current)announceCollectionsChanged();
    throw e;
   }
  }
  if(action==='start_research'){
   const targetId=foundCollectionId(input.collectionId);
   if(targetId&&targetId!==selected){setSelected(targetId);setLibrary(false);}
   const query=String(input.query??input.topic??active?.title??'').trim();
   if(!query)throw new Error('start_research requires a query or topic.');
   const depth:ResearchDepth=input.depth==='deep'?'deep':'discover';
   setResearch({key:Date.now(),query,depth,autoStart:true});if(library)setLibrary(false);
   return {query,depth};
  }
  if(action==='generate_tool'){
   const kind=String(input.kind??input.tool??'') as ToolKind;
   if(!STUDY_TOOLS.some(t=>t.kind===kind))throw new Error(`Unsupported study tool "${String(input.kind??'')}".`);
   const collectionId=foundCollectionId(input.collectionId)??selected;
   if(!collectionId)throw new Error('Open a notebook before generating a study tool.');
   const instructions=String(input.instructions??input.prompt??input.topic??'');
   await generate(kind,null,collectionId,instructions);
   return {kind,collectionId,instructions};
  }
  throw new Error(`Unknown notebook action "${String(action)}".`);
 };
 const foundCollectionId=(value:unknown)=>typeof value==='string'&&value?value:undefined;
 const notebookActionRef=useRef(handleNotebookAction);notebookActionRef.current=handleNotebookAction;
 const notebookStateRef=useRef({collections,selected,sources});notebookStateRef.current={collections,selected,sources};
 useEffect(()=>appController.registerNotebookBridge({
  action:(action,input)=>notebookActionRef.current(action,input),
  getState:()=>{const {collections:rows,selected:current,sources:list}=notebookStateRef.current;const notebook=rows.find(c=>c.id===current)??null;return {activeNotebook:notebook?{id:notebook.id,title:notebook.title}:null,activeNotebookId:notebook?.id??null,selectedSources:(list.length?list:rows.find(c=>c.id===current)?.sourceIds??[]).map(s=>typeof s==='string'?s:s.id)};},
 }),[]);
 const researchRef=useRef(research);researchRef.current=research;const researchTitleRef=useRef(active?.title??'');researchTitleRef.current=active?.title??'';
 useEffect(()=>appController.registerPanel('research',{
  open:()=>{setResearch({key:Date.now(),query:researchTitleRef.current,depth:'discover',autoStart:false});setLibrary(false);},
  close:()=>setResearch(null),
  isOpen:()=>researchRef.current!==null,
 }),[]);
 const deleteArtifact=async(artifact:Artifact)=>{
  const ok=await dialogs.confirm(`Delete “${artifact.title}”? This removes the saved material from this notebook.`,{title:'Delete material',confirmLabel:'Delete material',danger:true});
  if(!ok)return;
  await study.request<boolean>(vaultPath,'deleteArtifact',{id:artifact.id,collectionId:artifact.collectionId});
  if(!alive.current)return;
  setAllMaterials(rows=>rows.filter(row=>row.id!==artifact.id));
  setArtifacts(rows=>rows.filter(row=>row.id!==artifact.id));
  setViewers(rows=>Object.fromEntries(Object.entries(rows).filter(([id])=>id!==artifact.id)));
  if(detail?.artifact.id===artifact.id)setDetail(null);
  toast.success('Material deleted.',{key:'study-material'});
 };
 useContextMenu('notebook',(_event,target)=>{
  if(!target)return null;
  const artifactEl=target.closest?.('[data-artifact-id]') as HTMLElement|null;
  if(artifactEl){
   const artifactId=artifactEl.dataset.artifactId||'';
   const artifact=allMaterials.find(entry=>entry.id===artifactId)??artifacts.find(entry=>entry.id===artifactId)??(detail?.artifact.id===artifactId?detail.artifact:undefined);
   if(!artifact)return 'suppress';
   const items:ContextMenuEntry[]=[
    {kind:'item',id:'open-material',label:'Open Material',icon:Eye,onSelect:()=>{void run(async()=>{await openArtifact(artifact.id);});}},
    {kind:'item',id:'regenerate-material',label:'Regenerate',icon:RotateCcw,onSelect:()=>{void generate(artifact.kind,artifact.id,artifact.collectionId);}},
   ];
   for(const format of STUDY_EXPORT_FORMATS[artifact.kind]??[]){
    items.push({kind:'item',id:`export-${format}`,label:studyExportLabel(format),icon:Download,onSelect:()=>{void run(async()=>{const saved=await study.export(vaultPath,artifact.id,format);toast.success(saved?'Export saved.':'Export cancelled; saved material is unchanged.',{key:'study-material'});});}});
   }
   items.push({kind:'item',id:'save-material-as-note',label:'Save as note',icon:FilePlus,onSelect:()=>{void run(async()=>{const res=await study.saveAsNote(vaultPath,artifact.id);toast.success(`Saved "${res.relativePath}" to vault.`,{key:'study-save-note',action:onOpenNote?{label:'Open',onClick:()=>onOpenNote(res.relativePath)}:undefined});onVaultChanged?.();});}});
   items.push(
    {kind:'separator',id:'sep-delete-material'},
    {kind:'item',id:'delete-material',label:'Delete Material',icon:Trash2,danger:true,onSelect:()=>{void run(()=>deleteArtifact(artifact));}},
   );
   return {items,ariaLabel:'Material actions'};
  }
  return null;
 });
 if(!vaultPath)return <div className="study-workspace" data-region="notebook"><p>Open a vault to use Notebook.</p></div>;
 const runningTasks = tasks.filter(t=>t.status==='preparing'||t.status==='generating').length;
 const activeWorkerCount = runningTasks ? (workers.active ?? runningTasks) : 0;
 const notebookTasks = tasks.filter(t=>t.collectionId===selected&&!(t.artifactId&&artifacts.some(a=>a.id===t.artifactId)));
 return <section className="study-workspace" data-region="notebook" aria-label="Study Notebook">
  <div className="study-workspace__body" hidden={!library}><NotebookLibrary vaultPath={vaultPath} notebooks={collections} materials={allMaterials} onOpen={id=>{setSelected(id);setLibrary(false);}} onCreate={()=>void create()} onRename={renameNotebook} onDelete={deleteNotebook} onCover={coverNotebook} busy={busy}/></div>
  <div className="study-workspace__body" hidden={library}>
  <header className="study-header"><div className="study-toolbar"><PrismButton onClick={()=>setLibrary(true)} icon={<ArrowLeft size={15}/>}>Back to notebooks</PrismButton><div className="study-heading"><span className="study-eyebrow">NOTEBOOK</span><select aria-label="Collection" value={selected} onChange={e=>setSelected(e.target.value)}><option value="">Select collection</option>{collections.map(c=><option key={c.id} value={c.id}>{c.title}</option>)}</select></div>
   <div className="study-research-menu" ref={researchMenuRoot}>
    <span ref={researchTrigger}><PrismButton type="button" aria-haspopup="menu" aria-expanded={researchMenu} disabled={!active} onClick={()=>setResearchMenu(v=>!v)} icon={<Telescope size={15} aria-hidden="true"/>}>Research</PrismButton></span>
    {researchMenu&&createPortal(<div ref={researchMenuBody} className="study-research-menu-body" role="menu" aria-label="Research options" style={{position:'fixed',left:researchPos.left,top:researchPos.top,right:'auto',zIndex:400}}>
     <PrismButton type="button" role="menuitem" onClick={()=>openResearchRun('discover')} icon={<Search size={15} aria-hidden="true"/>}>Quick research</PrismButton>
     <PrismButton type="button" role="menuitem" onClick={()=>openResearchRun('deep')} icon={<Telescope size={15} aria-hidden="true"/>}>Deep research</PrismButton>
    </div>,document.body)}
   </div>
   <PrismButton disabled={busy} onClick={()=>void create()} icon={<Plus size={15}/>}>New notebook</PrismButton><StudyMenu label="Notebook actions" icon={<MoreHorizontal size={18}/>}><PrismButton onClick={onImport}>Import content</PrismButton><PrismButton disabled={!active} onClick={()=>void run(async()=>{const title=await dialogs.prompt('Collection name',{initialValue:active?.title});if(title?.trim()&&active)await saveCollection(active.sourceIds,title.trim());})}>Rename collection</PrismButton></StudyMenu></div></header>
  <StudyPanels revealRevision={revealRevision} vaultPath={vaultPath} active={pane} onActive={setPane}
   chat={<SharedChat onSources={()=>onRevealSourcesSidebar?.()} vaultPath={vaultPath} collectionId={selected||null} config={config} modelPicker={modelPicker} onVaultChanged={onVaultChanged} onOpenSettings={onOpenSettings} onConfigChange={onConfigChange}/>}
   tools={<>{detail?<div className="study-viewer-back"><PrismButton onClick={()=>{setDetail(null);setArtifactByNotebook(rows=>({...rows,[selected]:''}));}} icon={<ArrowLeft size={15}/>}>Tools</PrismButton>{runningTasks>0&&<span className="study-viewer-running" data-shimmer="true">{runningTasks} generating</span>}</div>:<div className="study-studio-home"><div className="study-tools">{STUDY_TOOLS.map(tool=>{const Icon=STUDY_TOOL_ICONS[tool.kind];return <PrismButton disabled={!canGenerate} key={tool.kind} onClick={()=>setConfigure(tool.kind)} icon={<Icon size={20}/>}><span>{tool.label}</span></PrismButton>;})}</div>{!active?.sourceIds.length&&<p className="study-muted">Add sources to create materials.</p>}

    <h3 className="study-list-heading">Saved materials <span>{artifacts.length}</span>{tasks.length>0&&<span className="study-task-workers" data-active-workers={activeWorkerCount} data-max-workers={workers.max}>{activeWorkerCount} / {workers.max} workers</span>}</h3><div className="study-material-list">{notebookTasks.map(task=>{const label=STUDY_TOOLS.find(t=>t.kind===task.kind)?.label??task.kind;const running=task.status==='preparing'||task.status==='generating';const failed=task.status==='failed'||task.status==='cancelled';const tier=task.tier??TIER_FOR_KIND[task.kind];const stateLabel=task.status==='preparing'?'Queued':task.status==='generating'?'Generating':task.status==='failed'?'Failed':task.status==='cancelled'?'Cancelled':'Done';const rowTitle=task.status==='preparing'?`Queued ${label}…`:task.status==='generating'?`Generating ${label}…`:task.status==='failed'?`${label} failed`:task.status==='cancelled'?`${label} cancelled`:`${label} ready`;return <div key={task.id} className="study-material-row study-task-item" data-status={task.status} data-tier={tier} data-shimmer={running?'true':undefined}><StatusMark progress={task.progress} status={TASK_STATUS[task.status]}/><span className="study-task-item__body"><strong>{rowTitle}</strong><small className="study-task-item__meta"><span className="study-task-state" data-state={task.status} data-tier={tier}>{stateLabel} · {TIER_LABEL[tier]}</span>{task.stage&&<span className="study-task-stage">{task.stage}</span>}</small></span><span className="study-task-actions">{running&&<PrismButton type="button" onClick={event=>{event.stopPropagation();void cancelTask(task);}}>Cancel</PrismButton>}{failed&&<><PrismButton type="button" onClick={event=>{event.stopPropagation();setTasks(rows=>rows.filter(t=>t.id!==task.id));void generate(task.kind,task.parentId,task.collectionId,task.instructions);}}>Retry</PrismButton><PrismButton type="button" aria-label={`Dismiss ${label} status`} onClick={event=>{event.stopPropagation();setTasks(rows=>rows.filter(t=>t.id!==task.id));}}>Dismiss</PrismButton></>}</span>{failed&&<p className="study-task-error" role="alert">{task.error||(task.status==='cancelled'?'Generation cancelled.':'Generation failed.')}</p>}</div>;})}{artifacts.map(a=>{const Icon=STUDY_TOOL_ICONS[a.kind]??Layers;return <button className="study-material-row" data-artifact-id={a.id} data-just-created={justCreated.includes(a.id)?'true':undefined} key={a.id} onClick={()=>void run(()=>openArtifact(a.id))}>{justCreated.includes(a.id)?<StatusMark status="done"/>:<Icon size={22} aria-hidden="true"/>}<span><strong>{a.title}</strong><small>{STUDY_TOOLS.find(t=>t.kind===a.kind)?.label} · {new Date(a.created*1000).toLocaleDateString()}{a.parentId?' · new version':''}</small></span></button>;})}{!artifacts.length&&!notebookTasks.length&&<div className="study-empty"><Layers size={28}/><h3>No materials yet</h3><p>Saved materials appear here.</p></div>}</div></div>}{Object.values(viewers).map(saved=><div className="study-workspace__body" data-artifact-id={saved.artifact.id} hidden={detail?.artifact.id!==saved.artifact.id} key={saved.artifact.id}><ArtifactView vaultPath={vaultPath} detail={saved} onOpenNote={onOpenNote} onVaultChanged={onVaultChanged} onRefresh={async()=>{const updated=await study.request<ArtifactDetail>(vaultPath,'artifact',{id:saved.artifact.id});if(alive.current){setViewers(rows=>({...rows,[updated.artifact.id]:updated}));if(current.current===updated.artifact.collectionId){setDetail(updated);await refreshSelection();}}}} onRegenerate={()=>void generate(saved.artifact.kind,saved.artifact.id,saved.artifact.collectionId)} onSource={id=>void run(()=>previewSource(id))}/></div>)}</>}
  />
  </div>
  {research&&<div className="study-research-sheet" data-research-sheet="" role="presentation" onMouseDown={e=>{if(e.target===e.currentTarget)setResearch(null);}}>
   <div className="study-research-sheet__panel">
    <ResearchPanel key={research.key} vaultPath={vaultPath} collectionId={selected||null} collections={collections} initialQuery={research.query} initialDepth={research.depth} includeWebDefault useSourcesDefault autoStart={research.autoStart === true} onClose={()=>setResearch(null)} onAdded={async collection=>{commitServerCollection(collection);announceCollectionsChanged();await refreshSelection();}} onVaultChanged={onVaultChanged} onOpenSettings={onOpenSettings}/>
   </div>
  </div>}
  {sourcePreview&&<div className="study-source-preview-overlay" role="dialog" aria-modal="true" aria-label="Source preview" onMouseDown={e=>{if(e.target===e.currentTarget)setSourcePreview(null);}}>
   <div className="study-source-preview-card">
    <header><h2><FileText size={16} aria-hidden="true"/><span>{sourcePreview.title}</span></h2><PrismButton type="button" aria-label="Close source preview" title="Close" onClick={()=>setSourcePreview(null)} icon={<X size={15} aria-hidden="true"/>}/></header>
    {sourcePreview.path&&<p className="study-source-preview-path">{sourcePreview.path}</p>}
    <pre className="study-source-preview">{sourcePreview.missing?'This note is unavailable.':sourcePreview.text}</pre>
   </div>
  </div>}
  <dialog ref={generationDialog} className="study-generation-dialog" onCancel={()=>setConfigure(null)}><form onSubmit={e=>{e.preventDefault();const kind=configure;setConfigure(null);if(kind)void generate(kind);}}><h2><SlidersHorizontal size={20}/> Create {STUDY_TOOLS.find(t=>t.kind===configure)?.label}</h2><p className="study-muted">Based on {sources.length} selected sources</p>{configure==='podcast'&&<p className="study-muted">Episodes run 15 to 40 minutes. To choose a length, say so below, for example “make it 30 minutes”.</p>}<label className="study-field">Optional instructions<textarea autoFocus value={instructions} onChange={e=>setInstructions(e.target.value)} placeholder="Audience, topics, or learning goals…"/></label><div className="study-toolbar"><PrismButton type="button" onClick={()=>setConfigure(null)}>Cancel</PrismButton><PrismButton type="submit" disabled={!canGenerate}>Generate</PrismButton></div></form></dialog>
 </section>;
}
