import { rebindAgentApproval, resolveAgentApproval } from '../../services/agentApprovals';
import './study.css';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useEventDrivenPolling } from '../../utils/useEventDrivenPolling';
import { ChevronDown, ChevronUp, History } from '../icons';
import { knowledge, type AgentPending, type AgentOperation } from '../../services/knowledge';
import { traceRuntime } from '../../services/traceRuntime';
import { StarGlow } from '../ui/StarGlow';
import { PrismButton } from '../glisse';

function DiffPreview({ tool, preview }: { tool: string; preview?: string | null }) {
  const text = preview || '(no preview)';
  const lines = text.split('\n');
  return (
    <div className="agent-diff" role="group" aria-label={`Proposed ${tool.replaceAll('_', ' ')} preview`}>
      {lines.map((line, index) => {
        const kind = line.startsWith('+') && !line.startsWith('+++') ? 'add' : line.startsWith('-') && !line.startsWith('---') ? 'remove' : 'context';
        return (
          <div key={index} className={`agent-diff__line agent-diff__line--${kind}`} data-kind={kind}>
            {line || ' '}
          </div>
        );
      })}
    </div>
  );
}

/**
 * Collapsible "Agent history" dropdown shared by the notebook chat and the AI
 * sidebar. Automatically expands whenever a pending approval needs a decision,
 * rendering inline diff previews. Collapsed operation history pulses a short
 * StarBorder glow when fresh work arrives.
 */
