import {test,expect,type Page} from '@playwright/test';
import {mergeAgentContext} from '../../src/services/agentContext';

const STUDY_URL='/tests/notebook/study-harness.html';
const openNotebook=async(page:Page,query='')=>{
 await page.goto(`${STUDY_URL}${query?'?'+query:''}`);
 await page.getByRole('button',{name:'Open notebook',exact:true}).click();
};
const startPendingApproval=async(page:Page)=>{
 await openNotebook(page,'conflict');
 await page.getByLabel('Message',{exact:true}).fill('{"tool":"edit_note","input":{"noteId":"s1","operations":[]}}');
 await page.getByRole('button',{name:'Send',exact:true}).click();
 const toggle=page.getByRole('button',{name:/Agent history/});
 await expect(toggle).toHaveAttribute('aria-expanded','true');
 await expect(page.getByRole('button',{name:'Approve',exact:true})).toBeVisible();
};

test('context metadata prefers packed citations, deduplicates and retains degradation',()=>{
 const a={noteId:'n',blockId:'b',path:'/n.md',title:'N',anchor:null,headingPath:[]};
 const first=mergeAgentContext({citations:[],degraded:null},{citations:[{...a,noteId:'paged'}],contextCitations:[a],degraded:'lexical fallback'} as any);
 const next=mergeAgentContext(first,{citations:[a],contextCitations:[a,{...a,blockId:'c'}],degraded:null} as any);
 expect(next.citations.map(c=>c.blockId)).toEqual(['b','c']);expect(next.degraded).toBe('lexical fallback');
 expect(mergeAgentContext(first,{citations:[{...a,blockId:'d'}],degraded:null} as any).citations).toHaveLength(2);
});

test('stale approval requires a fresh preview and durable undo survives reload',async({page})=>{
 await startPendingApproval(page);
 await page.getByRole('button',{name:'Approve',exact:true}).click();
 await expect(page.getByRole('button',{name:'Generate fresh preview'})).toBeVisible();
 await expect(page.getByRole('button',{name:'Approve',exact:true})).not.toBeVisible();
 expect(await page.evaluate(()=>(window as any).fixtureCalls.filter((c:any)=>c.command==='agent_resolve_pending').length)).toBe(1);
 await page.getByRole('button',{name:'Generate fresh preview'}).click();
 await expect(page.getByRole('button',{name:'Approve',exact:true})).toBeVisible();
 await page.getByRole('button',{name:'Approve',exact:true}).click();
 await expect(page.getByRole('button',{name:'Undo operation'})).toBeVisible();
 // The approved operation journal survives a reload through localStorage.
 await page.reload();
 await page.getByRole('button',{name:'Open notebook',exact:true}).click();
 await page.getByRole('button',{name:'New chat'}).click();
 await page.getByRole('button',{name:/Agent history/}).click();
 await expect(page.getByRole('button',{name:'Undo operation'})).toBeVisible();
 await page.getByRole('button',{name:'Undo operation'}).click();
 await expect(page.getByText('Undid operation on Test.md.')).toBeVisible();
 await expect(page.getByRole('button',{name:'Undo operation'})).not.toBeVisible();
 await page.reload();
 await page.getByRole('button',{name:'Open notebook',exact:true}).click();
 await page.getByRole('button',{name:'New chat'}).click();
 await page.getByRole('button',{name:/Agent history/}).click();
 await expect(page.getByRole('button',{name:'Undo operation'})).not.toBeVisible();
});

test('undo conflicts leave the journal operation available',async({page})=>{
 await openNotebook(page,'undoconflict');
 await page.getByLabel('Message',{exact:true}).fill('{"tool":"edit_note","input":{"noteId":"s1","operations":[]}}');
 await page.getByRole('button',{name:'Send',exact:true}).click();
 const toggle=page.getByRole('button',{name:/Agent history/});
 await expect(toggle).toHaveAttribute('aria-expanded','true');
 await page.getByRole('button',{name:'Approve',exact:true}).click();
 await page.getByRole('button',{name:'Undo operation'}).click();
 await expect(page.getByText('Source changed after the operation.',{exact:false}).first()).toBeVisible();
 await expect(page.getByRole('button',{name:'Undo operation'})).toBeVisible();
});

test('multi-round tool results stay in the shared transcript across views',async({page})=>{
 await openNotebook(page);
 await page.getByLabel('Message',{exact:true}).fill('Read the selected source');
 await page.getByRole('button',{name:'Send',exact:true}).click();
 await expect(page.getByText('Agent answer using selected sources.',{exact:true})).toBeVisible();
 const calls=await page.evaluate(()=>(window as any).fixtureCalls);
 expect(calls.filter((c:any)=>c.command==='agent_call_tool'&&c.args.request.tool==='read_note')).toHaveLength(1);
 // Multi-round model requests keep the selected notebook source in context.
 expect(calls.find((c:any)=>c.command==='execute_model').args.request.messages[0].content).toContain('Selected Tamil source');
 await page.getByRole('button',{name:'Switch to assistant view'}).click();
 await expect(page.getByText('Agent answer using selected sources.',{exact:true})).toBeVisible();
});

test('long operation history stays bounded and exposes explicit recovery',async({page})=>{
 await page.setViewportSize({width:360,height:800});
 await openNotebook(page,'manyoperations');
 await page.getByRole('button',{name:'New chat'}).click();
 const toggle=page.getByRole('button',{name:/Agent history/});
 await expect(toggle).toBeVisible();
 await expect(toggle).toHaveAttribute('aria-expanded','false');
 await toggle.click();
 await expect(toggle).toHaveAttribute('aria-expanded','true');
 const history=page.getByLabel('Agent operation history');
 await expect(history.getByRole('button',{name:'Recheck recovery'})).toBeVisible();
 expect(await history.evaluate(el=>el.clientHeight<=180&&el.scrollHeight>el.clientHeight)).toBe(true);
 expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
 expect(await page.getByLabel('Message',{exact:true}).evaluate(el=>el.getBoundingClientRect().bottom<=innerHeight)).toBe(true);
 await history.getByRole('button',{name:'Recheck recovery'}).click();
 await expect(history.getByRole('button',{name:'Recheck recovery'})).not.toBeVisible();
 await expect(history.getByRole('button',{name:'Undo operation'})).toHaveCount(10);
});

test('agent history dropdown is collapsible and stays within half the chat view',async({page})=>{
 await page.setViewportSize({width:360,height:800});
 await openNotebook(page,'manyoperations');
 await page.getByRole('button',{name:'New chat'}).click();
 const toggle=page.getByRole('button',{name:/Agent history/});const drawer=page.locator('.agent-history');const chat=page.locator('.study-chat');
 await expect(toggle).toHaveAttribute('aria-expanded','false');
 await toggle.click();
 await expect(page.getByLabel('Agent operation history')).toBeVisible();
 await expect(toggle).toHaveAttribute('aria-expanded','true');
 const chatHeight=await chat.evaluate(el=>el.getBoundingClientRect().height);
 const drawerHeight=await drawer.evaluate(el=>el.getBoundingClientRect().height);
 expect(drawerHeight).toBeLessThanOrEqual(chatHeight*0.5+1);
 expect(await page.locator('.agent-history-body').evaluate(el=>el.scrollHeight>el.clientHeight)).toBe(true);
 await toggle.click();await expect(toggle).toHaveAttribute('aria-expanded','false');
 await expect(page.getByLabel('Agent operation history')).not.toBeVisible();
 await toggle.click();await expect(page.getByLabel('Agent operation history')).toBeVisible();
});
