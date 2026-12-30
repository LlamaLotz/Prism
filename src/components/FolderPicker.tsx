import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { Check, ChevronDown, FolderOpen } from './icons';

/** Uses vault-relative paths; the empty path always means the vault root. */
const FOLDER_PICKER_ROW_HEIGHT = 32;
const FOLDER_PICKER_OVERSCAN = 6;

export function FolderPicker({folders=[],value,onChange,label='Vault folder',allowCreate=false}:{folders?:string[];value:string;onChange:(path:string)=>void;label?:string;allowCreate?:boolean}) {
  const [open,setOpen]=useState(false);
  const [query,setQuery]=useState('');
  const paths=useMemo(()=>['',...Array.from(new Set(folders.filter(Boolean))).sort((a,b)=>a.localeCompare(b))],[folders]);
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
  const listboxRef=useRef<HTMLDivElement>(null);
  const inputRef=useRef<HTMLInputElement>(null);
  const [activeIndex,setActiveIndex]=useState(0);
  const active=activeIndex>=0&&activeIndex<matching.length?activeIndex:Math.max(0,matching.indexOf(value));
  const optionId=(index:number)=>`${id}-option-${index}`;
  const [pos,setPos]=useState({left:0,top:0,width:240});
  const [viewport,setViewport]=useState({scrollTop:0,height:220});

  const syncViewport=()=>{
    const box=listboxRef.current;
    if(!box)return;
    setViewport(previous=>{
      const next={scrollTop:box.scrollTop,height:box.clientHeight||previous.height||220};
      return previous.scrollTop===next.scrollTop&&previous.height===next.height?previous:next;
    });
  };

  const close=(restoreFocus=true)=>{
    setOpen(false);
    setQuery('');
    if(restoreFocus)requestAnimationFrame(()=>triggerRef.current?.focus());
  };
  const openPopover=()=>{
    setQuery('');
    setActiveIndex(Math.max(0,paths.indexOf(value)));
    setViewport({scrollTop:0,height:220});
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

  useLayoutEffect(()=>{
    if(!open)return;
    const box=listboxRef.current;
    if(!box)return;
    syncViewport();
    const observer=typeof ResizeObserver!=='undefined'?new ResizeObserver(syncViewport):null;
    observer?.observe(box);
    return()=>observer?.disconnect();
  },[open]);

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

  // Keep the virtualized window centered on the active row; only visible rows
  // are rendered, so large folder sets stay fast while keyboard navigation
  // still exposes aria-activedescendant and the exact active option.
  useEffect(()=>{
    if(!open)return;
    const box=listboxRef.current;
    if(!box)return;
    if(active<0||active>=matching.length){
      if(viewport.scrollTop!==0){box.scrollTop=0;syncViewport();}
      return;
    }
    const unavailableHeight=unavailable?FOLDER_PICKER_ROW_HEIGHT:0;
    const rowTop=unavailableHeight+active*FOLDER_PICKER_ROW_HEIGHT;
    const rowBottom=rowTop+FOLDER_PICKER_ROW_HEIGHT;
    const height=box.clientHeight||viewport.height||220;
    let nextTop=box.scrollTop;
    if(rowTop<nextTop)nextTop=rowTop;
    else if(rowBottom>nextTop+height)nextTop=rowBottom-height;
    if(nextTop!==box.scrollTop){
      box.scrollTop=Math.max(0,nextTop);
      syncViewport();
    }else if(viewport.scrollTop!==box.scrollTop){
      syncViewport();
    }
  },[open,active,matching.length,unavailable,viewport.height]);

  // Query changes reset the virtual list to the top.
  useEffect(()=>{
    if(!open)return;
    const box=listboxRef.current;
    if(box&&box.scrollTop!==0){
      box.scrollTop=0;
      syncViewport();
    }
  },[query,open]);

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

  const totalHeight=matching.length*FOLDER_PICKER_ROW_HEIGHT;
  const startIndex=Math.max(0,Math.floor(viewport.scrollTop/FOLDER_PICKER_ROW_HEIGHT)-FOLDER_PICKER_OVERSCAN);
  const endIndex=Math.min(
    matching.length,
    Math.ceil((viewport.scrollTop+Math.max(1,viewport.height))/FOLDER_PICKER_ROW_HEIGHT)+FOLDER_PICKER_OVERSCAN,
  );
  const visibleOptions=matching.slice(startIndex,endIndex);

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
        <div ref={listboxRef} id={listboxId} className="folder-picker-listbox" role="listbox" aria-label={label} onScroll={syncViewport}>
          {unavailable&&<div className="folder-picker-option folder-picker-option-unavailable" role="option" aria-selected={true} aria-disabled="true" style={{height:FOLDER_PICKER_ROW_HEIGHT,minHeight:FOLDER_PICKER_ROW_HEIGHT}}>{value||'Vault root'} {allowCreate?'(will be created)':'(unavailable)'}</div>}
          <div role="presentation" data-folder-picker-virtual="" style={{position:'relative',height:totalHeight}}>
            {visibleOptions.map((path,offset)=>{
              const index=startIndex+offset;
              const selected=path===value;
              return <div key={path?`folder:${path}`:'vault-root'} className="folder-picker-option" role="option" aria-selected={selected} aria-posinset={index+1} aria-setsize={matching.length} data-active={index===active} data-path={path} id={optionId(index)} style={{position:'absolute',top:index*FOLDER_PICKER_ROW_HEIGHT,left:0,right:0,height:FOLDER_PICKER_ROW_HEIGHT,minHeight:FOLDER_PICKER_ROW_HEIGHT}} onClick={()=>choose(path,index)} onMouseDown={event=>event.preventDefault()}>
                <span className="folder-picker-option-name">{path||'Vault root'}</span>
                {selected&&<Check className="folder-picker-check" size={14} aria-hidden="true" filled/>}
              </div>;
            })}
          </div>
          {normalized!==''&&!hasFolderMatch&&<p className="folder-picker-empty">No folders match.</p>}
        </div>
      </div>
    )}
  </div>;
}
export function MoveNoteDialog({folders,initial,onMove,onClose}:{folders:string[];initial:string;onMove:(path:string)=>Promise<void>;onClose:()=>void}) {
  const ref=useRef<HTMLDialogElement>(null);const [path,setPath]=useState(initial);const [busy,setBusy]=useState(false);const [error,setError]=useState('');
  useEffect(()=>{const previous=document.activeElement as HTMLElement;ref.current?.showModal();return()=>{ref.current?.close();previous?.focus();};},[]);
  return <dialog ref={ref} className="runtime-dialog runtime-surface" onCancel={e=>{e.preventDefault();if(!busy)onClose();}} aria-label="Move note to folder" aria-busy={busy}><h2>Move note to folder</h2><FolderPicker folders={folders} value={path} onChange={setPath}/>{error&&<p className="runtime-error" role="alert">{error}</p>}<div className="runtime-actions"><button type="button" className="runtime-button" disabled={busy} onClick={onClose}>Cancel</button><button type="button" className="runtime-button runtime-primary" disabled={busy||path===initial||!!path&&!folders.includes(path)} onClick={async()=>{setBusy(true);try{await onMove(path);onClose();}catch(e){setError(String(e));}finally{setBusy(false);}}}>Move note</button></div></dialog>;
}
