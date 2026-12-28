import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { Check, ChevronDown, FolderOpen } from './icons';
import { tauriAPI } from '../types';

/** Uses vault-relative paths; the empty path always means the vault root. */
export function FolderPicker({folders=[],value,onChange,label='Vault folder',allowCreate=false}:{folders?:string[];value:string;onChange:(path:string)=>void;label?:string;allowCreate?:boolean}) {
  const [open,setOpen]=useState(false);
  const [query,setQuery]=useState('');
  const [remoteFolders,setRemoteFolders]=useState<string[]>([]);
  useEffect(()=>{
    // Large-vault callers cannot receive the full folder list; query folders
    // on demand (bounded) while the picker is open.
    if(!open||folders.length>0)return;
    let cancelled=false;
    const trimmed=query.trim();
    const timer=window.setTimeout(()=>{
      tauriAPI.listFolders({query:trimmed||undefined,limit:200})
        .then((page)=>{if(!cancelled)setRemoteFolders(page.items.map((item)=>item.path));})
        .catch(()=>{if(!cancelled)setRemoteFolders([]);});
    },trimmed?120:0);
    return ()=>{cancelled=true;window.clearTimeout(timer);};
  },[open,query,folders.length]);
  const paths=useMemo(()=>{
    const source=folders.length>0?folders:remoteFolders;
    return ['',...Array.from(new Set(source.filter(Boolean))).sort((a,b)=>a.localeCompare(b))];
  },[folders,remoteFolders]);
  const normalized=query.trim().toLowerCase();
  const matching=useMemo(
    () => (normalized === ''
      ? paths
      : paths.filter((path) => path.toLowerCase().includes(normalized))),
    [paths, normalized],
  );
  const hasFolderMatch=normalized!==''&&paths.some(path=>path!==''&&path.toLowerCase().includes(normalized));
  const unavailable=!paths.includes(value);
  const id=useId();
  const listboxId=`${id}-listbox`;
  const triggerId=`${id}-trigger`;
  const triggerRef=useRef<HTMLButtonElement>(null);
  const popoverRef=useRef<HTMLDivElement>(null);
  const inputRef=useRef<HTMLInputElement>(null);
  const [activeIndex,setActiveIndex]=useState(0);
  const optionRefs=useRef<Array<HTMLDivElement|null>>([]);
  const active=activeIndex>=0&&activeIndex<matching.length?activeIndex:Math.max(0,matching.indexOf(value));
  const optionId=(index:number)=>`${id}-option-${index}`;
  const [pos,setPos]=useState({left:0,top:0,width:240});

  const close=(restoreFocus=true)=>{
    setOpen(false);
    setQuery('');
    if(restoreFocus)requestAnimationFrame(()=>triggerRef.current?.focus());
  };
  const openPopover=()=>{
    setQuery('');
    setActiveIndex(Math.max(0,paths.indexOf(value)));
    setOpen(true);
  };

  useLayoutEffect(()=>{
    if(!open)return;
    const popover=popoverRef.current;
    try{
      if(popover&&typeof popover.showPopover==='function'&&!popover.matches(':popover-open'))popover.showPopover();
    }catch{/* Popover API unavailable: keep inline fixed fallback. */}
    const place=()=>{
      const rect=triggerRef.current?.getBoundingClientRect();
      if(!rect)return;
      const width=Math.max(rect.width,220);
      const left=Math.max(8,Math.min(rect.left,window.innerWidth-width-8));
      const popoverHeight=popoverRef.current?.offsetHeight??260;
      let top=rect.bottom+4;
      if(top+popoverHeight>window.innerHeight-8)top=Math.max(8,rect.top-popoverHeight-4);
      setPos({left,top,width});
    };
    place();
    const observer=popover?new ResizeObserver(place):null;
    if(popover&&observer)observer.observe(popover);
    window.addEventListener('resize',place);
    window.addEventListener('scroll',place,true);
    return ()=>{
      observer?.disconnect();
      try{if(popover?.matches(':popover-open'))popover.hidePopover();}catch{/* already closed */}
      window.removeEventListener('resize',place);
      window.removeEventListener('scroll',place,true);
    };
  },[open,matching.length]);

  useEffect(()=>{
    if(!open)return;
    const frame=requestAnimationFrame(()=>{inputRef.current?.focus();inputRef.current?.select();});
    const outside=(event:PointerEvent)=>{
      const target=event.target as Node|null;
      if(popoverRef.current?.contains(target)||triggerRef.current?.contains(target))return;
      close(false);
    };
    document.addEventListener('pointerdown',outside,true);
    return ()=>{
      cancelAnimationFrame(frame);
      document.removeEventListener('pointerdown',outside,true);
    };
  },[open]);

  useEffect(()=>{
    if(!open||active<0)return;
    optionRefs.current[active]?.scrollIntoView({block:'nearest'});
  },[open,active,matching.length]);

  const choose=(path:string,index:number)=>{
    setActiveIndex(index);
    onChange(path);
    close(true);
  };
  const move=(delta:number)=>{
    if(!matching.length)return;
    const base=active>=0?active:Math.max(0,matching.indexOf(value));
    setActiveIndex((base+delta+matching.length)%matching.length);
  };
  const onInputKeyDown=(event:KeyboardEvent<HTMLInputElement>)=>{
    if(event.key==='Escape'){
      event.preventDefault();
      event.stopPropagation();
      close(true);
      return;
    }
    if(event.key==='ArrowDown'||event.key==='ArrowUp'){
      event.preventDefault();
      move(event.key==='ArrowDown'?1:-1);
      return;
    }
    if(event.key==='Home'||event.key==='End'){
      if(!matching.length)return;
      event.preventDefault();
      setActiveIndex(event.key==='Home'?0:matching.length-1);
      return;
    }
    if(event.key==='Enter'){
      const path=matching[active];
      if(path===undefined)return;
      event.preventDefault();
      choose(path,active);
      return;
    }
    if(event.key==='Tab'){
      event.preventDefault();
      close(true);
    }
  };
  const onTriggerKeyDown=(event:KeyboardEvent<HTMLButtonElement>)=>{
    if(event.key==='ArrowDown'||event.key==='ArrowUp'||event.key==='Enter'||event.key===' '){
      event.preventDefault();
      if(!open)openPopover();
    }
  };

  return <div className="runtime-settings folder-picker" data-open={open||undefined}>
    <label className="folder-picker-label" htmlFor={triggerId}>{label}</label>
    <button ref={triggerRef} id={triggerId} type="button" role="combobox" aria-label={label} aria-expanded={open} aria-haspopup="listbox" aria-controls={open?listboxId:undefined} className="folder-picker-trigger" onClick={()=>{if(open)close(false);else openPopover();}} onKeyDown={onTriggerKeyDown}>
      <FolderOpen className="folder-picker-trigger-icon" size={15} aria-hidden="true" />
      <span className="folder-picker-trigger-value">{value||'Vault root'}</span>
      <ChevronDown className="folder-picker-trigger-chevron" size={15} aria-hidden="true" filled={open} />
    </button>
    {open&&(
      <div ref={popoverRef} className="folder-picker-popover" popover="manual" style={{position:'fixed',left:pos.left,top:pos.top,width:pos.width,zIndex:600}}>
        <div className="folder-picker-search">
          <label className="sr-only" htmlFor={`${id}-search`}>Search {label.toLowerCase()}</label>
          <input ref={inputRef} id={`${id}-search`} type="text" role="combobox" aria-label={`Search ${label.toLowerCase()}`} aria-expanded="true" aria-controls={listboxId} aria-autocomplete="list" aria-activedescendant={matching[active]===undefined?undefined:optionId(active)} placeholder="Search folders…" value={query} onChange={event=>{setQuery(event.target.value);setActiveIndex(0);}} onKeyDown={onInputKeyDown}/>
        </div>
        <div id={listboxId} className="folder-picker-listbox" role="listbox" aria-label={label}>
          {unavailable&&<div className="folder-picker-option folder-picker-option-unavailable" role="option" aria-selected={true} aria-disabled="true">{value||'Vault root'} {allowCreate?'(will be created)':'(unavailable)'}</div>}
          {matching.map((path,index)=>{
            const selected=path===value;
            return <div key={path?`folder:${path}`:'vault-root'} ref={element=>{optionRefs.current[index]=element;}} className="folder-picker-option" role="option" aria-selected={selected} data-active={index===active} data-path={path} id={optionId(index)} onClick={()=>choose(path,index)} onMouseDown={event=>event.preventDefault()}>
              <span className="folder-picker-option-name">{path||'Vault root'}</span>
              {selected&&<Check className="folder-picker-check" size={14} aria-hidden="true" filled/>}
            </div>;
          })}
          {normalized!==''&&!hasFolderMatch&&<p className="folder-picker-empty">No folders match.</p>}
        </div>
      </div>
    )}
  </div>;
}
export function MoveNoteDialog({folders,initial,onMove,onClose}:{folders:string[];initial:string;onMove:(path:string)=>Promise<void>;onClose:()=>void}) {
  const ref=useRef<HTMLDialogElement>(null);const [path,setPath]=useState(initial);const [busy,setBusy]=useState(false);const [error,setError]=useState('');
  useEffect(()=>{const previous=document.activeElement as HTMLElement;ref.current?.showModal();return()=>{ref.current?.close();previous?.focus();};},[]);
  return <dialog ref={ref} className="runtime-dialog runtime-surface" onCancel={e=>{e.preventDefault();if(!busy)onClose();}} aria-label="Move note to folder" aria-busy={busy}><h2>Move note to folder</h2><FolderPicker folders={folders} value={path} onChange={setPath}/>{error&&<p className="runtime-error" role="alert">{error}</p>}<div className="runtime-actions"><button type="button" className="runtime-button" disabled={busy} onClick={onClose}>Cancel</button><button type="button" className="runtime-button runtime-primary" disabled={busy||path===initial||(folders.length>0&&!!path&&!folders.includes(path))} onClick={async()=>{setBusy(true);try{await onMove(path);onClose();}catch(e){setError(String(e));}finally{setBusy(false);}}}>Move note</button></div></dialog>;
}
