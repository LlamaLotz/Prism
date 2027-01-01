import { MoreHorizontal, ChevronLeft, ChevronRight, RotateCcw, Play, Square, Maximize2, Minimize2, Presentation } from '../icons';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { study, getPodcastTtsStatus, generatePodcastAudio, previewVoice, type Artifact, type ArtifactDetail, type StudySource } from '../../services/study';
import { knowledge } from '../../services/knowledge';
import { listen } from '@tauri-apps/api/event';
import { toast } from '../../services/toast';
import { vaultPathsEqual, type PodcastAudioResult, type PodcastTtsProgressEvent, type PodcastTtsStatus, type PodcastVoiceProfile, type StudyTaskProgressEvent } from '../../types';
import { buildPodcastTranscript, reconcileVoiceAssignments, formatPodcastDuration, formatPodcastSize } from '../../utils/podcast';
import { FlipCard } from '../ui/FlipCard';
import { PrismButton, PrismSpinner } from '../glisse';
import { StudyMenu } from './StudyMenu';
import { CitationChips } from './CitationChips';
import { MindMapCanvas } from './MindMapCanvas';
import { materialDrafts, materialKey, quizRuns } from './materialSession';
import { addColumn, CardEditor, deleteColumn, moveColumn, newId, Pager, QuestionEditor, removeItem, RowEditor, type Body, type Change, type Remove } from './materialEditors';
import { nextReviewLabel, RATINGS, type Rating } from '../../utils/reviewSchedule';

/** Pure-Rust export matrix supported by `study_export`. */
export const STUDY_EXPORT_FORMATS: Record<string, string[]> = {
 table: ['csv', 'md'],
 quiz: ['apkg', 'csv', 'md'],
 flashcards: ['apkg', 'csv', 'md'],
 mindmap: ['svg', 'md'],
 slides: ['pptx', 'md'],
 podcast: ['mp3', 'md'],
};

const CARD_PAGE = 100;
const ROW_PAGE = 200;
// "Question 3: choose the correct answer" is shown at question 3.
const ENTRY_FAULT = /(?:Question|Card|Row) (\d+): ([^]*)$/;

/** Friendly export action label; `Export MP3` stays exact for existing tests. */
export const studyExportLabel = (format: string): string =>
 format === 'apkg' ? 'Export Anki (.apkg)' : `Export ${format.toUpperCase()}`;

