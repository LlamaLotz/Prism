import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { ArrowUp, ShieldCheck, Square } from '../icons';
import { ModelPicker, type ModelPickerOption } from './ModelPicker';
import { PrismButton } from '../glisse';
import './PromptBar.css';
import './notebook-tokens.css';
export interface PromptModel { value: string; options: ModelPickerOption[]; disabled?: boolean; onChange: (value: string) => void | Promise<unknown> }
/** Adapters own dispatch and persistence; this component owns input interaction. */
export function PromptBar({value,onChange,onSend,onStop,running=false,disabled=false,label='Message',placeholder='Ask about your sources…',model,context,onContext,agent,onAgent,extra}: {
 value:string;onChange:(value:string)=>void;onSend:()=>void|Promise<unknown>;onStop?:()=>void|Promise<unknown>;running?:boolean;disabled?:boolean;label?:string;placeholder?:string;model?:PromptModel;context?:ReactNode;onContext?:()=>void;agent?:boolean;onAgent?:(enabled:boolean)=>void;extra?:ReactNode;
}) {
 const input=useRef<HTMLTextAreaElement>(null);const dispatching=useRef(false);const [error,setError]=useState('');
 useLayoutEffect(()=>{const el=input.current;if(el){el.style.height='0px';el.style.height=`${Math.min(120,Math.max(24,el.scrollHeight))}px`;}},[value]);
 const send=async()=>{if(dispatching.current||running||disabled||!value.trim())return;dispatching.current=true;setError('');try{await onSend();}catch(e){setError(String(e));}finally{dispatching.current=false;}};
 return <form className="prompt-bar" data-slot="prompt-bar" onSubmit={e=>{e.preventDefault();void send();}}>
  <div className="prompt-bar__input">
   <textarea ref={input} rows={1} aria-label={label} value={value} placeholder={placeholder} onChange={e=>onChange(e.target.value)} onKeyDown={e=>{
    if(e.nativeEvent.isComposing||e.keyCode===229)return;
    if(e.key==='Enter'&&!e.shiftKey){e.preventDefault();void send();return;}
    if(e.key==='Escape'&&running&&onStop){e.preventDefault();e.stopPropagation();void Promise.resolve(onStop()).catch(err=>setError(String(err)));}
   }}/>
  </div>
  <div className="prompt-bar__controls">{model&&<ModelPicker {...model} disabled={model.disabled||running} label="Chat model"/>}{context&&(onContext?<PrismButton type="button" onClick={onContext}>{context}</PrismButton>:<span className="prompt-bar__context">{context}</span>)}{extra}{onAgent&&<PrismButton type="button" aria-label={`Agent ${agent?'ON':'OFF'}`} title={`Agent ${agent?'ON':'OFF'}`} aria-pressed={agent} disabled={running} onClick={()=>onAgent(!agent)} icon={<ShieldCheck size={14} filled={agent}/>} />}<span className="prompt-bar__spacer"/>{running&&onStop?<PrismButton type="button" className="prompt-bar__send" aria-label="Cancel response" onClick={()=>{void Promise.resolve(onStop()).catch(e=>setError(String(e)));}} icon={<Square size={17} filled/>} />:<PrismButton type="submit" className="prompt-bar__send" aria-label="Send" disabled={running||disabled||!value.trim()} icon={<ArrowUp size={18} filled/>} />}</div>
  {error&&<p role="alert">{error}</p>}
 </form>;
}
