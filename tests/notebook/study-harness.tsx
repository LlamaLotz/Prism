import React, {useState} from 'react';
import {createRoot} from 'react-dom/client';
import {StudyWorkspace} from '../../src/components/study/StudyWorkspace';
import {AssistantWorkspace} from '../../src/components/study/AssistantWorkspace';
import {NavigationMenu} from '../../src/components/NavigationMenu';
import {DialogProvider} from '../../src/components/DialogProvider';
import {ModelServiceRecovery} from '../../src/components/ModelServiceRecovery';
import {sharedStudy} from '../../src/services/study';
import {ContextMenu} from '../../src/components/ContextMenu';
import {closeContextMenu,openContextMenuForEvent,resolveContextMenu,useContextMenuState} from '../../src/services/contextMenuBus';
import '../../src/index.css';
import { GlisseTheme } from '../../src/components/glisse';
import { ToastCenter } from '../../src/components/ui/ToastCenter';
const query=new URLSearchParams(location.search);
const themeMode=query.get('mode')||'dark';
const pureBlackVariant=query.get('darkVariant')==='pure-black'||query.get('variant')==='pure-black'||query.has('pure-black');
document.documentElement.className=`theme-${query.get('theme')||'industrial'} mode-${themeMode}${themeMode==='dark'&&pureBlackVariant?' dark-pure-black':''}`;
const glossActive=document.documentElement.classList.contains('theme-gloss');
const glossMode=document.documentElement.classList.contains('mode-light')?'light':'dark';
const calls:any[]=[],chats:any[]=query.has('reopen')?[{id:'chat-open',title:'Reopened chat',origin:'copilot',collectionId:null,messageCount:0,createdAt:1,updatedAt:1}]:[],messages:Record<string,any[]>={};if(query.has('reopen'))messages['chat-open']=[];if(query.has('longchat')){const longMessages=Array.from({length:26},(_,i)=>({id:`long-${i}`,role:i%2===0?'user':'assistant',content:i%2===0?`Question ${i+1}: ${'Explain the selected source in detail. '.repeat(3)}`:`Answer ${i+1}: ${'This grounded response references the selected sources with careful explanation. '.repeat(4)}`}));messages['chat-long']=longMessages;chats.push({id:'chat-long',title:'Long study conversation',origin:'copilot',collectionId:null,messageCount:longMessages.length,createdAt:1,updatedAt:1});}let pending:any[]=[],operations:any[]=JSON.parse(localStorage.getItem('fixture-operations')||'[]');
if(query.has('history'))operations=Array.from({length:12},(_,i)=>({id:`op${i}`,tool:'edit_note',notePath:`/vault/Note ${i}.md`,state:'applied',undoAvailable:true}));
if(query.has('manyoperations'))operations=Array.from({length:10},(_,i)=>({id:`op-${i}`,tool:'edit_note',notePath:'/vault/'+'long-folder/'.repeat(12)+'note.md',state:i===0?'recovery_required':'applied',undoAvailable:i!==0,error:i===0?'Index failed; recovery data retained':null}));
let conflictPending=query.has('conflict');let checks=0;
const sources=[{id:'s1',title:'திருக்குறள் · Virtue and learning',path:'Literature/திருக்குறள்.md',text:'Selected Tamil source. Learning is a lifelong practice.',hash:'h1',missing:false},{id:'s2',title:'Testing fundamentals and a deliberately long source title',path:'Computer Science/Testing.md',text:'Tests verify behavior.',hash:'h2',missing:false}];
let collections:any[]=query.has('empty')?[]:[{id:'c1',title:'Learning across disciplines',sourceIds:['s1','s2'],revision:1}];
if(query.has('websource')){sources.push({id:'web:9',title:'Saved web page',path:'https://example.com/page',hash:'hweb',text:'Captured web page text.',missing:false,kind:'web',url:'https://example.com/page'});collections[0]?.sourceIds.push('web:9');}
if(query.has('library'))collections.push(...Array.from({length:5},(_,i)=>({id:`book${i}`,title:i===2?'அறத்துப்பால் · A deliberately long notebook title for studying multilingual content':`Research notebook ${i+1}`,sourceIds:['s1'],revision:1})));
const bodies:any={flashcards:{cards:[{id:'f1',front:'What are the three main sections of the Thirukkural?',back:'Virtue, wealth, and love.',sourceIds:['s1']},{id:'f2',front:'அறத்துப்பால் (Virtue): What is the value of learning?',back:'Learning supports wisdom.',sourceIds:['s1']}]},quiz:{questions:[{id:'q1',question:'What does a good test verify?',options:['Behavior','Formatting alone','Nothing'],answer:0,explanation:'Behavior matters.',sourceIds:['s2']},{id:'q2',question:'Which section concerns virtue?',options:['அறத்துப்பால்','Other'],answer:0,explanation:'அறத்துப்பால் concerns virtue.',sourceIds:['s1']}]},slides:{slides:[{id:'sl1',title:'அறத்துப்பால் (Virtue): Introduction',bullets:['Section: பாயிரவியல் (Introduction)','Chapter 1: The Praise of God','Chapter 2: The Excellence of Rain'],notes:'Introduce the main themes.',sourceIds:['s1']},{id:'sl2',title:'Testing fundamentals',bullets:['Verify observable behavior','Keep tests understandable'],notes:'Connect with the source.',sourceIds:['s2']}]},table:{columns:['Topic','Description'],rows:[{cells:['Virtue','அறத்துப்பால்'],sourceIds:['s1']},{cells:['Testing','Behavior'],sourceIds:['s2']}]},mindmap:{nodes:[{id:'n1',parentId:null,label:'Learning',sourceIds:['s1']},{id:'n2',parentId:'n1',label:'Testing',sourceIds:['s2']}]},podcast:{transcript:'A source-grounded conversation about learning.'}};
if(query.has('podcastStudio'))bodies.podcast={transcript:'Host: Welcome to the learning show.\nGuest: Thanks for having me.\nHost: Let us explore how sources become understanding.'};
if(query.has('podcastEmpty'))bodies.podcast={transcript:''};
if(query.has('podcastLong'))bodies.podcast={transcript:Array.from({length:100},(_,i)=>`${i%2?'Guest':'Host'}: Turn ${i+1} of a long conversation about how sources become understanding.`).join('\n')};
let artifacts=query.has('empty')?[]:Object.keys(bodies).map((kind,i)=>({id:kind,collectionId:'c1',kind,title:{flashcards:'Thirukkural Structure and Testing Fundamentals',quiz:'Learning check',slides:'Introduction to the Thirukkural',table:'Learning comparison',mindmap:'Connected ideas',podcast:'A conversation about learning'}[kind],version:1,parentId:null,snapshotId:'snap',body:bodies[kind],created:1700000000+i}));
const cited:Record<string,string>={'01a2cf1c-cbdf-7c33-9e3d-a16221933855':'Coral reefs','01a2cf1c-cbdf-7c33-9e3d-a1f810a161ab':'Ocean heat waves'};
const citedTitles=['Coral reefs','Salt, fat, acid'];
const reviews:any[]=[],attempts:any[]=[];
const snapshot={id:'snap',sources,context:sources.map(s=>s.text).join('\n'),excerpts:true,created:1};
let modelRound=0;
const bigPreview=Array.from({length:30},(_,i)=>`- line ${i} removed from the note\n+ line ${i} added with new evidence`).join('\n');
if(query.has('bigchat')){const rows=Array.from({length:Number(query.get('bigchat'))},(_,i)=>({id:`big-${i}`,role:i%2===0?'user':'assistant',content:i%2===0?`Question ${i+1}: explain the **selected** source.`:`## Answer ${i+1}\n\nThis grounded answer has *emphasis*, \`code\` and a [link](https://example.com/${i}).\n\n- one point about the source\n- another point about the source\n\nA closing paragraph with enough words to wrap over more than one line in the panel.`}));messages['chat-big']=rows;chats.push({id:'chat-big',title:'Big conversation',origin:'copilot',collectionId:'c1',messageCount:rows.length,createdAt:1,updatedAt:1});}
if(query.has('richchat')){const rows=[{id:'rich-user',role:'user',content:'![mine](https://tracker.example/u?d=secret)'},{id:'rich-reply',role:'assistant',content:'Reefs need care\n\n![a reef](https://tracker.example/p.png?d=secret)\n\n[![badge](https://tracker.example/b.png)](https://example.com/badge)\n\n| Reef | Depth |\n| --- | --- |\n| North | 12 |\n\n~~old~~ and ~5 to ~10 degrees\n\n- [x] done\n- [ ] open\n\n```js\nconst reef = 1;\n```\n\n[web](https://example.com/w) [mail](mailto:a@example.com) [script](javascript:alert(1)) [file](file:///etc/passwd) [relative](notes/x) [app](irc://x)'}];messages['chat-rich']=rows;chats.push({id:'chat-rich',title:'Rich conversation',origin:'copilot',collectionId:'c1',messageCount:rows.length,createdAt:1,updatedAt:1});}
if(query.has('bigmaterials')){bodies.flashcards={cards:Array.from({length:500},(_,i)=>({id:`bf${i}`,front:`Front ${i+1}`,back:`Back ${i+1}`,sourceIds:['s1']}))};bodies.table={columns:['Name','Value'],rows:Array.from({length:2000},(_,i)=>({id:`br${i}`,cells:[`Row ${i+1}`,String(i+1)],sourceIds:['s1']}))};bodies.mindmap={nodes:[{id:'n0',parentId:null,label:'Root',sourceIds:['s1']},...Array.from({length:299},(_,i)=>({id:`n${i+1}`,parentId:i<12?'n0':`n${1+i%12}`,label:`Idea ${i+1}`,sourceIds:['s1']}))]};artifacts=artifacts.map(a=>({...a,body:bodies[a.kind]}));}
if(query.has('citations')){const [x,y]=Object.keys(cited);chats.push({id:'chat-cited',title:'Cited conversation',origin:'copilot',collectionId:'c1',messageCount:1});messages['chat-cited']=[{id:'cited-reply',role:'assistant',content:`Reefs bleach [[${x}, ${y}]]. Also [[Coral reefs.md]] and [[Salt, fat, acid]]. Old [[01a2cf1c-cbdf-7c33-9e3d-000000000000]].\n\n\`[[${x}]]\``,metadata:JSON.stringify({snapshotId:'snap'})}];}
Object.assign(window,{fixtureCalls:calls,fixtureMessages:messages});
Object.defineProperty(window,'__TAURI_EVENT_PLUGIN_INTERNALS__',{value:{unregisterListener:()=>{}}});
const eventCallbacks:Record<number,(event:any)=>void>={};const eventHandlers:Record<string,Set<number>>={};let callbackId=0;let researchSession:any=null;
// Research sessions by id. A test seeds saved ones and changes the running one.
const researchSessions:Record<string,any>={};const fixtureApprovals:any[]=[];let researchRuns=0;
const fixtureSeedResearch=(rows:any[])=>{for(const row of rows)researchSessions[row.sessionId]=structuredClone(row);};
const fixtureResearchPatch=(id:string,patch:any)=>{Object.assign(researchSessions[id],structuredClone(patch));};
const emitEvent=(event:string,payload:unknown)=>{for(const id of eventHandlers[event]??[])eventCallbacks[id]?.({event,id,payload});};
const podcastAudio:Record<string,number[]>={};
let pendingChat:(()=>void)|null=null;let heldChat=false;
const fixtureFinishChat=()=>{const finish=pendingChat;pendingChat=null;if(!finish)return false;finish();return true;};
let pendingPodcast:{jobId:string;requestId:string;artifactId:string;resolve:(value:unknown)=>void;reject:(reason:unknown)=>void}|null=null;
const donePodcastAudio=()=>[73,68,51,4,0,0,0,0,0,0,255,251,80,0,0,0,0,0,0,0];
const fixturePodcastProgress=(currentSegment:number,totalSegments:number,stage?:string,progress?:number,requestId?:string,jobId='podcast-job')=>{
 const lastPodcast=[...calls].reverse().find(call=>call.command==='study_generate_podcast_audio');
 const activeRequest=requestId??lastPodcast?.args?.request?.requestId??null;
 emitEvent('study-task-progress',{vaultPath:'/vault',requestId:activeRequest,jobId,progress:progress??currentSegment/totalSegments,stage:stage??`Synthesizing podcast segment ${currentSegment} of ${totalSegments}`,currentSegment,totalSegments});
};
const fixtureFinishPodcast=()=>{
 if(!pendingPodcast)return false;
 const pending=pendingPodcast;pendingPodcast=null;
 podcastAudio[pending.artifactId]=donePodcastAudio();
 pending.resolve({artifactId:pending.artifactId,audioPath:`/vault/.prism/study/media/${pending.artifactId}.mp3`,durationSec:312.4,sizeBytes:4997120});
 return true;
};
Object.assign(window,{fixtureEmit:emitEvent,fixtureEventCount:(event:string)=>eventHandlers[event]?.size??0,fixtureResearch:()=>researchSession,fixtureSeedResearch,fixtureResearchPatch,fixtureApprovals,fixturePodcastProgress,fixtureFinishPodcast,fixtureFinishChat});
Object.defineProperty(window,'__TAURI_INTERNALS__',{value:{transformCallback:(callback:(event:any)=>void)=>{const id=++callbackId;eventCallbacks[id]=callback;return id;},unregisterCallback:(id:number)=>{delete eventCallbacks[id];},invoke:async(command:string,args:any={})=>{
 calls.push({command,args});
 // A spec names the commands, or `study_request` actions, that fail.
 const failing=(window as any).fixtureFail?.[command==='study_request'?args.action:command];
 if(failing)throw new Error(failing);
 if(command==='plugin:event|listen'){const {event,handler}=args;(eventHandlers[event]??=new Set()).add(handler);return handler;}
 if(command==='plugin:event|unlisten'){const {event,eventId}=args;eventHandlers[event]?.delete(eventId);return;}
 if(command.startsWith('plugin:'))return 1;
 if(command==='research_start'){
  const run=++researchRuns;
  researchSession=researchSessions[`ses${run}`]={sessionId:`ses${run}`,jobId:`job${run}`,followUpOf:args.followUpOf??null,query:args.query,depth:args.depth,includeWeb:args.includeWeb,useSources:args.useSources,collectionId:args.collectionId??null,status:'running',phase:'planning',progress:0,candidates:[],addedKeys:[],error:null,created:1};
  return {jobId:researchSession.jobId,sessionId:researchSession.sessionId};
 }
 if(command==='research_get'){if(!researchSessions[args.sessionId])throw new Error('NOT_FOUND: No such research');return structuredClone(researchSessions[args.sessionId]);}
 if(command==='research_cancel'){for(const row of Object.values(researchSessions))if(row.jobId===args.jobId){row.status='cancelled';row.phase='cancelled';}return;}
 if(command==='research_list')return Object.values(researchSessions).sort((a,b)=>b.created-a.created).map(({sessionId,query,depth,status,created,stats,followUpOf})=>({sessionId,query,depth,status,created,stats,followUpOf}));
 if(command==='research_delete'){delete researchSessions[args.sessionId];return null;}
 if(command==='research_save_report')return {path:'Research/Coral reefs.md'};
 if(command==='research_add_sources'){
  const collection=collections.find(c=>c.id===args.collectionId);if(!collection)throw new Error('Notebook not found');
  const norm=(id:string)=>/^(note|web|doc):/.test(id)?id:`note:${id}`;
  collection.sourceIds=[...new Set([...collection.sourceIds,...args.keys.filter((key:string)=>!(window as any).fixtureShortfall?.unreadKeys?.includes(key)).map(norm)])];
  for(const key of args.keys)if(!sources.some(s=>s.id===key))sources.push({id:key,title:`Researched ${key.replace(/^web:/,'')}`,path:`web:${key.replace(/^web:/,'')}`,hash:`hash-${key}`,text:`Extracted web text for ${key}.`,missing:false,kind:'web',url:`https://example.com/${key.replace(/^web:/,'')}`});
  return {...structuredClone(collection),...(window as any).fixtureShortfall};
 }
 if(command==='research_create_notes'){
  const folder=`Researched Sources/${args.folder}`;
  const short=(window as any).fixtureShortfall;
  return {folder,paths:args.keys.filter((key:string)=>!short?.unreadKeys?.includes(key)).map((key:string)=>`${folder}/${String(key).replace(/[^a-z0-9]+/gi,'-')}.md`),...short};
 }
 if(command==='research_add_url'){const collection=collections.find(c=>c.id===args.collectionId);if(!collection)throw new Error('Notebook not found');const id=`web:${collection.sourceIds.length+1}`;collection.sourceIds.push(id);sources.push({id,title:args.url,path:args.url,hash:id,text:'Imported web page.',missing:false,kind:'web',url:args.url});return structuredClone(collection);}
 if(command==='research_preview')return {title:`Preview ${args.key}`,text:`Extracted text for ${args.key}.`,url:'https://example.com/preview',chars:32};
 if(command==='auth_capabilities')return {openrouterOauthAvailable:true,kiloOauthAvailable:true,openaiOauthAvailable:true,googleOauthAvailable:false,googleAiStudioUrl:'https://aistudio.google.com/apikey'};
 if(command==='auth_start_oauth'){const requested=args.request?.provider??'openrouter';const provider=requested==='kilocode'?'kilo':requested==='chatgpt'?'openai':requested;return {authMode:'oauth',provider,accountLabel:provider==='kilo'?'kilo-user':provider==='openai'?'chatgpt-user':provider==='google'?'user@example.com':'openrouter-user',credentialRef:`oauth:${provider}:fixture`,expiresAt:null};}
 if(command==='auth_disconnect')return {ok:true};
 if(command==='provider_test_connection')return query.has('testfail')?{ok:false,latencyMs:0,detectedModel:null,error:'AUTHENTICATION: invalid key'}:{ok:true,latencyMs:42,detectedModel:args.request?.model??'gemma-4-31b-it',error:null};
 if(command==='provider_list_models')return {models:[{id:'gemma-4-31b-it',label:'Gemma 4 31B',supportsVision:false,supportsTools:true},{id:'gemini-2.5-flash',label:'Gemini 2.5 Flash',supportsVision:true,supportsTools:true},{id:'gemini-2.5-pro',label:'Gemini 2.5 Pro',supportsVision:true,supportsTools:true}]};
 if(command==='detect_local_providers')return {providers:[{id:'ollama',baseUrl:'http://127.0.0.1:11434',models:['qwen3.5:4b'],available:true},{id:'lmstudio',baseUrl:'http://127.0.0.1:1234/v1',models:[],available:false}]};
 if(command==='local_llm_status'){const tiers=[{id:'qwen3.5-4b',label:'Qwen 3.5 4B',minRamGb:8,weightsSizeBytes:2740937888,mmprojSizeBytes:672423616,installed:false,mmprojInstalled:false,recommended:false},{id:'qwen3.5-9b',label:'Qwen 3.5 9B',minRamGb:16,weightsSizeBytes:5680522464,mmprojSizeBytes:918166080,installed:query.has('qwen-ready'),mmprojInstalled:false,recommended:true},{id:'qwen3.5-35b-a3b',label:'Qwen 3.5 35B-A3B',minRamGb:24,weightsSizeBytes:22016023168,mmprojSizeBytes:899283648,installed:false,mmprojInstalled:false,recommended:false}];return {modelId:'Qwen3.5-9B-Q4_K_M',installed:query.has('qwen-ready'),mmprojInstalled:false,runtimeInstalled:query.has('qwen-ready'),running:false,endpointUrl:null,downloading:false,progress:query.has('qwen-ready')?1:0,sizeBytes:query.has('qwen-ready')?5680522464:0,systemRamGb:16,recommendedTier:'qwen3.5-9b',selectedTier:'qwen3.5-9b',tiers,error:null};}
 if(command==='local_llm_download')return {jobId:'qwen-job'};
 if(command==='local_llm_cancel_download')return {ok:true};
 if(command==='local_llm_delete')return {ok:true};
 if(command==='local_llm_start')return {endpointUrl:'http://127.0.0.1:11434/v1',modelId:'Qwen3.5-9B-Q4_K_M'};
 if(command==='local_llm_stop')return {ok:true};
 if(command==='web_search_mcp_status')return {enabled:false,installed:false,running:false,nodeAvailable:true,browserPath:'/usr/bin/chromium',message:'Web search MCP is not installed.'};
 if(command==='web_search_mcp_install')return {ok:true,message:'Installed mrkrsl/web-search-mcp.'};
 if(command==='web_search_mcp_set_enabled')return {enabled:!!args.request?.enabled,running:!!args.request?.enabled};
 if(command==='get_embedding_model_status')return {state:'ready',model:'embeddinggemma-300m',dimensions:768,contextTokens:2048,indexedNotes:2,indexedBlocks:4,message:'Embedding model is ready.'};
 if(command==='rename_topic_tag')return {updatedNotes:2};
 if(command==='get_topic_groups')return [['research',[['s1','திருக்குறள் · Virtue and learning']]],['testing',[['s2','Testing fundamentals']]]];
 if(command==='search_knowledge'){const q=args.query??{};const tag=String(q.tag??'').replace(/^[@#]/,'').toLowerCase();const text=String(q.text??'').toLowerCase();const items=tag?[{noteId:'s2',blockId:null,path:'Computer Science/Testing.md',title:'Testing fundamentals',snippet:`@${tag}`,lexical:1,semantic:null,score:0.9}]:text?[{noteId:'s1',blockId:null,path:'Literature/திருக்குறள்.md',title:'திருக்குறள்',snippet:text,lexical:1,semantic:null,score:0.8}]:[];return {items,degraded:null,nextOffset:null};}
 if(command==='resolve_note_refs')return (args.targets as string[]).map(query=>{const title=citedTitles.find(t=>t===query.replace(/\.md$/i,''));return {query,exists:!!title,path:title?`/vault/${title}.md`:'',relativePath:title?`${title}.md`:'',title:title??''};});
 if(command==='agent_call_tool'&&args.request.tool==='read_block')return {tool:'read_block',requiresApproval:false,error:'Block not found'};
 if(command==='create_file'){const path=String(args.relativePath);if((window as any).existingNotes?.includes(path.toLowerCase()))throw new Error(`A note already exists at /vault/${path}`);return `/vault/${path}`;}
 if(command==='list_chat_sessions')return chats;
 if(command==='append_chat_message'){const row={id:`m${messages[args.sessionId].length}`,role:args.role,content:args.content,metadata:args.metadata};messages[args.sessionId].push(row);return row;}
 if(command==='rename_chat_session'){const c=chats.find(c=>c.id===args.id);c.title=args.title;return c;}
 if(command==='study_request'){
  const p=args.payload;
  switch(args.action){
   case 'collections':return structuredClone(collections);
   case 'notes':return {items:sources,nextOffset:null};
   case 'sources':return sources.filter(s=>collections.find(c=>c.id===p.collectionId)?.sourceIds.some((id:string)=>(/^(note|web|doc):/.test(id)?id:`note:${id}`)===(/^(note|web|doc):/.test(s.id)?s.id:`note:${s.id}`)));
   case 'saveCollection':{if(collections.some(c=>c.id!==p.id&&c.title.trim().toLowerCase()===p.title.trim().toLowerCase()))throw new Error('A notebook with this name already exists');const c={...p,sourceIds:Array.from(new Set(((p.sourceIds??[]) as string[]).map((id:string)=>/^(note|web|doc):/.test(id)?id:`note:${id}`))),id:p.id||crypto.randomUUID(),revision:(p.revision??0)+1};collections=collections.filter(row=>row.id!==c.id).concat(c);return c;}
   case 'setCollectionCover':{const c=collections.find(c=>c.id===p.id);Object.assign(c,{cover:p.cover,revision:c.revision+1});return structuredClone(c);}
   case 'deleteCollection':{collections=collections.filter(c=>c.id!==p.id);artifacts=artifacts.filter(a=>a.collectionId!==p.id);for(const c of chats)if(c.collectionId===p.id)c.collectionId=null;return true;}
   case 'artifacts':return structuredClone(artifacts.filter(a=>!p.collectionId||a.collectionId===p.collectionId));
   case 'artifact':return structuredClone({artifact:artifacts.find(a=>a.id===p.id),snapshot,reviews,attempts,sourcesChanged:false});
   case 'previewSource':{const key=String(p.id).replace(/^note:/,'');if(cited[key])return {id:`note:${key}`,title:cited[key],path:`${cited[key]}.md`,text:'',hash:'h',missing:false,kind:'note'};return sources.find(s=>s.id===p.id)??{id:p.id,title:'Unavailable note',path:'',text:'',hash:'',missing:true,kind:'note'};}
   case 'snapshot':return snapshot;
   case 'saveArtifact':{const bad=(p.body.questions??[]).findIndex((q:any)=>!(q.answer>=0&&q.answer<q.options.length));if(bad>=0)throw new Error(`Question ${bad+1}: choose the correct answer`);const a=artifacts.find(a=>a.id===p.id)!;Object.assign(a,{title:p.title,body:p.body,version:a.version+1});return a;}
   case 'review':{const again=p.rating==='again';const row={cardId:p.cardId,due:Date.now()/1000+(again?600:86400),intervalDays:again?0:1};const at=reviews.findIndex(r=>r.cardId===p.cardId);if(at<0)reviews.push(row);else reviews[at]=row;return true;}
   case 'quizAttempt':attempts.push({score:p.answers.filter((v:number)=>v===0).length,total:2,created:1});return true;
   case 'newChat':{const c={id:`chat${chats.length}`,title:'Study conversation',origin:'copilot',collectionId:p.collectionId,messageCount:0};chats.push(c);messages[c.id]=[];return c;}
   case 'setChatProvider':{if(typeof p.providerId!=='string')throw new Error('Missing providerId; select Default model or a saved provider.');if(query.has('modelError'))throw new Error('Unable to save model');chats.find(c=>c.id===p.id).providerId=p.providerId;return true;}
   case 'chat':{const c=chats.find(c=>c.id===p.id);const rows=(messages[p.id]??[]).filter(m=>!(query.has('holdChat')&&heldChat&&m.id==='user-hold'));return {session:c,collectionId:c.collectionId,managed:true,providerId:c.providerId,messages:structuredClone(rows)};}
   case 'isManaged':return true;
   case 'adoptChat':chats.find(c=>c.id===p.id).collectionId=p.collectionId;return true;
   case 'cancelChat':return true;
  }
 }
 if(command==='study_chat'){
  messages[args.sessionId]??=[];
  if(query.has('holdChat')){
   heldChat=true;
   messages[args.sessionId].push({id:'user-hold',role:'user',content:args.message});
   return await new Promise(resolve=>{pendingChat=()=>{messages[args.sessionId].push({id:'reply-hold',role:'assistant',content:'Streamed grounded answer.'});heldChat=false;resolve(true);};});
  }
  messages[args.sessionId].push({id:'user'+Date.now(),role:'user',content:args.message},{id:'reply'+Date.now(),role:'assistant',content:'A grounded answer from your selected sources.'});return true;
 }
 if(command==='study_generate'){await new Promise(r=>setTimeout(r,query.has('slowTools')?2500:350));if(query.has('failure'))throw new Error('Generation failed. Please retry.');const a={...artifacts.find(a=>a.kind===args.kind)!,id:crypto.randomUUID(),collectionId:args.collectionId,title:'New learning material'};artifacts.push(a);return a;}
 if(command==='study_export'){const format=String(args.format??'');if(!['csv','md','apkg','svg','pptx','mp3'].includes(format))throw new Error(`UNSUPPORTED_FORMAT: ${format}`);return true;}
 if(command==='study_save_as_note')return {relativePath:'Notebook/Learning/Saved Material.md'};
 if(command==='list_approvals')return structuredClone(fixtureApprovals);
 if(command==='plan_retrieval')return {query:args.request?.query??'fixture',blocks:[],contextText:'Source material',citations:[],contextCitations:[],degraded:null};
 if(command==='web_search')return [{title:'Example result',url:'https://example.com/result',snippet:'A result snippet.'}];
 if(command==='agent_list_tools')return [{name:'read_note',description:'Read a note',requiresApproval:false,category:'read'},{name:'edit_note',description:'Prepare an edit',requiresApproval:true,category:'write'},{name:'web_search',description:'Search the web',requiresApproval:false,category:'read'}];
 if(command==='agent_list_pending')return structuredClone(pending);
 if(command==='agent_list_operations')return structuredClone(operations);
 if(command==='agent_call_tool'){const {tool,input,webEnabled}=args.request;if(tool==='web_search'){if(webEnabled===false)return {tool,requiresApproval:false,approvalId:null,preview:null,result:null,error:'WEB_DISABLED: web access is disabled for this turn'};return {tool,requiresApproval:false,approvalId:null,preview:null,result:[{title:'Example result',url:'https://example.com/result',snippet:'A result snippet.'}],error:null};}if(tool==='read_note')return {tool,result:{text:'Retrieved source'},requiresApproval:false};pending=[{id:'p1',tool,input,preview:bigPreview,notePath:'/vault/Test.md'}];emitEvent('knowledge-event',{kind:'agent',action:'pending'});return {tool,approvalId:'p1',requiresApproval:true,preview:pending[0].preview};}
 if(command==='get_podcast_tts_status'){
  if(query.has('ttsError'))throw new Error('STORAGE_ERROR: Voice profiles could not be read');
  const missing=query.has('ttsMissing');
  return {state:missing?'missing':'ready',model:'chatterbox-nano-110m-onnx',voices:missing?[]:[{id:'narrator-us',name:'Alex',role:'host',sampleAvailable:true},{id:'guest-uk',name:'Maya',role:'guest',sampleAvailable:true},{id:'guest-soft',name:'Sam',role:'guest',sampleAvailable:true}],message:missing?'Chatterbox-Nano model is not installed yet.':'Podcast TTS is ready.'};
 }
 if(command==='study_podcast_audio'){const bytes=podcastAudio[args.id as string];if(!bytes)throw new Error('No saved audio');return new Uint8Array(bytes).buffer;}
 if(command==='study_preview_voice')return [82,73,70,70,36,0,0,0,87,65,86,69,102,109,116,32,16,0,0,0,1,0,1,0,64,31,0,0,128,62,0,0,2,0,16,0,100,97,116,97];
 if(command==='study_generate_podcast_audio'){
  const request=args.request as {vaultPath:string;artifactId:string;speakers:{speakerId:string;voiceId:string}[];requestId?:string};
  const artifact=artifacts.find(entry=>entry.id===request?.artifactId);
  if(!artifact)throw new Error('NOT_FOUND: Podcast artifact was not found');
  if(!Array.isArray(request.speakers)||!request.speakers.length)throw new Error('INVALID_INPUT: map at least one speaker');
  const jobId='podcast-job';const requestId=request.requestId??null;
  const emitProgress=(segment:number,total:number,progress:number)=>emitEvent('study-task-progress',{vaultPath:'/vault',requestId,jobId,progress,stage:`Synthesizing podcast segment ${segment} of ${total}`,currentSegment:segment,totalSegments:total});
  emitProgress(1,3,0.12);
  if(query.has('podcastManual')){
   return await new Promise((resolve,reject)=>{pendingPodcast={jobId,requestId:requestId??'',artifactId:request.artifactId,resolve,reject};});
  }
  await new Promise(resolve=>setTimeout(resolve,140));
  if(query.has('podcastFail'))throw new Error('GENERATION_FAILED: fixture synthesis failed');
  emitProgress(2,3,0.5);
  await new Promise(resolve=>setTimeout(resolve,140));
  emitProgress(3,3,0.86);
  await new Promise(resolve=>setTimeout(resolve,140));
  podcastAudio[request.artifactId]=donePodcastAudio();
  return {artifactId:request.artifactId,audioPath:`/vault/.prism/study/media/${request.artifactId}.mp3`,durationSec:312.4,sizeBytes:4997120};
 }
 if(command==='cancel_knowledge_job'){
  if(pendingPodcast&&args.id===pendingPodcast.jobId){const pending=pendingPodcast;pendingPodcast=null;pending.reject(new Error('Operation cancelled'));}
  return;
 }
 if(command==='agent_resolve_pending'){
  if(query.has('applyFailure'))throw new Error('PERSISTENCE: The change was written but could not be indexed');
  if(args.approved&&conflictPending){conflictPending=false;pending=[];emitEvent('knowledge-event',{kind:'agent',action:'pending'});throw new Error('CONFLICT: Source changed since review. Generate a fresh preview.');}
  pending=[];
  if(args.approved){operations=[{id:'op1',tool:'edit_note',notePath:'/vault/Test.md',state:'applied',undoAvailable:true,error:null}];localStorage.setItem('fixture-operations',JSON.stringify(operations));}
  emitEvent('knowledge-event',{kind:'agent',action:'pending'});
  return {approved:args.approved,id:args.id,result:args.approved?{operationId:'op1',undoAvailable:true,notePath:'/vault/Test.md',relativePath:'Test.md',preview:'Updated Test.md',indexed:true}:undefined};
 }
 if(command==='agent_undo_operation'){
  if(query.has('undoconflict'))throw new Error('CONFLICT: Source changed after the operation.');
  operations=[];localStorage.setItem('fixture-operations','[]');emitEvent('knowledge-event',{kind:'agent',action:'operations'});return {relativePath:'Test.md'};
 }
 if(command==='agent_recheck_operation'){
  operations=operations.map((op:any)=>op.id===args.operationId||op.id===args.id?{...op,state:'applied',undoAvailable:true,error:null}:op);
  localStorage.setItem('fixture-operations',JSON.stringify(operations));emitEvent('knowledge-event',{kind:'agent',action:'operations'});return;
 }
 if(command==='model_service_status'){checks++;return {state:checks>1?'ready':'unavailable',command:'ollama serve',message:checks>1?'Ready':'Start your installed service.'};}
 if(command==='execute_model'){if(query.has('service')&&checks<2)throw new Error('SERVICE_UNAVAILABLE: Provider connection failed');if(query.has('timeout'))throw new Error('TIMEOUT: The AI request timed out after 30 seconds');modelRound++;if(query.has('slow'))await new Promise(r=>setTimeout(r,1600));if(query.has('webTool'))return modelRound===1?'```json\n{"tool":"web_search","input":{"query":"rust async runtime"}}\n```':'[Example result](https://example.com/result)';return modelRound===1?'```json\n{"tool":"read_note","input":{"noteId":"s1"}}\n```':'Agent answer using selected sources.';}
 throw new Error(`Unhandled fixture ${command}: ${args.action}`);
}}});
// The app shell owns the context menu; only the assistant's is needed here.
if(query.has('citations'))window.addEventListener('contextmenu',event=>{const menu=resolveContextMenu('assistant',event,event.target as Element);if(menu&&typeof menu==='object'){event.preventDefault();openContextMenuForEvent(event,menu);}});
function MenuHost(){const menu=useContextMenuState();return menu?<ContextMenu x={menu.x} y={menu.y} items={menu.items} ariaLabel={menu.ariaLabel} onClose={closeContextMenu}/>:null;}
function Fixture(){const [view,setView]=useState('notebook');const [vault,setVault]=useState('/vault');const [chatModel,setChatModel]=useState(query.has('default-model')?'':'m1');const config={provider:query.has('default-model')?'google':'fixture',apiKey:'fixture-only-key',baseUrl:query.has('default-model')?'https://generativelanguage.googleapis.com/v1beta/openai/':'fixture',model:query.has('default-model')?'gemini-2.5-flash':'fixture'} as any;const modelPicker={value:chatModel,options:[{value:'',label:'Default model',description:'Google Gemini · gemini-2.5-flash'},{value:'m1',label:'Fixture model',description:'fixture · fast'},{value:'m2',label:'Other model',description:'fixture · precise',tag:'Chat'}],onChange:async(value:string)=>{if(query.has('modelError'))throw new Error('Unable to save model');setChatModel(value);calls.push({command:'set_model',args:{value}});}};return <DialogProvider><ModelServiceRecovery/><main style={{height:'100vh',display:'flex',flexDirection:'column',maxWidth:query.has('narrow')?700:undefined,background:'var(--color-base)'}}><nav style={{display:'flex',gap:12,padding:8}}><NavigationMenu label="More" activeLabel="Notebook" value="notebook" items={['Graph','Topics','Split View','Notebook'].map(label=>({label,value:label.toLowerCase()}))} onSelect={()=>{}}/><button onClick={()=>{sharedStudy.cancelAgents(vault);setVault('/other');}}>Switch vault</button><button onClick={()=>setView(view==='notebook'?'assistant':'notebook')}>{view==='notebook'?'Switch to assistant view':'Switch to notebook view'}</button></nav><div style={{flex:1,minHeight:0}}>{view==='notebook'?<StudyWorkspace key={vault} vaultPath={vault} config={config} modelPicker={modelPicker} onImport={()=>calls.push({command:'import'})} onOpenNote={()=>calls.push({command:'open_note'})} onOpenSettings={()=>{}} legacy={<p>Legacy Notebook</p>}/>:<AssistantWorkspace config={config} modelPicker={modelPicker} vaultPath={vault} onConsumed={()=>{}} onOpenSettings={()=>{}}/>}</div></main></DialogProvider>;}
createRoot(document.getElementById('root')!).render(<GlisseTheme active={glossActive} theme={glossMode}><Fixture/><MenuHost/><ToastCenter/></GlisseTheme>);