export function ArtifactView({vaultPath,detail,onRefresh,onRegenerate,onSource,onOpenNote,onVaultChanged}:{vaultPath:string;detail:ArtifactDetail;onRefresh:()=>Promise<void>;onRegenerate:()=>void;onSource:(id:string)=>void;onOpenNote?:(path:string)=>void;onVaultChanged?:()=>void}){
 const a=detail.artifact;const key=materialKey(vaultPath,a.id);
 const [draft]=useState(()=>materialDrafts.get(key));
 const [quizRun]=useState(()=>{const run=quizRuns.get(key);return run?.version===a.version?run:undefined;});
 const [pristine,setPristine]=useState(()=>draft?a.body:structuredClone(a.body));
 const [body,setBody]=useState<Body>(()=>draft?.body??pristine);const [title,setTitle]=useState(draft?.title??a.title);const [editing,setEditing]=useState(!!draft);const [error,setError]=useState('');const [notice,setNotice]=useState('');const [busy,setBusy]=useState(false);
 const [undo,setUndo]=useState<((body:Body)=>Body)[]>(draft?.undo??[]);
 const [draftVersion,setDraftVersion]=useState(draft?.version??a.version);
 const [page,setPage]=useState(0);
 const [questionIndex,setQuestionIndex]=useState(quizRun?.index??0);
 const [filter,setFilter]=useState('');const [sort,setSort]=useState<{column:number;down:boolean}|null>(null);const [answers,setAnswers]=useState<Record<number,number>>(quizRun?.answers??{});const [submitted,setSubmitted]=useState(false);const [retry,setRetry]=useState<number[]|null>(quizRun?.retry??null);const [missing,setMissing]=useState('');const [cardIndex,setCardIndex]=useState(0);const [flipped,setFlipped]=useState(false);const [practice,setPractice]=useState(false);const [slide,setSlide]=useState(0);
 const [speakerNotesOpen,setSpeakerNotesOpen]=useState<Record<string,boolean>>({});
 const playerRef=useRef<HTMLDivElement|null>(null);
 const slideToolbarRef=useRef<HTMLDivElement|null>(null);
 const [fullscreenMode,setFullscreenMode]=useState<'off'|'native'|'fallback'>('off');
 const fullscreenModeRef=useRef(fullscreenMode);fullscreenModeRef.current=fullscreenMode;
 const viewer=useRef<HTMLElement>(null);
 useEffect(()=>{viewer.current?.focus({preventScroll:true});},[a.id]);
 const restart=()=>{const fresh=structuredClone(a.body);setPristine(fresh);setBody(fresh);setTitle(a.title);setUndo([]);setDraftVersion(a.version);setError('');};
 // Only for a new revision: a kept draft must survive being shown again.
 const revision=useRef(`${a.id}:${a.version}`);
 useEffect(()=>{if(revision.current===`${a.id}:${a.version}`)return;revision.current=`${a.id}:${a.version}`;restart();setEditing(false);setAnswers({});setSubmitted(false);setRetry(null);setQuestionIndex(0);setFlipped(false);setSlide(0);},[a.id,a.version]);
 useEffect(()=>{
  if(editing&&(body!==pristine||title!==a.title))materialDrafts.set(key,{body,title,version:draftVersion,undo});
  else materialDrafts.delete(key);
 },[key,editing,body,title,undo,pristine,draftVersion,a.title]);
 useEffect(()=>{
  if(a.kind!=='quiz')return;
  if(!submitted&&(Object.keys(answers).length||questionIndex))quizRuns.set(key,{version:a.version,answers,index:questionIndex,retry});
  else quizRuns.delete(key);
 },[key,a.kind,a.version,answers,questionIndex,retry,submitted]);
 const restoreFullscreenFocus=useCallback(()=>{
  const trigger=slideToolbarRef.current?.querySelector<HTMLButtonElement>('[data-slide-fullscreen]');
  if(trigger&&!trigger.disabled)trigger.focus();
 },[]);
 const exitSlideFullscreen=useCallback((restoreFocus=true)=>{
  if(fullscreenModeRef.current==='native'&&document.fullscreenElement){
   void document.exitFullscreen?.().catch(()=>{});
  }
  setFullscreenMode('off');
  if(restoreFocus)window.setTimeout(restoreFullscreenFocus,0);
 },[restoreFullscreenFocus]);
 const enterSlideFullscreen=useCallback(()=>{
  const target=playerRef.current;
  if(!target)return;
  const canNative=typeof target.requestFullscreen==='function'&&document.fullscreenEnabled!==false;
  if(canNative){
   try{
    const pending=target.requestFullscreen();
    if(pending&&typeof pending.then==='function'){
     pending.then(()=>setFullscreenMode('native')).catch(()=>setFullscreenMode('fallback'));
    }else{
     setFullscreenMode('native');
    }
   }catch{setFullscreenMode('fallback');}
   return;
  }
  setFullscreenMode('fallback');
 },[]);
 const toggleSlideFullscreen=useCallback(()=>{
  if(fullscreenModeRef.current!=='off')exitSlideFullscreen(true);
  else enterSlideFullscreen();
 },[enterSlideFullscreen,exitSlideFullscreen]);
 useEffect(()=>{
  const onChange=()=>{
   if(document.fullscreenElement&&document.fullscreenElement===playerRef.current){
    setFullscreenMode('native');
   }else if(!document.fullscreenElement){
    setFullscreenMode(prev=>{
     if(prev==='native'){window.setTimeout(restoreFullscreenFocus,0);return 'off';}
     return prev;
    });
   }
  };
  document.addEventListener('fullscreenchange',onChange);
  return ()=>document.removeEventListener('fullscreenchange',onChange);
 },[restoreFullscreenFocus]);
 useEffect(()=>{
  if(fullscreenMode!=='fallback')return;
  const onKey=(event:KeyboardEvent)=>{
   if(event.key==='Escape'){event.preventDefault();exitSlideFullscreen(true);}
  };
  window.addEventListener('keydown',onKey);
  return ()=>window.removeEventListener('keydown',onKey);
 },[fullscreenMode,exitSlideFullscreen]);
 useEffect(()=>{
  if(editing&&fullscreenModeRef.current!=='off')exitSlideFullscreen(true);
 },[editing,exitSlideFullscreen]);
 useEffect(()=>()=>{
  if(document.fullscreenElement&&document.fullscreenElement===playerRef.current){
   void document.exitFullscreen?.().catch(()=>{});
  }
 },[]);
 const run=async(fn:()=>Promise<unknown>)=>{setBusy(true);setError('');setNotice('');try{await fn();}catch(e){setError(String(e));}finally{setBusy(false);}};
 const update=(key:string,index:number,field:string,value:unknown)=>setBody(b=>({...b,[key]:b[key].map((row:any,i:number)=>i===index?{...row,[field]:value}:row)}));
 const refs=(row:any)=><CitationChips sourceIds={row?.sourceIds} sources={detail.snapshot.sources} onSource={onSource}/>;
 const change=useCallback<Change>(next=>setBody(next),[]);
 const remove=useCallback<Remove>((apply,restore)=>{setBody(apply);setUndo(list=>[...list,restore]);},[]);
 const undoDelete=()=>{const restore=undo.at(-1);if(!restore)return;setBody(restore);setUndo(undo.slice(0,-1));};
 const sourceRef=useRef(onSource);sourceRef.current=onSource;
 const openSource=useCallback((id:string)=>sourceRef.current(id),[]);
 const relabel=useCallback((id:string,label:string)=>setBody(b=>({...b,nodes:b.nodes.map((n:any)=>n.id===id?{...n,label}:n)})),[]);
 const save=()=>run(async()=>{await study.request(vaultPath,'saveArtifact',{id:a.id,version:draftVersion,title,body});materialDrafts.delete(key);await onRefresh();});
 const saveAsNote=()=>run(async()=>{
  const res=await study.saveAsNote(vaultPath,a.id);
  toast.success(`Saved "${res.relativePath}" to vault.`,{key:'study-save-note',action:onOpenNote?{label:'Open',onClick:()=>onOpenNote(res.relativePath)}:undefined});
  onVaultChanged?.();
 });
 const formats=STUDY_EXPORT_FORMATS;
 const due=body.cards?.filter((c:any)=>{const r=detail.reviews.find(r=>r.cardId===c.id);return !r||r.due<=Date.now()/1000;})??[];const cards=practice?body.cards:due;
 // Held by id, so a card coming back does not replace the one being looked at.
 const dueCard=useRef<string|undefined>(undefined);
 const card=practice?cards?.[cardIndex%Math.max(cards.length,1)]:due.find((c:any)=>c.id===dueCard.current)??due[0];
 if(!practice)dueCard.current=card?.id;
 const position=practice?cardIndex%Math.max(cards?.length??1,1):due.indexOf(card);
 const learned=detail.reviews.find(r=>r.cardId===card?.id)?.intervalDays??0;
 // One timer for the next card that becomes due while this is open.
 const [dueTick,setDueTick]=useState(0);
 useEffect(()=>{
  if(a.kind!=='flashcards')return;
  const now=Date.now()/1000;const next=Math.min(...detail.reviews.map(r=>r.due).filter(at=>at>now));
  if(!Number.isFinite(next))return;
  const timer=window.setTimeout(()=>setDueTick(value=>value+1),Math.min(2**31-1,Math.ceil((next-now)*1000)+250));
  return ()=>window.clearTimeout(timer);
 },[a.kind,detail.reviews,dueTick]);
 const rate=(rating:Rating)=>void run(async()=>{await study.request(vaultPath,'review',{id:a.id,cardId:card.id,rating});dueCard.current=undefined;setFlipped(false);await onRefresh();});

 // A running quiz goes through every question, or only those answered wrong.
 const questions:any[]=Array.isArray(body.questions)?body.questions:[];
 const queue=retry??questions.map((_,i)=>i);
 const at=Math.min(questionIndex,Math.max(0,queue.length-1));
 const answered=queue.filter(i=>answers[i]!==undefined).length;
 const wrong=queue.filter(i=>questions[i]?.answer!==answers[i]);
 const answer=(question:number,option:number)=>{setAnswers(current=>({...current,[question]:option}));setMissing('');};
 const score=()=>{
  const open=queue.filter(i=>answers[i]===undefined);
  if(open.length){setMissing(`${open.length} ${open.length===1?'question is':'questions are'} not answered yet.`);setQuestionIndex(queue.indexOf(open[0]));return;}
  // Retrying the wrong ones is practice and is not recorded as an attempt.
  if(retry){setSubmitted(true);return;}
  void run(async()=>{await study.request(vaultPath,'quizAttempt',{id:a.id,answers:questions.map((_,i)=>answers[i]??null)});setSubmitted(true);await onRefresh();});
 };
 const retryQuiz=(only:number[]|null)=>{setRetry(only);setAnswers(only?Object.fromEntries(Object.entries(answers).filter(([i])=>!only.includes(Number(i)))):{});setSubmitted(false);setMissing('');setQuestionIndex(0);viewer.current?.focus();};

 const fault=ENTRY_FAULT.exec(error);
 const faultAt=fault&&editing?Number(fault[1])-1:-1;
 const faultText=fault?fault[2][0].toUpperCase()+fault[2].slice(1):'';
 const faultFor=(index:number)=>index===faultAt?faultText:'';
 const pageSize=a.kind==='table'?ROW_PAGE:CARD_PAGE;
 useEffect(()=>{
  if(faultAt<0)return;
  setPage(Math.floor(faultAt/pageSize));
  requestAnimationFrame(()=>viewer.current?.querySelector(`[data-entry="${faultAt}"]`)?.scrollIntoView({block:'nearest'}));
 },[faultAt,error,pageSize]);
 const addEntry=(listKey:string,item:object,length:number)=>{setBody(b=>({...b,[listKey]:[...b[listKey],{id:newId(),sourceIds:[],...item}]}));setPage(Math.floor(length/pageSize));};
 const columns:string[]=Array.isArray(body.columns)?body.columns:[];
 const rows:any[]=Array.isArray(body.rows)?body.rows:[];
 // Editing keeps the saved order, so a row does not move or vanish while typed in.
 const shownRows=useMemo(()=>{
  const all=rows.map((row,index)=>({row,index}));
  if(editing)return all;
  const needle=filter.toLowerCase();
  const found=needle?all.filter(({row})=>row.cells.join(' ').toLowerCase().includes(needle)):all;
  if(!sort)return found;
  const collator=new Intl.Collator(undefined,{numeric:true});
  return found.sort((x,y)=>collator.compare(String(x.row.cells[sort.column]??''),String(y.row.cells[sort.column]??''))*(sort.down?-1:1));
 },[rows,editing,filter,sort]);
 const pageOf=(length:number)=>Math.min(page,Math.max(0,Math.ceil(length/pageSize)-1));
 const paged=<T,>(list:T[])=>list.slice(pageOf(list.length)*pageSize,(pageOf(list.length)+1)*pageSize);
 const slides:any[]=Array.isArray(body.slides)?body.slides:[];
 const slideCount=slides.length;
 const safeSlide=Math.max(0,Math.min(Math.max(0,slideCount-1),slide));
 const activeSlide=slides[safeSlide]??{title:'',bullets:[],notes:'',sourceIds:[]};
 useEffect(()=>{if(slideCount>0&&slide>slideCount-1)setSlide(slideCount-1);},[slide,slideCount]);
 const speakerKey=`${a.id}:${safeSlide}`;
 const defaultNotesOpen=typeof activeSlide.notes==='string'&&activeSlide.notes.trim().length>0;
 const showingNotes=speakerNotesOpen[speakerKey]??defaultNotesOpen;
 const addSlide=(afterIndex:number)=>setBody((b:any)=>{
  const list=Array.isArray(b.slides)?[...b.slides]:[];
  const id=typeof crypto!=='undefined'&&typeof crypto.randomUUID==='function'?crypto.randomUUID():`slide-${Date.now()}-${list.length}`;
  list.splice(afterIndex+1,0,{id,title:`Slide ${afterIndex+2}`,bullets:[],notes:''});
  return {...b,slides:list};
 });
 const removeSlide=(index:number)=>{if(slides.length>1)removeItem(remove,'slides',index,slides[index]);};
 const moveSlide=(index:number,delta:number)=>setBody((b:any)=>{
  const list=Array.isArray(b.slides)?[...b.slides]:[];
  const target=index+delta;
  if(target<0||target>=list.length)return b;
  [list[index],list[target]]=[list[target],list[index]];
  return {...b,slides:list};
 });
 const navigateSlide=(next:number)=>setSlide(Math.max(0,Math.min(Math.max(0,slideCount-1),next)));
 const showSlide=(item:any,index:number)=>(
  <div className="study-slide" data-slide-variant={index===0?'title':'content'} data-slide-index={index} data-has-bullets={(Array.isArray(item.bullets)&&item.bullets.some((v:unknown)=>typeof v==='string'&&v.trim()))?'true':'false'} aria-label={`Slide ${index+1} of ${slideCount}`}>
   <div className="study-slide__top">
    {index===0?<span className="study-slide__eyebrow">SLIDE 1 / {slideCount}</span>:<span className="study-slide__pill">Slide {index+1} / {slideCount}</span>}
    {refs(item)}
   </div>
   <div className="study-slide__body">
    <h2>{item.title}</h2>
    {Array.isArray(item.bullets)&&item.bullets.filter((v:unknown)=>typeof v==='string'&&v.trim()).length>0&&(
     <ul className="study-slide__bullets">{item.bullets.filter((v:unknown)=>typeof v==='string'&&v.trim()).map((v:string,i:number)=><li key={i}>{v}</li>)}</ul>
    )}
   </div>
  </div>
 );
 const onKeys=(event:React.KeyboardEvent)=>{
  const target=event.target as HTMLElement;
  if(editing||event.ctrlKey||event.metaKey||event.altKey)return;
  if(target.closest('textarea,select,[contenteditable="true"],[role="menu"],dialog,input:not([type="radio"])'))return;
  if(a.kind==='slides'){
   const next=event.key==='ArrowRight'?safeSlide+1:event.key==='ArrowLeft'?safeSlide-1:event.key==='Home'?0:event.key==='End'?slideCount-1:null;
   if(next!==null){event.preventDefault();navigateSlide(next);}
   return;
  }
  if(a.kind==='quiz'&&!submitted){
   const key=event.key.toLowerCase();const question=queue[at];
   const option=/^[1-6]$/.test(key)?Number(key)-1:/^[a-f]$/.test(key)?key.charCodeAt(0)-97:-1;
   if(option>=0){if(!busy&&option<(questions[question]?.options.length??0)){event.preventDefault();answer(question,option);viewer.current?.focus();}return;}
   if(event.key==='Enter'&&!target.closest('button,summary')){event.preventDefault();viewer.current?.focus();if(at<queue.length-1)setQuestionIndex(at+1);else if(!busy)score();}
   return;
  }
  if(a.kind!=='flashcards')return;
  if(!practice&&flipped&&card&&!busy&&/^[1-4]$/.test(event.key)){event.preventDefault();rate(RATINGS[Number(event.key)-1]);viewer.current?.focus();return;}
  if(target.closest('button,summary'))return;
  if(event.key===' '){event.preventDefault();setFlipped(v=>!v);}
  if(practice&&(event.key==='ArrowRight'||event.key==='ArrowLeft')){event.preventDefault();setCardIndex(i=>Math.max(0,Math.min(cards.length-1,i+(event.key==='ArrowRight'?1:-1))));setFlipped(false);}
 };
 return <section ref={viewer} tabIndex={-1} className="study-artifact" data-kind={a.kind} aria-label="Saved study material" onKeyDown={onKeys}>
  <header className="study-artifact-header"><h2>{a.title}</h2><StudyMenu label="Material actions" icon={<MoreHorizontal size={20}/>}><PrismButton type="button" disabled={busy} onClick={()=>{setEditing(!editing);restart();setPage(0);}}>{editing?'Discard edits':'Edit'}</PrismButton><PrismButton type="button" disabled={busy||editing} onClick={onRegenerate}>Regenerate as new version</PrismButton><PrismButton type="button" disabled={busy||editing} onClick={()=>void saveAsNote()}>Save as note</PrismButton>{(formats[a.kind]??[]).map(format=><PrismButton type="button" key={format} disabled={busy||editing} onClick={()=>void run(async()=>{const saved=await study.export(vaultPath,a.id,format);setNotice(saved?'Export saved.':'Export cancelled; saved material is unchanged.');})}>{studyExportLabel(format)}</PrismButton>)}</StudyMenu></header>
  <details className="study-material-details"><summary>{detail.snapshot.sources.length} sources · Revision {a.version}{detail.sourcesChanged?' · Sources changed':''}{detail.snapshot.excerpts||body.shortfall?' · Limited coverage':''}</summary><p className="study-muted">Saved locally{detail.snapshot.excerpts?' · selected excerpts, not complete coverage':''}</p>{detail.sourcesChanged&&<p>Sources changed. This material keeps its original source versions.</p>}{body.shortfall&&<p>{body.shortfall}</p>}{detail.snapshot.sources.map(source=><details key={source.id}><summary>{source.path}</summary><pre>{source.text}</pre><PrismButton type="button" onClick={()=>onSource(source.id)}>Open current note</PrismButton></details>)}</details>
  {error&&faultAt<0&&<p role="alert">{error}</p>}{notice&&<p role="status">{notice}</p>}
  {editing&&<div className="study-edit-bar"><label className="study-field">Title<input value={title} onChange={e=>setTitle(e.target.value)}/></label><PrismButton type="button" disabled={busy} onClick={()=>void save()}>Save changes</PrismButton>{undo.length>0&&<PrismButton type="button" onClick={undoDelete}>Undo delete</PrismButton>}</div>}
  <div className="study-artifact-body" data-kind={a.kind} data-editing={editing}>
  {a.kind==='table'&&<>{!editing&&<label className="study-field">Filter rows<input value={filter} onChange={e=>{setFilter(e.target.value);setPage(0);}}/></label>}<div className="study-table"><table><thead><tr>{columns.map((column,i)=>editing
   ?<th key={i}><input aria-label={`Column ${i+1}`} value={column} onChange={e=>setBody(b=>({...b,columns:b.columns.map((c:string,j:number)=>i===j?e.target.value:c)}))}/><span className="study-column-actions">
     <button type="button" aria-label={`Move column ${i+1} left`} title="Move left" disabled={i===0} onClick={()=>setBody(b=>moveColumn(b,i,-1))}>←</button>
     <button type="button" aria-label={`Move column ${i+1} right`} title="Move right" disabled={i>=columns.length-1} onClick={()=>setBody(b=>moveColumn(b,i,1))}>→</button>
     <button type="button" aria-label={`Delete column ${i+1}`} title="Delete column" disabled={columns.length<=1} onClick={()=>deleteColumn(remove,body,i)}>×</button>
    </span></th>
   :<th key={i} aria-sort={sort?.column===i?(sort.down?'descending':'ascending'):undefined}><PrismButton type="button" onClick={()=>{setSort(sort?.column!==i?{column:i,down:false}:sort.down?null:{column:i,down:true});setPage(0);}}>{column}{sort?.column===i?(sort.down?' ↓':' ↑'):''}</PrismButton></th>)}<th>Sources</th>{editing&&<th>Row</th>}</tr></thead><tbody>{paged(shownRows).map(({row,index})=>editing
   ?<RowEditor key={row.id??index} row={row} index={index} count={rows.length} error={faultFor(index)} change={change} remove={remove} sources={detail.snapshot.sources} onSource={openSource}/>
   :<tr key={row.id??index}>{row.cells.map((cell:string|null,i:number)=><td key={i}>{cell??'Unknown'}</td>)}<td>{refs(row)}</td></tr>)}</tbody></table></div>
   <Pager page={pageOf(shownRows.length)} size={ROW_PAGE} total={shownRows.length} onPage={setPage}/>
   {editing&&<div className="study-slide-edit-actions"><PrismButton type="button" onClick={()=>addEntry('rows',{cells:columns.map(()=>null)},rows.length)}>Add row</PrismButton><PrismButton type="button" disabled={columns.length>=20} onClick={()=>setBody(addColumn)}>Add column</PrismButton></div>}</>}
  {a.kind==='quiz'&&(editing?<div className="study-quiz">
   {paged(questions).map((q,i)=>{const index=pageOf(questions.length)*pageSize+i;return <QuestionEditor key={q.id??index} question={q} index={index} count={questions.length} error={faultFor(index)} change={change} remove={remove} sources={detail.snapshot.sources} onSource={openSource}/>;})}
   <Pager page={pageOf(questions.length)} size={CARD_PAGE} total={questions.length} onPage={setPage}/>
   <PrismButton type="button" onClick={()=>addEntry('questions',{question:'',options:['',''],answer:0,explanation:''},questions.length)}>Add question</PrismButton>
  </div>:<><form className="study-quiz" onSubmit={e=>{e.preventDefault();score();}}>
   <div className="study-progress"><span>{submitted?'Results':`Question ${at+1} of ${queue.length}`}</span><span>{answered} answered</span></div>
   {missing&&<p role="status">{missing}</p>}
   <div className="study-question-area">{questions.map((q,i)=><fieldset hidden={!queue.includes(i)||(!submitted&&i!==queue[at])} key={q.id??i}><legend>{i+1}. {q.question}</legend>{q.options.map((option:string,j:number)=><label key={j} className="study-choice" data-selected={answers[i]===j}><input type="radio" name={`question-${i}`} disabled={busy||submitted} checked={answers[i]===j} onChange={()=>answer(i,j)}/><span className="study-option-letter">{String.fromCharCode(65+j)}.</span><span>{option}</span></label>)}{submitted&&<p>{answers[i]===q.answer?'Correct.':'Correct answer: '+q.options[q.answer]+'.'} {q.explanation}</p>}{refs(q)}</fieldset>)}</div>
   <footer className="study-player-controls">{!submitted?<><PrismButton type="button" disabled={at===0} onClick={()=>setQuestionIndex(at-1)}><ChevronLeft size={16}/> Previous</PrismButton>{at<queue.length-1?<PrismButton key="next-question" type="button" className="study-primary" onClick={event=>{event.preventDefault();setQuestionIndex(at+1);}}>Next <ChevronRight size={16}/></PrismButton>:<PrismButton key="score-quiz" type="submit" className="study-primary" disabled={busy}>Score quiz</PrismButton>}</>:<><strong>{queue.length-wrong.length} / {queue.length} correct</strong>{wrong.length>0&&<PrismButton type="button" onClick={()=>retryQuiz(wrong)}>Retry wrong ones</PrismButton>}<PrismButton type="button" onClick={()=>retryQuiz(null)}>Retry quiz</PrismButton></>}</footer>
   </form>{submitted&&<details><summary>Attempt history</summary>{detail.attempts.map((attempt,i)=><p key={i}>{attempt.score}/{attempt.total} · {new Date(attempt.created*1000).toLocaleString()}</p>)}</details>}</>)}
  {a.kind==='flashcards'&&(editing?<div>
   {paged<any>(body.cards).map((c,i)=>{const index=pageOf(body.cards.length)*pageSize+i;return <CardEditor key={c.id??index} card={c} index={index} count={body.cards.length} error={faultFor(index)} change={change} remove={remove} sources={detail.snapshot.sources} onSource={openSource}/>;})}
   <Pager page={pageOf(body.cards.length)} size={CARD_PAGE} total={body.cards.length} onPage={setPage}/>
   <PrismButton type="button" onClick={()=>addEntry('cards',{front:'',back:''},body.cards.length)}>Add card</PrismButton>
  </div>:<div className="study-flashcards"><div className="study-progress"><span>{due.length} due · {body.cards.length} cards</span><label><input type="checkbox" checked={practice} onChange={e=>{setPractice(e.target.checked);setCardIndex(0);setFlipped(false);}}/> Browse all cards</label></div>{card?<><FlipCard className="study-flashcard" flipped={flipped} onFlip={()=>setFlipped(v=>!v)} frontLabel="Show answer" backLabel="Show question" header={<span className="study-card-count">{position+1} / {cards.length}</span>} front={<span className="study-card-text">{card.front}</span>} back={<span className="study-card-text">{card.back}</span>} footer={<span className="study-card-hint">{flipped?'See question':'See answer'} · Space to flip</span>}/>{flipped&&refs(card)}<footer className="study-player-controls">{practice?<><PrismButton type="button" aria-label="Previous card" disabled={cardIndex===0} onClick={()=>{setCardIndex(i=>i-1);setFlipped(false);}}><ChevronLeft size={20}/></PrismButton><span className="study-muted">Browsing does not change progress</span><PrismButton type="button" aria-label="Next card" disabled={cardIndex>=cards.length-1} onClick={()=>{setCardIndex(i=>i+1);setFlipped(false);}}><ChevronRight size={20}/></PrismButton></>:flipped?RATINGS.map((rating,i)=><PrismButton type="button" key={rating} disabled={busy} title={`Key ${i+1}`} onClick={()=>rate(rating)}><span>{rating[0].toUpperCase()+rating.slice(1)}<span className="study-rating-next">{nextReviewLabel(learned,rating)}</span></span></PrismButton>):<span className="study-muted">Flip the card to rate your recall</span>}</footer></>:<div className="study-empty"><RotateCcw size={28}/><h3>No cards due</h3><p>Your progress is saved. Browse all cards to keep practicing.</p></div>}</div>)}
  {a.kind==='slides'&&<>{editing?(
   <div className="study-slide-editor">
    {slides.length===0&&<div className="study-empty"><Presentation size={28}/><h3>No slides yet</h3><p>Add a slide to start building this deck.</p><PrismButton type="button" onClick={()=>setBody(b=>({...b,slides:[{id:typeof crypto!=='undefined'&&typeof crypto.randomUUID==='function'?crypto.randomUUID():`slide-${Date.now()}`,title:'New slide',bullets:[],notes:''}]}))}>Add slide</PrismButton></div>}
    {slides.map((s:any,i:number)=><fieldset className="study-slide-edit-card" key={s.id??i} data-slide-index={i}>
     <legend>Slide {i+1}</legend>
     <label className="study-field">Slide title<input aria-label={`Slide ${i+1} title`} value={s.title??''} onChange={e=>update('slides',i,'title',e.target.value)}/></label>
     <label className="study-field">Bullets<textarea aria-label={`Slide ${i+1} bullets`} value={Array.isArray(s.bullets)?s.bullets.join('\n'):''} onChange={e=>update('slides',i,'bullets',e.target.value.split('\n'))}/></label>
     <label className="study-field">Speaker notes<textarea aria-label={`Slide ${i+1} speaker notes`} value={s.notes??''} onChange={e=>update('slides',i,'notes',e.target.value)}/></label>
     <div className="study-slide-edit-actions">
      <PrismButton type="button" disabled={i===0} onClick={()=>moveSlide(i,-1)}>Move up</PrismButton>
      <PrismButton type="button" disabled={i>=slides.length-1} onClick={()=>moveSlide(i,1)}>Move down</PrismButton>
      <PrismButton type="button" onClick={()=>addSlide(i)}>Add slide</PrismButton>
      <PrismButton type="button" disabled={slides.length<=1} onClick={()=>removeSlide(i)}>Delete slide</PrismButton>
     </div>
     {refs(s)}
    </fieldset>)}
   </div>
  ):(
   <div className="study-slide-player" ref={playerRef} data-fullscreen-mode={fullscreenMode} data-fullscreen={fullscreenMode==='fallback'?'true':undefined}>
    {slideCount===0?<div className="study-empty"><Presentation size={28}/><h3>No slides yet</h3><p>Edit this deck to add a slide.</p></div>:<>
     <div className="study-slide-stage">{showSlide(activeSlide,safeSlide)}</div>
     <div className="study-slide-thumbs" role="group" aria-label="Slide thumbnails">
      {slides.map((s:any,i:number)=><PrismButton type="button" key={s.id??i} className="study-slide-thumb" data-active={i===safeSlide?'true':undefined} aria-label={`Slide ${i+1}: ${s.title??''}`} aria-current={i===safeSlide?'step':undefined} onClick={()=>navigateSlide(i)}>
       <span className="study-slide-thumb__num">{i+1}</span>
       <span className="study-slide-thumb__title">{s.title||'Untitled slide'}</span>
      </PrismButton>)}
     </div>
     <details className="study-speaker-notes" open={showingNotes} onToggle={event=>{const open=event.currentTarget.open;setSpeakerNotesOpen(prev=>prev[speakerKey]===open?prev:{...prev,[speakerKey]:open});}}>
      <summary>Speaker notes</summary>
      <p>{typeof activeSlide.notes==='string'&&activeSlide.notes.trim()?activeSlide.notes:'No speaker notes for this slide.'}</p>
     </details>
     <div className="study-player-controls" ref={slideToolbarRef}>
      <PrismButton type="button" disabled={safeSlide===0} onClick={()=>navigateSlide(safeSlide-1)}>Previous slide</PrismButton>
      <span className="study-slide-counter" aria-live="polite">{safeSlide+1} / {slideCount}</span>
      <PrismButton type="button" disabled={safeSlide>=slideCount-1} onClick={()=>navigateSlide(safeSlide+1)}>Next slide</PrismButton>
      <PrismButton type="button" data-slide-fullscreen="true" aria-pressed={fullscreenMode!=='off'} onClick={toggleSlideFullscreen} icon={fullscreenMode==='off'?<Maximize2 size={14}/>:<Minimize2 size={14}/>}>{fullscreenMode==='off'?'Fullscreen':'Exit fullscreen'}</PrismButton>
     </div>
    </>}
   </div>
  )}</>}
  {a.kind==='mindmap'&&<MindMapCanvas key={a.id} nodes={body.nodes??[]} sources={detail.snapshot.sources} editing={editing} onLabelChange={relabel} onSource={openSource}/>}
  {a.kind==='podcast'&&<>{editing?<textarea aria-label="Podcast transcript" value={typeof body.transcript==='string'?body.transcript:''} onChange={e=>setBody(b=>({...b,transcript:e.target.value}))}/>:<PodcastAudio vaultPath={vaultPath} artifact={a} body={body} sources={detail.snapshot.sources} onSource={onSource}/>}{editing&&Array.isArray(body.sourceIds)&&body.sourceIds.length>0&&<CitationChips sourceIds={body.sourceIds} sources={detail.snapshot.sources} onSource={onSource}/>}</>}
  </div>
 </section>;
}
const SPEAKER_COLORS = ['#60a5fa', '#f472b6', '#34d399', '#fbbf24', '#a78bfa', '#fb7185'];
// Built-in Chatterbox-Nano voices keep preview/synthesis controls usable while
// the model is still unbundled/dev-missing and auto-downloads on first use.
const FALLBACK_TTS_VOICES: PodcastVoiceProfile[] = [
 { id: 'narrator-us', name: 'Alex', role: 'host', sampleAvailable: true },
 { id: 'guest-uk', name: 'Maya', role: 'guest', sampleAvailable: true },
 { id: 'guest-soft', name: 'Sam', role: 'guest', sampleAvailable: true },
];
function availableVoices(status: PodcastTtsStatus | null): PodcastVoiceProfile[] {
 if (!status) return [];
 const listed = Array.isArray(status.voices) ? status.voices : [];
 if (listed.length) return listed;
 return status.state === 'error' ? [] : FALLBACK_TTS_VOICES;
}

