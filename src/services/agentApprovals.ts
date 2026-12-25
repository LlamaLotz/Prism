import { knowledge } from './knowledge';
type Resolution=Awaited<ReturnType<typeof knowledge.agentApprove>>;
interface Waiter{resolve:(r:Resolution)=>void;reject:(e:unknown)=>void;id:string}
const waiting=new Map<string,Waiter>();
export function waitForAgentApproval(id:string,signal:AbortSignal):Promise<Resolution>{return new Promise((resolve,reject)=>{
 const cancel=()=>{waiting.delete(id);reject(new Error('Agent cancelled'));};
 if(signal.aborted){cancel();return;}
 signal.addEventListener('abort',cancel,{once:true});
 waiting.set(id,{resolve:r=>{signal.removeEventListener('abort',cancel);waiting.delete(id);resolve(r);},reject:e=>{signal.removeEventListener('abort',cancel);waiting.delete(id);reject(e);},id});
});}
export async function resolveAgentApproval(id:string,approved:boolean){
 try{
  const result=await knowledge.agentApprove(id,approved);
  waiting.get(id)?.resolve(result);
  return result;
 }catch(e){
  const message=String((e as Error)?.message ?? e);
  // A stale preview conflict leaves the agent turn waiting: Generate fresh
  // preview re-binds the waiter to the new approval id so the same turn resumes
  // instead of stranding forever.
  if(message.includes('CONFLICT:')) throw e;
  waiting.get(id)?.reject(e);
  throw e;
 }
}
/** Moves a waiting agent turn from a stale approval id to a fresh preview id. */
export function rebindAgentApproval(oldId:string,newId:string){
 if(!oldId||!newId||oldId===newId)return false;
 const waiter=waiting.get(oldId);
 if(!waiter)return false;
 waiting.delete(oldId);
 waiter.id=newId;
 waiting.set(newId,waiter);
 return true;
}
/** Returns true while an agent turn is waiting for this approval id (or a rebound id). */
export function hasWaitingAgentApproval():boolean{return waiting.size>0;}