export function AgentReview({onMessage,onVaultChanged}:{onMessage:(text:string)=>Promise<void>;onVaultChanged?:()=>void}) {
 const [pending,setPending]=useState<AgentPending[]>([]),[operations,setOperations]=useState<AgentOperation[]>([]),[stale,setStale]=useState<AgentPending|null>(null),[error,setError]=useState(''),[busy,setBusy]=useState(false);
 const [open,setOpen]=useState(false);
 const [glowKey,setGlowKey]=useState(0);
 const [glowing,setGlowing]=useState(false);
 const glowTimer=useRef<number|null>(null);
 const actionable=operations.filter(o=>o.undoAvailable||o.state.includes('recovery')).slice(0,10);
 const previous=useRef(new Set<string>());
 // Pending approvals always expand the panel so the decision is visible; fresh
 // work while collapsed still pulses the compact glow.
 useEffect(()=>{
  if(pending.length>0){setOpen(true);}
 }, [pending.length]);
 useEffect(()=>{
  const ids=new Set([...pending.map(p=>p.id),...actionable.map(o=>o.id)]);
  const fresh=[...ids].some(id=>!previous.current.has(id));
  previous.current=ids;
  if(!fresh||open||pending.length>0)return;
  setGlowKey(value=>value+1);
  setGlowing(true);
  if(glowTimer.current!==null)window.clearTimeout(glowTimer.current);
  glowTimer.current=window.setTimeout(()=>{setGlowing(false);glowTimer.current=null;},1800);
 },[pending,actionable,open]);
 useEffect(()=>()=>{if(glowTimer.current!==null)window.clearTimeout(glowTimer.current);},[]);
 const aliveRef=useRef(true);
 useEffect(()=>()=>{aliveRef.current=false;},[]);
 const refresh=useCallback(async()=>{const [p,o]=await Promise.all([knowledge.agentPending(),knowledge.agentOperations()]);if(aliveRef.current){setPending(p);setOperations(o);}},[]);
 const poll=useCallback(async()=>{try{await refresh();}catch(e){if(aliveRef.current)setError(String(e));}},[refresh]);
 // Event-driven refresh with a 2.5 s fallback while approvals are pending
 // (15 s idle); suspended entirely while the window is hidden.
 useEventDrivenPolling({active:pending.length>0,refresh:poll});
 const run=async(fn:()=>Promise<void>)=>{setBusy(true);setError('');try{await fn();await refresh();}catch(e){setError(String(e));}finally{setBusy(false);}};
 const approve=async(p:AgentPending)=>{setBusy(true);setError('');try{
  try{await resolveAgentApproval(p.id,true);}
  catch(e){
   if(String((e as Error)?.message ?? e).includes('CONFLICT:')){
    setStale(p);setPending(rows=>rows.filter(r=>r.id!==p.id));setOpen(true);return;
   }
   throw e;
  }
  onVaultChanged?.();await onMessage(`Approved \`${p.tool}\`.`);await refresh();
 }catch(e){setError(String(e));}finally{setBusy(false);}};
 const deny=async(p:AgentPending)=>{setBusy(true);setError('');try{await resolveAgentApproval(p.id,false);await onMessage(`Denied \`${p.tool}\`.`);await refresh();}catch(e){setError(String(e));}finally{setBusy(false);}};
 const generateFresh=async()=>{if(!stale)return;setBusy(true);setError('');try{
  const fresh=await knowledge.agentCall(stale.tool,stale.input,{traceId:traceRuntime.currentId()});
  if(fresh.approvalId)rebindAgentApproval(stale.id,fresh.approvalId);
  if(fresh.approvalId){
   const replacement:AgentPending={...stale,id:fresh.approvalId,preview:fresh.preview??stale.preview,createdAt:Date.now()};
   setPending(rows=>[...rows.filter(row=>row.id!==stale.id),replacement]);
  }
  setStale(null);
  await refresh();
 }catch(e){setError(String(e));}finally{setBusy(false);}};
 const counts=pending.length?`${pending.length} pending approval${pending.length===1?'':'s'}`:actionable.length?`${actionable.length} to review`:'Nothing to review';
 return <div className="agent-history" data-open={open?'true':undefined}>
  {glowing&&<div key={glowKey} className="agent-history-glow" aria-hidden="true"><StarGlow/></div>}
  <PrismButton type="button" className="agent-history-toggle" aria-expanded={open} onClick={()=>setOpen(value=>!value)}>
   <History size={14}/><span>Agent history</span><span className="agent-history-counts">{counts}</span>
   {open?<ChevronDown size={14} filled/>:<ChevronUp size={14}/>}
  </PrismButton>
  {open&&<div className="study-agent-review agent-review agent-history-body" role="region" aria-label="Agent history panel">
   {error&&<p role="alert">{error}</p>}
   {!!pending.length&&<h3>Pending approval</h3>}
   {pending.map(p=><article key={p.id} data-approval-id={p.id}>
    <div className="agent-review__heading"><strong>{p.tool.replaceAll('_',' ')}</strong><small>{p.notePath}</small></div>
    <DiffPreview tool={p.tool} preview={p.preview}/>
    <div className="study-toolbar"><PrismButton className="runtime-button" disabled={busy} onClick={()=>void approve(p)}>Approve</PrismButton><PrismButton className="runtime-button" disabled={busy} onClick={()=>void deny(p)}>Deny</PrismButton></div>
   </article>)}
   {stale&&<article role="alert" className="agent-review__stale"><p>The source changed. Generate and review a fresh preview.</p><PrismButton className="runtime-button" disabled={busy} onClick={()=>void generateFresh()}>Generate fresh preview</PrismButton></article>}
   <div className="agent-operation-list" aria-label="Agent operation history">{actionable.map(o=><article key={o.id}><small>{o.tool.replaceAll('_',' ')} · {o.notePath}</small>{o.undoAvailable?<PrismButton className="runtime-button" disabled={busy} onClick={()=>void run(async()=>{const result=await knowledge.agentUndoOperation(o.id);onVaultChanged?.();await onMessage(`Undid operation on ${result.relativePath}.`);})}>Undo operation</PrismButton>:<><p role="alert">Recovery required: {o.error}</p><PrismButton className="runtime-button" disabled={busy} onClick={()=>void run(async()=>{await knowledge.agentRecheckOperation(o.id);onVaultChanged?.();})}>Recheck recovery</PrismButton></>}</article>)}</div>
   {!pending.length&&!stale&&!actionable.length&&!error&&<p className="study-muted">No agent operations yet. Tool results and approvals will collect here.</p>}
  </div>}
 </div>;
}