interface PodcastProgressState {
 progress: number;
 stage?: string;
 currentSegment?: number | null;
 totalSegments?: number | null;
}

// Transcript dropdowns opened in this session, kept across remounts of the material view.
const audioLoadFailed=()=>toast.error('The saved audio for this podcast could not be loaded.',{key:'podcast-audio'});
const openPodcastTranscripts=new Set<string>();

function PodcastAudio({vaultPath,artifact:a,body,sources,onSource}:{vaultPath:string;artifact:Artifact;body:Record<string,any>;sources:StudySource[];onSource:(id:string)=>void}){
 const transcript=useMemo(()=>buildPodcastTranscript(body),[body]);
 const speakerKey=transcript.speakers.join('\u0000');
 const transcriptRef=useRef(transcript);transcriptRef.current=transcript;
 const [tts,setTts]=useState<PodcastTtsStatus|null>(null);
 const [ttsProgress,setTtsProgress]=useState<PodcastTtsProgressEvent|null>(null);
 const [ttsError,setTtsError]=useState('');
 const [ttsLoading,setTtsLoading]=useState(true);
 const [voiceBySpeaker,setVoiceBySpeaker]=useState<Record<string,string>>({});
 const [previewSpeaker,setPreviewSpeaker]=useState<string|null>(null);
 const [previewBusy,setPreviewBusy]=useState<string|null>(null);
 const previewAudioRef=useRef<HTMLAudioElement|null>(null);
 const previewUrlRef=useRef('');
 const [audioUrl,setAudioUrl]=useState('');
 const audioUrlRef=useRef('');
 const [audioInfo,setAudioInfo]=useState<PodcastAudioResult|null>(null);
 const [hasGenerated,setHasGenerated]=useState(false);
 const [transcriptOpen,setTranscriptOpen]=useState(()=>openPodcastTranscripts.has(a.id));
 const [generating,setGenerating]=useState(false);
 const [progress,setProgress]=useState<PodcastProgressState|null>(null);
 const [error,setError]=useState('');
 const [notice,setNotice]=useState('');
 const requestIdRef=useRef<string|null>(null);
 const jobIdRef=useRef<string|null>(null);
 const cancelledRef=useRef(false);
 const mountedRef=useRef(true);

 useEffect(()=>{
  mountedRef.current=true;
  return ()=>{
   mountedRef.current=false;
   previewAudioRef.current?.pause();
   if(previewUrlRef.current){URL.revokeObjectURL(previewUrlRef.current);previewUrlRef.current='';}
   if(audioUrlRef.current){URL.revokeObjectURL(audioUrlRef.current);audioUrlRef.current='';}
  };
 },[]);

 // Chatterbox-Nano status (badge + voice profiles).
 useEffect(()=>{
  let alive=true;
  setTtsLoading(true);setTtsError('');
  getPodcastTtsStatus().then(status=>{
   if(!alive)return;
   setTts(status);
   setTtsProgress(null);
   setVoiceBySpeaker(previous=>reconcileVoiceAssignments(transcriptRef.current.speakers,availableVoices(status),previous));
  }).catch(reason=>{if(alive)setTtsError(String(reason));}).finally(()=>{if(alive)setTtsLoading(false);});
  return ()=>{alive=false;};
 },[vaultPath]);

 const refreshTtsStatus=useCallback(async()=>{
  try{
   const status=await getPodcastTtsStatus();
   if(!mountedRef.current)return;
   setTts(status);
   setTtsError('');
   setTtsProgress(null);
   setVoiceBySpeaker(previous=>reconcileVoiceAssignments(transcriptRef.current.speakers,availableVoices(status),previous));
  }catch(reason){
   if(mountedRef.current)setTtsError(String(reason));
  }
 },[]);

 // Best-effort on-demand Chatterbox-Nano download progress.
 useEffect(()=>{
  let alive=true;let unlisten:(()=>void)|undefined;
  void listen<PodcastTtsProgressEvent>('podcast-tts-progress',({payload})=>{
   if(!alive||!payload)return;
   if(payload.state==='downloading'){
    setTtsProgress(payload);
    setTtsError('');
    setTts(previous=>previous?{...previous,state:'downloading',message:payload.message??previous.message}:previous);
    return;
   }
   if(payload.state==='ready'){
    setTtsProgress(null);
    void refreshTtsStatus();
    return;
   }
   setTtsProgress(null);
   setTtsError(payload.message??'Voice model download failed.');
   setTts(previous=>previous?{...previous,state:'error',message:payload.message??previous.message}:previous);
  }).then(stop=>{unlisten=stop;if(!alive){stop();unlisten=undefined;}}).catch(()=>{});
  return ()=>{alive=false;unlisten?.();};
 },[refreshTtsStatus]);

 useEffect(()=>{
  if(!tts)return;
  setVoiceBySpeaker(previous=>reconcileVoiceAssignments(transcriptRef.current.speakers,availableVoices(tts),previous));
 },[tts,speakerKey]);

 const applyAudioBytes=useCallback((bytes:ArrayBuffer)=>{
  if(!bytes.byteLength)return false;
  const next=URL.createObjectURL(new Blob([bytes],{type:'audio/mpeg'}));
  if(audioUrlRef.current)URL.revokeObjectURL(audioUrlRef.current);
  audioUrlRef.current=next;setAudioUrl(next);return true;
 },[]);

 // Saved MP3 for this artifact (kept across regeneration).
 useEffect(()=>{
  let alive=true;
  setAudioInfo(null);setHasGenerated(false);
  if(audioUrlRef.current){URL.revokeObjectURL(audioUrlRef.current);audioUrlRef.current='';}
  setAudioUrl('');
  void study.podcastAudio(vaultPath,a.id).then(bytes=>{if(alive)applyAudioBytes(bytes);}).catch(reason=>{
   // A podcast that has no saved audio yet fails the same read.
   if(alive&&!/no saved audio|os error [23]\b|not found|no such file/i.test(String(reason)))audioLoadFailed();
  });
  return ()=>{alive=false;};
 },[vaultPath,a.id,a.version,applyAudioBytes]);

 // Multi-speaker synthesis progress (stage + currentSegment / totalSegments).
 useEffect(()=>{
  let alive=true;let unlisten:(()=>void)|undefined;
  void listen<StudyTaskProgressEvent>('study-task-progress',({payload})=>{
   if(!alive||!payload)return;
   if(!vaultPathsEqual(payload.vaultPath,vaultPath))return;
   const activeRequest=requestIdRef.current;
   if(!activeRequest||payload.requestId!==activeRequest)return;
   if(payload.jobId){
    jobIdRef.current=payload.jobId;
    if(cancelledRef.current)void knowledge.cancel(payload.jobId).catch(()=>{});
   }
   setProgress({
    progress:typeof payload.progress==='number'&&Number.isFinite(payload.progress)?payload.progress:0,
    stage:typeof payload.stage==='string'?payload.stage:undefined,
    currentSegment:typeof payload.currentSegment==='number'?payload.currentSegment:null,
    totalSegments:typeof payload.totalSegments==='number'?payload.totalSegments:null,
   });
  }).then(stop=>{unlisten=stop;if(!alive){stop();unlisten=undefined;}}).catch(()=>{});
  return ()=>{alive=false;unlisten?.();};
 },[vaultPath]);

 const stopPreview=useCallback(()=>{
  const audio=previewAudioRef.current;
  previewAudioRef.current=null;
  if(audio){try{audio.pause();audio.src='';}catch{/* ignore */}}
  if(previewUrlRef.current){URL.revokeObjectURL(previewUrlRef.current);previewUrlRef.current='';}
  setPreviewSpeaker(null);
 },[]);

 const playPreview=async(speaker:string,voiceId:string)=>{
  if(!voiceId||previewBusy)return;
  stopPreview();
  setPreviewBusy(speaker);setError('');
  try{
   const bytes=await previewVoice(voiceId);
   if(!mountedRef.current)return;
   if(!Array.isArray(bytes)||!bytes.length)throw new Error('The voice preview returned no audio.');
   const url=URL.createObjectURL(new Blob([new Uint8Array(bytes)],{type:'audio/wav'}));
   previewUrlRef.current=url;
   const audio=new Audio(url);
   previewAudioRef.current=audio;
   setPreviewSpeaker(speaker);
   audio.addEventListener('ended',()=>{if(mountedRef.current)stopPreview();});
   void audio.play().then(()=>undefined,()=>{if(mountedRef.current&&previewAudioRef.current===audio)setPreviewSpeaker(null);});
   if(tts?.state!=='ready')void refreshTtsStatus();
  }catch(reason){
   stopPreview();
   if(mountedRef.current)setError(String(reason));
  }finally{
   if(mountedRef.current)setPreviewBusy(null);
  }
 };

 const setSpeakerVoice=(speaker:string,voiceId:string)=>setVoiceBySpeaker(previous=>({...previous,[speaker]:voiceId}));

 const generate=async()=>{
  if(generating)return;
  const voices=availableVoices(tts);
  const valid=new Set(voices.map(voice=>voice.id));
  const mappings=transcript.speakers.map(speaker=>({speakerId:speaker,voiceId:voiceBySpeaker[speaker]??''}));
  if(!mappings.length){setError('This podcast has no speakers to synthesize.');return;}
  if(mappings.some(mapping=>!mapping.voiceId||(valid.size>0&&!valid.has(mapping.voiceId)))){
   setError('Assign a voice to every speaker before generating audio.');return;
  }
  const requestId=typeof crypto!=='undefined'&&typeof crypto.randomUUID==='function'?crypto.randomUUID():`podcast-${Date.now()}`;
  requestIdRef.current=requestId;jobIdRef.current=null;cancelledRef.current=false;
  setGenerating(true);setError('');setNotice('');
  setProgress({progress:0,stage:'Preparing podcast audio…',currentSegment:null,totalSegments:null});
  try{
   const result=await generatePodcastAudio({vaultPath,artifactId:a.id,speakers:mappings,requestId});
   if(!mountedRef.current)return;
   setAudioInfo(result);setHasGenerated(true);
   setProgress({progress:1,stage:'Podcast audio ready',currentSegment:null,totalSegments:null});
   const detail=[formatPodcastDuration(result.durationSec),formatPodcastSize(result.sizeBytes)].filter(Boolean).join(' · ');
   setNotice(detail?`Podcast audio ready · ${detail}`:'Podcast audio ready.');
   if(tts?.state!=='ready')await refreshTtsStatus();
   try{
    const bytes=await study.podcastAudio(vaultPath,a.id);
    if(mountedRef.current)applyAudioBytes(bytes);
   }catch{audioLoadFailed();}
  }catch(reason){
   if(!mountedRef.current)return;
   const message=String(reason);
   if(cancelledRef.current||/cancel/i.test(message))setNotice('Audio generation cancelled.');
   else setError(message);
   setProgress(null);
  }finally{
   if(mountedRef.current)setGenerating(false);
   requestIdRef.current=null;jobIdRef.current=null;
  }
 };

 const cancelGeneration=async()=>{
  if(!generating)return;
  cancelledRef.current=true;
  setNotice('Cancelling audio generation…');
  const jobId=jobIdRef.current;
  if(!jobId)return;
  try{await knowledge.cancel(jobId);}catch(reason){if(mountedRef.current)setError(String(reason));}
 };

 const voices=availableVoices(tts);
 const ttsUsable=!!tts&&tts.state!=='error'&&voices.length>0;
 const voicesReady=ttsUsable;
 const mappingsValid=transcript.speakers.length>0&&transcript.segments.length>0&&transcript.speakers.every(speaker=>{
  const selected=voiceBySpeaker[speaker]??'';
  return !!selected&&(voices.length===0||voices.some(voice=>voice.id===selected));
 });
 const canGenerate=ttsUsable&&mappingsValid&&!generating;
 const downloadPercent=ttsProgress?.state==='downloading'
  ? (typeof ttsProgress.totalBytes==='number'&&ttsProgress.totalBytes>0
    ? Math.max(0,Math.min(100,Math.round(((ttsProgress.downloadedBytes??0)/ttsProgress.totalBytes)*100)))
    : typeof ttsProgress.totalFiles==='number'&&ttsProgress.totalFiles>0
      ? Math.max(0,Math.min(100,Math.round(((ttsProgress.fileIndex??0)/ttsProgress.totalFiles)*100)))
      : null)
  : null;
 const downloadingModel=tts?.state==='downloading'||ttsProgress?.state==='downloading';
 const statusState=downloadingModel?'downloading':tts?.state??(ttsError?'error':ttsLoading?'loading':'error');
 const statusLabel=downloadingModel
  ? `Downloading voice model…${downloadPercent!==null?` ${downloadPercent}%`:''}`
  : tts?({ready:'Ready · Chatterbox-Nano 110M (Local)',missing:'Download needed on first run',downloading:'Downloading voice model…',error:'Error'}[tts.state]??'Error'):ttsError?'Error':'Checking local voices…';
 const progressValue=progress?Math.max(0,Math.min(1,progress.progress)):0;
 const percent=Math.round(progressValue*100);
 const segmentSummary=progress?.currentSegment&&progress?.totalSegments?`${progress.currentSegment} / ${progress.totalSegments}`:`${percent}%`;
 let fileUrl='';
 if(audioInfo?.audioPath){
  try{
   const internals=(window as unknown as {__TAURI_INTERNALS__?:{convertFileSrc?:(path:string)=>string}}).__TAURI_INTERNALS__;
   if(typeof internals?.convertFileSrc==='function')fileUrl=internals.convertFileSrc(audioInfo.audioPath);
  }catch{/* fall back to the fetched audio blob */}
 }
 const hasAudio=!!audioUrl||!!fileUrl||!!audioInfo||hasGenerated;
 const playableUrl=audioUrl||fileUrl;

 return <div className="study-podcast-studio">
  {Array.isArray(body.sourceIds)&&body.sourceIds.length>0&&<CitationChips sourceIds={body.sourceIds} sources={sources} onSource={onSource}/>}
  <div className="study-podcast-status-row">
   <span className="study-tts-badge" data-state={statusState} role="status" title={tts?.message||ttsError||undefined}>{statusLabel}</span>
   {(ttsError||tts?.message)&&<span className="study-muted study-podcast-status-message">{ttsError||tts?.message}</span>}
   {downloadingModel&&<div className="study-podcast-tts-progress" role="progressbar" aria-label="Voice model download progress" aria-valuemin={0} aria-valuemax={100} {...(downloadPercent!==null?{'aria-valuenow':downloadPercent}:{})}>
    <span style={{width:`${downloadPercent??35}%`}}/>
   </div>}
  </div>
  <fieldset className="study-speaker-panel">
   <legend>Speakers &amp; voices</legend>
   {transcript.speakers.map((speaker,index)=>{
    const selectedVoice=voiceBySpeaker[speaker]??'';
    const profile=voices.find(voice=>voice.id===selectedVoice);
    const previewEnabled=!!selectedVoice&&ttsUsable&&!generating&&previewBusy===null&&(tts?.state!=='ready'||profile?.sampleAvailable!==false);
    return <div className="study-speaker-row" key={speaker} style={{['--speaker-accent' as string]:SPEAKER_COLORS[index%SPEAKER_COLORS.length]}}>
     <span className="study-speaker-chip">{speaker}</span>
     <select className="study-voice-select" aria-label={`Voice for ${speaker}`} value={selectedVoice} disabled={!ttsUsable||generating} onChange={event=>setSpeakerVoice(speaker,event.target.value)}>
      {!voices.length&&<option value="">{tts?.state==='missing'?'Voice model needed':'No voices available'}</option>}
      {voices.map(voice=><option key={voice.id} value={voice.id}>{voice.name}{voice.role?` · ${voice.role}`:''}</option>)}
     </select>
     <PrismButton type="button" className="study-voice-preview" aria-label={`Preview voice for ${speaker}`} title={profile?`Preview ${profile.name}`:'Preview voice'} disabled={!previewEnabled} onClick={()=>{if(previewSpeaker===speaker){stopPreview();return;}void playPreview(speaker,selectedVoice);}}>
      {previewBusy===speaker?<PrismSpinner size="sm"/>:previewSpeaker===speaker?<Square size={12} filled/>:<Play size={12}/>}
      <span>{previewBusy===speaker?'Preparing…':previewSpeaker===speaker?'Playing…':'Preview'}</span>
     </PrismButton>
    </div>;
   })}
  </fieldset>
  <div className="study-podcast-action-row">
   <PrismButton type="button" className="study-podcast-generate" disabled={!canGenerate} onClick={()=>void generate()}>
    {generating?<PrismSpinner size="sm"/>:<Play size={13} filled/>}
    <span>{generating?'Generating audio…':hasAudio?'Regenerate Audio':'Generate Podcast Audio'}</span>
   </PrismButton>
   {generating&&<PrismButton type="button" className="study-podcast-cancel" onClick={()=>void cancelGeneration()}>Cancel</PrismButton>}
  </div>
  {!ttsLoading&&!generating&&(tts?.state==='missing'||!voicesReady)&&<p className="study-muted">{tts?.state==='missing'?'Chatterbox-Nano downloads automatically on first use.':ttsError?'Could not load local voice profiles.':tts?.message||'Voice profiles are unavailable.'}</p>}
  {generating&&<div className="study-podcast-progress" role="group" aria-label="Podcast audio generation progress" data-stage={progress?.stage??''} data-current-segment={progress?.currentSegment??''} data-total-segments={progress?.totalSegments??''}>
   <div className="study-progress"><span>{progress?.stage??'Generating podcast audio…'}</span><span>{segmentSummary}</span></div>
   <div className="study-progress-track" role="progressbar" aria-label="Podcast audio progress" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}><span style={{width:`${percent}%`}}/></div>
  </div>}
  {error&&<p role="alert">{error}</p>}
  {notice&&<p role="status" className="study-podcast-notice">{notice}</p>}
  {playableUrl?<div className="study-podcast-player"><audio controls src={playableUrl} aria-label="Generated podcast audio"/>{audioInfo&&<p className="study-muted">Generated audio · {formatPodcastDuration(audioInfo.durationSec)} · {formatPodcastSize(audioInfo.sizeBytes)}</p>}</div>:<p className="study-muted">No saved audio for this episode yet. Generate podcast audio to listen and export MP3.</p>}
  {transcript.segments.length>0?<details className="study-podcast-transcript" open={transcriptOpen} onToggle={event=>{const open=event.currentTarget.open;setTranscriptOpen(open);if(open)openPodcastTranscripts.add(a.id);else openPodcastTranscripts.delete(a.id);}}>
   <summary><span>Transcript</span><span className="study-podcast-transcript-count">{transcript.segments.length} {transcript.segments.length===1?'turn':'turns'}</span></summary>
   {transcriptOpen&&<div className="study-podcast-turns" role="region" tabIndex={0} aria-label="Podcast transcript turns">
    {transcript.segments.map((segment,index)=><div className="study-podcast-turn" key={`${segment.speakerId}:${index}`} style={{['--speaker-accent' as string]:SPEAKER_COLORS[Math.max(0,transcript.speakers.indexOf(segment.speakerId))%SPEAKER_COLORS.length]}}>
     <strong className="study-podcast-speaker">{segment.speakerId}</strong>
     <p>{segment.text}</p>
    </div>)}
   </div>}
   <p className="study-muted">Edit this material to revise the script, then generate the audio again.</p>
  </details>:<p className="study-muted">This episode has no transcript text yet.</p>}
 </div>;
}
