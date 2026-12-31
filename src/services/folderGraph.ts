import type { GraphNode, GraphLink, GraphPayload } from '../types';
export function noteGraph(payload:GraphPayload,root=''):{nodes:GraphNode[];links:GraphLink[]} {
 const normalizeSlashes=(path:string)=>path.replaceAll('\\','/');
 const relative=(path:string)=>{const normalized=normalizeSlashes(path);const prefix=normalizeSlashes(root).replace(/\/$/,'')+'/';return root&&normalized.toLowerCase().startsWith(prefix.toLowerCase())?normalized.slice(prefix.length):normalized;};
 const stripMd=(value:string)=>value.replace(/\.md$/i,'');
 const folderOf=(id:string)=>{const normalized=normalizeSlashes(id);const slash=normalized.lastIndexOf('/');return slash>=0?normalized.slice(0,slash).toLowerCase():'';};
 payload={nodes:payload.nodes.map(n=>({...n,id:relative(n.id)})),links:payload.links.map(e=>({source:relative(e.source),target:relative(e.target)}))};
 const nodes=payload.nodes.map(n=>({...n,linksCount:0}));
 // Index every note by its path both with and without `.md` (lowercase), plus
 // title and filename-basename maps for canonical link resolution.
 const paths=new Map<string,GraphNode>();
 for(const n of nodes){
  const full=n.id.toLowerCase();
  paths.set(full,n);
  paths.set(stripMd(full),n);
 }
 const titles=new Map<string,GraphNode[]>();
 const addTitle=(key:string,node:GraphNode)=>{if(!key)return;const list=titles.get(key);if(list){if(!list.includes(node))list.push(node);}else titles.set(key,[node]);};
 for(const n of nodes){
  const titleKey=stripMd(String(n.title??'').toLowerCase());
  addTitle(titleKey,n);
  const base=stripMd(normalizeSlashes(n.id).split('/').pop()?.toLowerCase()??'');
  if(base&&base!==titleKey)addTitle(base,n);
 }
 // Deterministic ordering for duplicate titles (path lexicographic).
 for(const list of titles.values())list.sort((a,b)=>a.id.localeCompare(b.id));
 const resolve=(id:string,contextNode?:GraphNode):GraphNode|undefined=>{
  const raw=normalizeSlashes(String(id??'').trim().toLowerCase());
  if(!raw)return undefined;
  const clean=stripMd(raw);
  const exact=paths.get(raw)??paths.get(clean);
  if(exact)return exact;
  const candidates=titles.get(raw)??titles.get(clean);
  if(!candidates||candidates.length===0)return undefined;
  if(candidates.length===1)return candidates[0];
  if(contextNode){
   const contextFolder=folderOf(contextNode.id);
   const sibling=candidates.find((candidate)=>folderOf(candidate.id)===contextFolder);
   if(sibling)return sibling;
  }
  return candidates[0];
 };
 const links:GraphLink[]=[];const seen=new Set<string>();
 for(const edge of payload.links){
  const source=resolve(edge.source);
  if(!source)continue;
  let target=resolve(edge.target,source);
  if(!target){
   const targetId=normalizeSlashes(String(edge.target??''));
   target={id:targetId,title:targetId,exists:false,linksCount:0};
   nodes.push(target);
   paths.set(target.id.toLowerCase(),target);
   paths.set(stripMd(target.id.toLowerCase()),target);
  }
  if(source===target||source.id===target.id)continue;
  const key=[source.id,target.id].sort().join('\0');
  if(seen.has(key))continue;
  seen.add(key);
  source.linksCount++;
  target.linksCount++;
  links.push({source:source.id,target:target.id});
 }
 return {nodes,links};
}
export const folderId=(path:string)=>`folder:${path}`;
/** `keep` leaves folders out; what they held hangs from the nearest kept one. */
export function withFolders(graph:{nodes:GraphNode[];links:GraphLink[]},folders:string[],keep?:(path:string)=>boolean) {
 // Real folders only: the vault root is the canvas, not a folder node, so
 // top-level folders and root-level notes simply have no containing edge.
 const paths=new Set<string>();const add=(path:string)=>{const parts=path.split('/').filter(Boolean);while(parts.length){paths.add(parts.join('/'));parts.pop();}};
 folders.forEach(add);graph.nodes.filter(n=>n.exists).forEach(n=>add(n.id.split('/').slice(0,-1).join('/')));
 const nodes:GraphNode[]=graph.nodes.map(n=>({...n}));const links:GraphLink[]=graph.links.map(e=>({...e,source:typeof e.source==='object'?(e.source as GraphNode).id:e.source,target:typeof e.target==='object'?(e.target as GraphNode).id:e.target}));
 const normalizeParent=(path:string)=>path.split('/').slice(0,-1).join('/');
 if(keep)for(const path of [...paths])if(!keep(path))paths.delete(path);
 const keptParent=(path:string)=>{let parent=normalizeParent(path);while(parent&&!paths.has(parent))parent=normalizeParent(parent);return parent;};
 const existingFolderIds=new Set(nodes.filter(n=>n.kind==='folder').map(n=>n.id));
 const seenLinks=new Set<string>(links.map(e=>`${String(e.source)}\0${String(e.target)}\0${e.kind??''}`));
 const addLink=(source:string,target:string,kind?:GraphLink['kind'])=>{const key=`${source}\0${target}\0${kind??''}`;if(seenLinks.has(key))return;seenLinks.add(key);links.push(kind?{source,target,kind}:{source,target});};
 for(const path of paths){const parent=keptParent(path);const id=folderId(path);if(!existingFolderIds.has(id)){nodes.push({id,title:`📁 ${path}`,exists:true,linksCount:0,kind:'folder',folderPath:path});existingFolderIds.add(id);}if(parent)addLink(folderId(parent),id,'contains');}
 for(const node of graph.nodes){const parent=keptParent(node.id);if(node.exists&&parent)addLink(folderId(parent),node.id,'contains');}
 return {nodes,links};
}
