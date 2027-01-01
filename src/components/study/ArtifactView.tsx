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

/** Pure-Rust export matrix supported by `study_export`. */
export const STUDY_EXPORT_FORMATS: Record<string, string[]> = {
 table: ['csv', 'md'],
 quiz: ['md'],
 flashcards: ['apkg', 'csv', 'md'],
 mindmap: ['svg', 'md'],
 slides: ['pptx', 'md'],
 podcast: ['mp3', 'md'],
};

/** Friendly export action label; `Export MP3` stays exact for existing tests. */
export const studyExportLabel = (format: string): string =>
 format === 'apkg' ? 'Export Anki (.apkg)' : `Export ${format.toUpperCase()}`;

export function ArtifactView({vaultPath,detail,onRefresh,onRegenerate,onSource,onOpenNote,onVaultChanged}:{vaultPath:string;detail:ArtifactDetail;onRefresh:()=>Promise<void>;onRegenerate:()=>void;onSource:(id:string)=>void;onOpenNote?:(path:string)=>void;onVaultChanged?:()=>void}){
 const a=detail.artifact;const [body,setBody]=useState(()=>structuredClone(a.body));const [title,setTitle]=useState(a.title);const [editing,setEditing]=useState(false);const [error,setError]=useState('');const [notice,setNotice]=useState('');const [busy,setBusy]=useState(false);
 const [questionIndex,setQuestionIndex]=useState(0);
 const [filter,setFilter]=useState('');const [sort,setSort]=useState<number|null>(null);const [answers,setAnswers]=useState<Record<number,number>>({});const [submitted,setSubmitted]=useState(false); const [cardIndex,setCardIndex]=useState(0);const [flipped,setFlipped]=useState(false);const [practice,setPractice]=useState(false);const [slide,setSlide]=useState(0);
 const [speakerNotesOpen,setSpeakerNotesOpen]=useState<Record<string,boolean>>({});
 const playerRef=useRef<HTMLDivElement|null>(null);
 const slideToolbarRef=useRef<HTMLDivElement|null>(null);
 const [fullscreenMode,setFullscreenMode]=useState<'off'|'native'|'fallback'>('off');
 const fullscreenModeRef=useRef(fullscreenMode);fullscreenModeRef.current=fullscreenMode;
 const viewer=useRef<HTMLElement>(null);
 useEffect(()=>{viewer.current?.focus({preventScroll:true});},[a.id]);
 useEffect(()=>{setBody(structuredClone(a.body));setTitle(a.title);setEditing(false);setAnswers({});setSubmitted(false);setFlipped(false);setSlide(0);},[a.id,a.version]);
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
 const save=()=>run(async()=>{await study.request(vaultPath,'saveArtifact',{id:a.id,version:a.version,title,body});await onRefresh();});
 const saveAsNote=()=>run(async()=>{
  const res=await study.saveAsNote(vaultPath,a.id);
  toast.success(`Saved "${res.relativePath}" to vault.`,{key:'study-save-note',action:onOpenNote?{label:'Open',onClick:()=>onOpenNote(res.relativePath)}:undefined});
  onVaultChanged?.();
 });
 const formats=STUDY_EXPORT_FORMATS;
 const due=body.cards?.filter((c:any)=>{const r=detail.reviews.find(r=>r.cardId===c.id);return !r||r.due<=Date.now()/1000;})??[];const cards=practice?body.cards:due;const card=cards?.[cardIndex%Math.max(cards.length,1)];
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
 const removeSlide=(index:number)=>setBody((b:any)=>{
  const list=Array.isArray(b.slides)?[...b.slides]:[];
  if(list.length<=1)return b;
  list.splice(index,1);
  return {...b,slides:list};
 });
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
 return <section ref={viewer} tabIndex={-1} className="study-artifact" data-kind={a.kind} aria-label="Saved study material" onKeyDown={event=>{const target=event.target as HTMLElement;if(editing)return;if(a.kind==='slides'){if(target.closest('input,textarea,select,[contenteditable="true"],[role="menu"],dialog'))return;if(event.key==='ArrowRight'){event.preventDefault();navigateSlide(safeSlide+1);}else if(event.key==='ArrowLeft'){event.preventDefault();navigateSlide(safeSlide-1);}else if(event.key==='Home'){event.preventDefault();navigateSlide(0);}else if(event.key==='End'){event.preventDefault();navigateSlide(slideCount-1);}return;}if(target.closest('input,textarea,select,button,summary,dialog'))return;if(a.kind==='flashcards'&&event.key===' '){event.preventDefault();setFlipped(v=>!v);}if(a.kind==='flashcards'&&practice&&(event.key==='ArrowRight'||event.key==='ArrowLeft')){event.preventDefault();setCardIndex(i=>Math.max(0,Math.min(cards.length-1,i+(event.key==='ArrowRight'?1:-1))));setFlipped(false);}}}>
  <header className="study-artifact-header"><h2>{a.title}</h2><StudyMenu label="Material actions" icon={<MoreHorizontal size={20}/>}><PrismButton type="button" disabled={busy} onClick={()=>{setEditing(!editing);setBody(structuredClone(a.body));setTitle(a.title);}}>{editing?'Discard edits':'Edit'}</PrismButton><PrismButton type="button" disabled={busy||editing} onClick={onRegenerate}>Regenerate as new version</PrismButton><PrismButton type="button" disabled={busy||editing} onClick={()=>void saveAsNote()}>Save as note</PrismButton>{(formats[a.kind]??[]).map(format=><PrismButton type="button" key={format} disabled={busy||editing} onClick={()=>void run(async()=>{const saved=await study.export(vaultPath,a.id,format);setNotice(saved?'Export saved.':'Export cancelled; saved material is unchanged.');})}>{studyExportLabel(format)}</PrismButton>)}</StudyMenu></header>
  <details className="study-material-details"><summary>{detail.snapshot.sources.length} sources · Revision {a.version}{detail.sourcesChanged?' · Sources changed':''}{detail.snapshot.excerpts||body.shortfall?' · Limited coverage':''}</summary><p className="study-muted">Saved locally{detail.snapshot.excerpts?' · selected excerpts, not complete coverage':''}</p>{detail.sourcesChanged&&<p>Sources changed. This material keeps its original source versions.</p>}{body.shortfall&&<p>{body.shortfall}</p>}{detail.snapshot.sources.map(source=><details key={source.id}><summary>{source.path}</summary><pre>{source.text}</pre><PrismButton type="button" onClick={()=>onSource(source.id)}>Open current note</PrismButton></details>)}</details>
  {error&&<p role="alert">{error}</p>}{notice&&<p role="status">{notice}</p>}
  {editing&&<div className="study-edit-bar"><label className="study-field">Title<input value={title} onChange={e=>setTitle(e.target.value)}/></label><PrismButton type="button" disabled={busy} onClick={()=>void save()}>Save changes</PrismButton></div>}
  <div className="study-artifact-body" data-kind={a.kind} data-editing={editing}>
  {a.kind==='table'&&<><label className="study-field">Filter rows<input value={filter} onChange={e=>setFilter(e.target.value)}/></label><div className="study-table"><table><thead><tr>{body.columns.map((column:string,i:number)=><th key={i}>{editing?<input aria-label={`Column ${i+1}`} value={column} onChange={e=>setBody(b=>({...b,columns:b.columns.map((c:string,j:number)=>i===j?e.target.value:c)}))}/>:<PrismButton type="button" onClick={()=>setSort(sort===i?null:i)}>{column}{sort===i?' ↑':''}</PrismButton>}</th>)}<th>Sources</th></tr></thead><tbody>{body.rows.map((row:any,index:number)=>({row,index})).filter(({row}:any)=>row.cells.join(' ').toLowerCase().includes(filter.toLowerCase())).sort((a:any,b:any)=>sort===null?a.index-b.index:String(a.row.cells[sort]??'').localeCompare(String(b.row.cells[sort]??''),undefined,{numeric:true})).map(({row,index}:any)=><tr key={index}>{row.cells.map((cell:string|null,i:number)=><td key={i}>{editing?<input aria-label={`Row ${index+1} column ${i+1}`} value={cell??''} onChange={e=>update('rows',index,'cells',row.cells.map((c:string,j:number)=>i===j?e.target.value:c))}/>:cell??'Unknown'}</td>)}<td>{refs(row)}</td></tr>)}</tbody></table></div></>}
  {a.kind==='quiz'&&<><form className="study-quiz" onSubmit={e=>{e.preventDefault();void run(async()=>{await study.request(vaultPath,'quizAttempt',{id:a.id,answers:body.questions.map((_:any,i:number)=>answers[i]??null)});setSubmitted(true);await onRefresh();});}}>
   {!editing&&<div className="study-progress"><span>{submitted?'Results':`Question ${questionIndex+1} of ${body.questions.length}`}</span><span>{Object.keys(answers).length} answered</span></div>}
   <div className="study-question-area">{body.questions.map((q:any,i:number)=><fieldset hidden={!editing&&!submitted&&i!==questionIndex} key={q.id??i}><legend>{i+1}. {editing?<input aria-label={`Question ${i+1}`} value={q.question} onChange={e=>update('questions',i,'question',e.target.value)}/>:q.question}</legend>{q.options.map((option:string,j:number)=><label key={j} className="study-choice" data-selected={(editing?q.answer===j:answers[i]===j)}><input type="radio" name={`question-${i}`} disabled={busy||submitted} checked={editing?q.answer===j:answers[i]===j} onChange={()=>editing?update('questions',i,'answer',j):setAnswers(a=>({...a,[i]:j}))}/><span className="study-option-letter">{String.fromCharCode(65+j)}.</span>{editing?<input aria-label={`Question ${i+1} option ${j+1}`} value={option} onChange={e=>update('questions',i,'options',q.options.map((o:string,k:number)=>j===k?e.target.value:o))}/>:<span>{option}</span>}</label>)}{editing?<textarea aria-label={`Explanation ${i+1}`} value={q.explanation} onChange={e=>update('questions',i,'explanation',e.target.value)}/>:submitted&&<p>{answers[i]===q.answer?'Correct.':'Correct answer: '+q.options[q.answer]+'.'} {q.explanation}</p>}{refs(q)}</fieldset>)}</div>
   {!editing&&<footer className="study-player-controls">{!submitted?<><PrismButton type="button" disabled={questionIndex===0} onClick={()=>setQuestionIndex(i=>i-1)}><ChevronLeft size={16}/> Previous</PrismButton>{questionIndex<body.questions.length-1?<PrismButton key="next-question" type="button" className="study-primary" onClick={event=>{event.preventDefault();setQuestionIndex(i=>i+1);}}>Next <ChevronRight size={16}/></PrismButton>:<PrismButton key="score-quiz" type="submit" className="study-primary" disabled={busy}>Score quiz</PrismButton>}</>:<><strong>{body.questions.filter((q:any,i:number)=>q.answer===answers[i]).length} / {body.questions.length} correct</strong><PrismButton type="button" onClick={()=>{setAnswers({});setSubmitted(false);setQuestionIndex(0);}}>Retry quiz</PrismButton></>}</footer>}
   </form>{submitted&&<details><summary>Attempt history</summary>{detail.attempts.map((attempt,i)=><p key={i}>{attempt.score}/{attempt.total} · {new Date(attempt.created*1000).toLocaleString()}</p>)}</details>}</>}
  {a.kind==='flashcards'&&(editing?<div>{body.cards.map((c:any,i:number)=><fieldset key={c.id}><label>Front<textarea value={c.front} onChange={e=>update('cards',i,'front',e.target.value)}/></label><label>Back<textarea value={c.back} onChange={e=>update('cards',i,'back',e.target.value)}/></label>{refs(c)}</fieldset>)}</div>:<div className="study-flashcards"><div className="study-progress"><span>{due.length} due · {body.cards.length} cards</span><label><input type="checkbox" checked={practice} onChange={e=>{setPractice(e.target.checked);setCardIndex(0);setFlipped(false);}}/> Browse all cards</label></div>{card?<><FlipCard className="study-flashcard" flipped={flipped} onFlip={()=>setFlipped(v=>!v)} frontLabel="Show answer" backLabel="Show question" header={<span className="study-card-count">{cardIndex%cards.length+1} / {cards.length}</span>} front={<span className="study-card-text">{card.front}</span>} back={<span className="study-card-text">{card.back}</span>} footer={<span className="study-card-hint">{flipped?'See question':'See answer'} · Space to flip</span>}/>{flipped&&refs(card)}<footer className="study-player-controls">{practice?<><PrismButton type="button" aria-label="Previous card" disabled={cardIndex===0} onClick={()=>{setCardIndex(i=>i-1);setFlipped(false);}}><ChevronLeft size={20}/></PrismButton><span className="study-muted">Browsing does not change progress</span><PrismButton type="button" aria-label="Next card" disabled={cardIndex>=cards.length-1} onClick={()=>{setCardIndex(i=>i+1);setFlipped(false);}}><ChevronRight size={20}/></PrismButton></>:flipped?['again','hard','good','easy'].map(rating=><PrismButton type="button" key={rating} disabled={busy} onClick={()=>void run(async()=>{await study.request(vaultPath,'review',{id:a.id,cardId:card.id,rating});setFlipped(false);await onRefresh();})}>{rating[0].toUpperCase()+rating.slice(1)}</PrismButton>):<span className="study-muted">Flip the card to rate your recall</span>}</footer></>:<div className="study-empty"><RotateCcw size={28}/><h3>No cards due</h3><p>Your progress is saved. Browse all cards to keep practicing.</p></div>}</div>)}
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
  {a.kind==='mindmap'&&<MindMapCanvas key={a.id} nodes={body.nodes??[]} sources={detail.snapshot.sources} editing={editing} onLabelChange={(id,label)=>{const index=Array.isArray(body.nodes)?body.nodes.findIndex((n:any)=>n.id===id):-1;if(index>=0)update('nodes',index,'label',label);}} onSource={onSource}/>}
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
  void study.podcastAudio(vaultPath,a.id).then(bytes=>{if(alive)applyAudioBytes(bytes);}).catch(()=>{});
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
   }catch{/* metadata still confirms generated audio */}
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
