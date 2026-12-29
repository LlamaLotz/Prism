import { moveWithPendingSaves } from './noteIO';
// The mounted editor flushes its draft and retargets delayed saves atomically with a move.
// `alreadyMoved` is true when the backend's logical relocation overlay already
// accepted the move (so the editor saves directly to newPath via the overlay).
type Relocate = (oldPath:string,newPath:string,move:()=>Promise<void>,alreadyMoved?:boolean)=>Promise<string|undefined>;
let editor:Relocate|undefined;
export function registerEditorRelocation(handler:Relocate){editor=handler;return()=>{if(editor===handler)editor=undefined;};}
export async function relocateNote(oldPath:string,newPath:string,move:()=>Promise<void>,alreadyMoved=false){const relocate=()=>moveWithPendingSaves(oldPath,newPath,move);if(editor)return editor(oldPath,newPath,relocate,alreadyMoved);await relocate();}
