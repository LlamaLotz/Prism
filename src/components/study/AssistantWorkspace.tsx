import { Maximize2, Minimize2, Settings, X } from '../icons';
import type { OmniRouteConfig } from '../../types';
import { useEffect, useState } from 'react';
import { sharedStudy, study, useSharedStudy } from '../../services/study';
import { knowledge } from '../../services/knowledge';
import { SharedChat, type ChatModelPicker } from './SharedChat';
import './study.css';
export function AssistantWorkspace({vaultPath,openRequest,onConsumed,onOpenSettings,onConfigChange,config,modelPicker,onVaultChanged,expanded,autoExpanded,onExpand,onCollapse,onViewTraceInGraph}:{autoExpanded?:boolean;expanded?:boolean;onExpand?:()=>void;onCollapse?:()=>void;vaultPath:string;openRequest?:{sessionId:string;ts:number}|null;onConsumed:()=>void;onOpenSettings:()=>void;onConfigChange?:(patch:Partial<OmniRouteConfig>)=>void|Promise<unknown>;config:OmniRouteConfig;modelPicker?:ChatModelPicker;onVaultChanged?:()=>void;onViewTraceInGraph?:()=>void}){
 const [error,setError]=useState('');const shared=useSharedStudy(vaultPath);
 useEffect(()=>{if(!openRequest)return;let alive=true;void(async()=>{try{const rows=await knowledge.listChats(null,null,500);const entry=rows.find(r=>r.id===openRequest.sessionId);if(!entry)throw new Error('Conversation is unavailable');await study.adopt(vaultPath,entry);await sharedStudy.open(vaultPath,entry.id);}catch(e){if(alive)setError(String(e));}finally{if(alive)onConsumed();}})();return()=>{alive=false;};},[vaultPath,openRequest?.ts]);
 const activeCount=Object.keys(shared.details).length;
 const activeDetail=shared.active?shared.details[shared.active]:undefined;
 const effectiveProvider=activeDetail?.providerId??modelPicker?.value??'';
 const configured=Boolean(effectiveProvider||(config.baseUrl?.trim()&&config.model?.trim()));
 const statusState=shared.active&&shared.running[shared.active]
   ? 'running'
   : !configured
     ? 'unconfigured'
     : shared.active&&shared.errors[shared.active]
       ? 'error'
       : 'ready';
 const status=statusState==='running'
   ? 'Responding…'
   : statusState==='unconfigured'
     ? 'Not configured'
     : statusState==='error'
       ? 'Attention needed'
       : shared.active
         ? 'Ready'
         : activeCount>0
           ? 'Pick up a conversation'
           : 'Ready';
 return <div className="study-assistant">
  <div className="study-toolbar study-assistant__header">
   <div className="study-assistant__heading">
    <h2>AI assistant</h2>
    <span className="study-assistant__subtitle" data-status={statusState}><span className="study-assistant__status-dot" data-status={statusState} aria-hidden="true"/>{status}</span>
   </div>
   <div className="study-assistant__actions">
    <button onClick={onExpand} disabled={autoExpanded} aria-label={autoExpanded ? 'Chat fills this narrow window' : expanded ? 'Restore sidebar' : 'Expand chat'} title={autoExpanded ? 'Chat fills this narrow window' : expanded ? 'Restore sidebar' : 'Expand chat'}>{expanded ? <Minimize2 size={16} filled/> : <Maximize2 size={16}/>}</button>
    <button onClick={onCollapse} aria-label="Collapse AI sidebar" title="Close AI sidebar"><X size={16}/></button>
    <button onClick={onOpenSettings} aria-label="AI settings" title="AI settings"><Settings size={16}/></button>
   </div>
  </div>
  {error&&<p role="alert">{error}</p>}
  <SharedChat config={config} modelPicker={modelPicker} onVaultChanged={onVaultChanged} vaultPath={vaultPath} onOpenSettings={onOpenSettings} onConfigChange={onConfigChange} onViewTraceInGraph={onViewTraceInGraph} />
 </div>;
}
