import {test,expect} from '@playwright/test';
import { DEFAULT_SETTINGS } from '../../src/defaultSettings';
import {
  DEFAULT_GEMINI_MODEL,
  migrateLegacyGoogleModel,
  migrateSimilarityThreshold,
} from '../../src/services/settingsMigration';

test.beforeEach(async ({page})=>{
 page.on('pageerror',error=>{throw error;});
});

test('retired Google and Anthropic models migrate in global settings and saved profiles',()=>{
 const settings=JSON.parse(JSON.stringify(DEFAULT_SETTINGS)) as typeof DEFAULT_SETTINGS;
 const googleConfig={provider:'google',apiKey:'',baseUrl:'https://generativelanguage.googleapis.com/v1beta/openai/',model:'gemini-3.8-flash',temperature:0.7,injectUserProfile:false,userProfile:''};
 settings.omniRoute={...googleConfig};
 settings.models={...settings.models!,providers:[
  {id:'google-profile',name:'google: gemini-3.8-flash',capabilities:['generation'],config:{...googleConfig}},
  {id:'local-gemma',name:'local gemma',capabilities:['generation'],config:{...googleConfig,baseUrl:'http://localhost:1234/v1'}},
  {id:'curated-gemma',name:'google: gemma-4-31b-it',capabilities:['generation'],config:{...googleConfig,model:'gemma-4-31b-it'}},
  {id:'claude-profile',name:'Anthropic: claude-3-5-sonnet-20241022',capabilities:['generation'],config:{provider:'anthropic',apiKey:'',baseUrl:'https://api.anthropic.com/v1',model:'claude-3-5-sonnet-20241022',temperature:0.7,injectUserProfile:false,userProfile:''}},
 ]};
 const migratedResult=migrateLegacyGoogleModel(settings);
 expect(migratedResult.changed).toBe(true);
 expect(DEFAULT_GEMINI_MODEL).toBe('gemini-2.5-flash');
 expect(migratedResult.settings.omniRoute.model).toBe(DEFAULT_GEMINI_MODEL);
 expect(migratedResult.settings.models!.providers![0].config.model).toBe(DEFAULT_GEMINI_MODEL);
 expect(migratedResult.settings.models!.providers![0].name).toBe(`google: ${DEFAULT_GEMINI_MODEL}`);
 expect(migratedResult.settings.models!.providers![1].config.model).toBe('gemini-3.8-flash');
 expect(migratedResult.settings.models!.providers![2].config.model).toBe('gemma-4-31b-it');
 expect(migratedResult.settings.models!.providers![2].name).toBe('google: gemma-4-31b-it');
 expect(migratedResult.settings.models!.providers![3].config.model).toBe('claude-sonnet-4-5');
 expect(migratedResult.settings.models!.providers![3].name).toBe('Anthropic: claude-sonnet-4-5');
 const again=migrateLegacyGoogleModel(migratedResult.settings);
 expect(again.changed).toBe(false);
 expect(again.settings).toBe(migratedResult.settings);
});

test('settings default similarity is 0.48 with one-way legacy 0.7 migration and 3D brain fields', () => {
  expect(DEFAULT_SETTINGS.linking.similarityThreshold).toBe(0.48);
  expect(DEFAULT_SETTINGS.omniRoute.authMode).toBe('api_key');
  expect(DEFAULT_SETTINGS.appearance.graph3dStyle).toBe('regular');
  expect(DEFAULT_SETTINGS.appearance.brainDisplay).toBe('living');

  const legacy = {
    ...DEFAULT_SETTINGS,
    linking: { ...DEFAULT_SETTINGS.linking, similarityThreshold: 0.7 },
  };
  const migrated = migrateSimilarityThreshold(legacy);
  expect(migrated.changed).toBe(true);
  expect(migrated.settings.linking.similarityThreshold).toBe(0.48);
  expect(migrateSimilarityThreshold(migrated.settings).changed).toBe(false);

  const custom = {
    ...DEFAULT_SETTINGS,
    linking: { ...DEFAULT_SETTINGS.linking, similarityThreshold: 0.6 },
  };
  const untouched = migrateSimilarityThreshold(custom);
  expect(untouched.changed).toBe(false);
  expect(untouched.settings).toBe(custom);
});

test('cloud approval is explicit, scoped, and does not auto-focus Deny',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html');
 const dialog=page.getByRole('dialog',{name:'Allow this request?'});
 await expect(dialog).toBeVisible();
 await expect(dialog).toContainText('https://fixture.example');
 await expect(dialog).toContainText('Your notebook sends a request to an AI service.');
 await expect(dialog).toContainText('can include text from your notes and sources (2 messages, 120 bytes)');
 await expect(dialog).toContainText('until you close Prism');
 await expect(page.getByRole('button',{name:'Deny',exact:true})).not.toBeFocused();
 await expect(page.getByRole('button',{name:'Allow for this session',exact:true})).toBeVisible();
 await page.getByRole('button',{name:'Deny',exact:true}).click();
 await expect(dialog).not.toBeVisible();
 const calls=await page.evaluate(()=>(window as any).fixtureCalls);
 expect(calls).toContainEqual({command:'resolve_approval',args:{id:'approval-1',approved:false}});
});

test('the permission to save sources says what is opened and what is sent',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html?saving');
 const dialog=page.getByRole('dialog',{name:'Allow this request?'});
 await expect(dialog).toContainText('opens the pages of the sources you are saving');
 await expect(dialog).toContainText('The web pages of the sources you are saving');
 await expect(dialog).toContainText('Only the page addresses (101 bytes). None of your notes are sent.');
 await expect(dialog).not.toContainText('request content');
 for(const name of ['Deny','Allow this request','Allow for this session']) await expect(dialog.getByRole('button',{name,exact:true})).toBeVisible();
});

test('Allow for this session approves matching subsequent requests without prompting',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html?multiple&collapsed');
 await expect(page.getByRole('dialog',{name:'Allow this request?'})).toBeVisible();
 await page.getByRole('button',{name:'Allow for this session',exact:true}).click();
 await expect.poll(()=>page.evaluate(()=>(window as any).fixtureCalls.filter((c:any)=>c.command==='resolve_approval'&&c.args.approved).map((c:any)=>c.args.id)),{timeout:6000}).toEqual(['approval-1','approval-2']);
 await expect(page.getByRole('dialog')).toHaveCount(0);
});
test('background job cancellation remains accessible after approval',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html');
 await page.getByRole('button',{name:'Allow this request'}).click();
 await page.getByRole('button',{name:'Jobs (1)',exact:true}).click();
 await expect(page.getByRole('progressbar')).toHaveAttribute('value','0.25');
 await page.getByRole('button',{name:'Cancel',exact:true}).click();
 await expect(page.getByLabel('Background jobs')).toContainText('cancelled');
});

for (const theme of ['industrial','gloss']) for (const mode of ['light','dark']) {
 test(`runtime ${theme} ${mode} navigation and layout`,async({page})=>{
  test.setTimeout(90000);
  await page.goto(`/tests/notebook/runtime-harness.html?theme=${theme}&mode=${mode}&noapproval&states`);
  const jobs=page.getByRole('button',{name:'Jobs (3)',exact:true});
  await jobs.click();
  const panel=page.getByLabel('Background jobs');
  await expect(panel).toContainText('waiting for approval');
  await expect(panel).toContainText('cancelled');
  await expect(panel).toContainText('long-path/');
  const ratios=await panel.evaluate(root=>{
   const canvas=document.createElement('canvas');canvas.width=canvas.height=1;
   const ctx=canvas.getContext('2d')!;
   const rgb=(color:string)=>{ctx.clearRect(0,0,1,1);ctx.fillStyle=color;ctx.fillRect(0,0,1,1);return Array.from(ctx.getImageData(0,0,1,1).data);};
   const lum=(c:number[])=>c.slice(0,3).map(x=>{x/=255;return x<=.04045?x/12.92:((x+.055)/1.055)**2.4;}).reduce((v,x,i)=>v+x*[.2126,.7152,.0722][i],0);
   return Array.from(root.querySelectorAll('h2,strong,.runtime-state,.runtime-error,.runtime-button')).map(el=>{
    const parents:Element[]=[];let node:Element|null=el;while(node){parents.unshift(node);node=node.parentElement;}
    let bg=[255,255,255];for(const parent of parents){const c=rgb(getComputedStyle(parent).backgroundColor);bg=bg.map((v,i)=>c[i]*c[3]/255+v*(1-c[3]/255));}
    const a=lum(rgb(getComputedStyle(el).color)),b=lum(bg);return (Math.max(a,b)+.05)/(Math.min(a,b)+.05);
   });
  });
  for(const ratio of ratios) expect(ratio).toBeGreaterThanOrEqual(4.5);
  await page.screenshot({path:`test-results/runtime-${theme}-${mode}.png`});
  await panel.press('Escape');
  await expect(jobs).toBeFocused();
  await page.getByRole('button',{name:'Toggle navigation'}).click();
  await jobs.click();
  await expect(panel).toBeVisible();
  await page.setViewportSize({width:360,height:640});
  await expect.poll(()=>panel.evaluate(el=>{const r=el.getBoundingClientRect();return r.left>=0&&r.right<=innerWidth&&r.bottom<=innerHeight;})).toBe(true);
  await expect.poll(()=>page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
  await page.getByRole('button',{name:'Close jobs'}).click();
  await expect(jobs).toBeFocused();
  await page.setViewportSize({width:1000,height:1100});
  await page.goto(`/tests/notebook/runtime-harness.html?theme=${theme}&mode=${mode}&noapproval&settings&collapsed`);
  await expect(page.getByRole('heading',{name:'Provider by feature'})).not.toBeVisible();
  await page.getByText('Advanced AI settings',{exact:true}).click();
  await expect(page.getByRole('heading',{name:'Provider by feature'})).toBeVisible();
  await page.screenshot({path:`test-results/routing-${theme}-${mode}.png`});
  await page.goto(`/tests/notebook/runtime-harness.html?theme=${theme}&mode=${mode}`);
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.screenshot({path:`test-results/approval-${theme}-${mode}.png`});
 });
}
test('empty jobs stays accessible and cancellation failures are visible',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html?empty&noapproval');
 await page.getByRole('button',{name:'Jobs',exact:true}).click();
 await expect(page.getByLabel('Background jobs')).toContainText('No recent jobs');
 await page.goto('/tests/notebook/runtime-harness.html?noapproval&cancelerror');
 await page.getByRole('button',{name:'Jobs (1)',exact:true}).click();
 await page.getByRole('button',{name:'Cancel',exact:true}).click();
 await expect(page.getByRole('alert')).toContainText('Cancellation failed');
});
test('modal approvals trap focus and Escape denies only the current request',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html?multiple&collapsed');
 const deny=page.getByRole('button',{name:'Deny',exact:true});
 const dialog=page.getByRole('dialog',{name:'Allow this request?'});
 await expect(dialog).toBeFocused();
 await expect(deny).not.toBeFocused();
 await page.keyboard.press('Tab');
 await expect(deny).toBeFocused();
 await page.keyboard.press('Shift+Tab');
 await expect(page.getByRole('button',{name:'Allow for this session',exact:true})).toBeFocused();
 await page.keyboard.press('Tab');
 await expect(deny).toBeFocused();
 await page.keyboard.press('Escape');
 await expect.poll(()=>page.evaluate(()=>(window as any).fixtureCalls.filter((c:any)=>c.command==='resolve_approval'))).toEqual([{command:'resolve_approval',args:{id:'approval-1',approved:false}}]);
 await expect(page.getByRole('button',{name:'Deny',exact:true})).not.toBeFocused();
});
test('feature routes preserve saved providers and explain execution boundaries',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html?noapproval&settings&collapsed&theme=gloss&mode=light');
 await expect(page.getByRole('heading',{name:'Provider by feature'})).not.toBeVisible();
 await page.getByText('Advanced AI settings',{exact:true}).click();
 await expect(page.getByRole('heading',{name:'Provider by feature'})).toBeVisible();
 await expect(page.getByText('Inherit: fixture · default-model').first()).toBeAttached();
 const summarize=page.getByLabel('Summarize',{exact:true});
 if(await summarize.evaluate(el=>el.tagName==='SELECT')) await summarize.selectOption('saved');
 else { await summarize.click(); await page.getByRole('option',{name:/Saved provider/}).click(); }
 await page.getByRole('button',{name:'Save settings'}).click();
 await page.reload();
 await expect(page.getByText('Custom routing active')).toBeVisible();
 await expect(page.getByLabel('External content processing')).toBeVisible();
 await expect(page.getByLabel('Summarize',{exact:true})).not.toBeVisible();
 await page.locator('summary').filter({hasText:'Advanced AI settings'}).click();
 const summarizeValue=await page.getByLabel('Summarize',{exact:true}).evaluate(el=>el.tagName==='SELECT'?(el as HTMLSelectElement).value:(el.textContent??''));
 expect(summarizeValue).toMatch(/saved|Saved provider/);
 const saved=await page.evaluate(()=>JSON.parse(localStorage.getItem('runtime-settings')!));
 expect(saved.models.providers[0].id).toBe('saved');
 expect(saved.models.providers[0].config.credentialRef).toBe('keychain-fixture');
 await expect(page.getByText('built-in local',{exact:false})).toBeVisible();
 await expect(page.getByText('uses the configured generation provider',{exact:false})).toBeVisible();
 await expect(page.getByText('A localhost provider may forward to cloud',{exact:false})).toBeVisible();
});
test('request timeout radios are inline and the seconds field stays compact',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html?noapproval&settings&collapsed');
 const until=page.getByLabel('Until the AI request fails');
 const radio=await until.boundingBox();
 expect(radio?.width).toBe(16);expect(radio?.height).toBe(16);
 const labelStyle=await until.locator('..').evaluate(el=>({display:getComputedStyle(el).display,align:getComputedStyle(el).alignItems}));
 expect(labelStyle.display).toBe('flex');expect(labelStyle.align).toBe('flex-start');
 const helper=page.locator('#request-timeout-deadline');
 expect(await helper.evaluate(el=>parseFloat(getComputedStyle(el).marginLeft))).toBeGreaterThanOrEqual(20);
 expect((await page.getByLabel('Custom timeout in seconds').boundingBox())?.width).toBeLessThanOrEqual(112);
});
test('gloss theme restores the custom timeout seconds input',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html?noapproval&settings&collapsed&theme=gloss&mode=dark');
 const seconds=page.getByLabel('Custom timeout in seconds');
 await expect(seconds).toBeVisible();
 await expect(seconds).toBeDisabled();
 await expect(seconds).toHaveValue('180');
 await page.getByLabel('Custom timeout',{exact:true}).check();
 await expect(seconds).toBeEnabled();
 await seconds.fill('45');
 await seconds.blur();
 await page.getByRole('button',{name:'Save settings'}).click();
 const saved=await page.evaluate(()=>JSON.parse(localStorage.getItem('runtime-settings')!));
 expect(saved.models.requestTimeoutMode).toBe('custom');
 expect(saved.models.requestTimeoutSeconds).toBe(45);
});
test('request timeout mode and seconds survive a settings round trip',async({page})=>{
 await page.goto('/tests/notebook/runtime-harness.html?noapproval&settings&collapsed');
 const until=page.getByLabel('Until the AI request fails');
 await expect(until).toBeChecked();
 await expect(page.getByLabel('Custom timeout in seconds')).toBeDisabled();
 await expect(page.getByLabel('Custom timeout in seconds')).toHaveValue('180');
 await page.getByLabel('Custom timeout',{exact:true}).check();
 const seconds=page.getByLabel('Custom timeout in seconds');
 await expect(seconds).toBeEnabled();
 await expect(seconds).toHaveValue('180');
 await seconds.fill('9999');await seconds.blur();await expect(seconds).toHaveValue('3600');
 await seconds.fill('5');await seconds.blur();await expect(seconds).toHaveValue('10');
 await seconds.fill('45');
 await page.getByRole('button',{name:'Save settings'}).click();
 const saved=await page.evaluate(()=>JSON.parse(localStorage.getItem('runtime-settings')!));
 expect(saved.models.requestTimeoutMode).toBe('custom');
 expect(saved.models.requestTimeoutSeconds).toBe(45);
 await page.reload();
 await expect(page.getByLabel('Custom timeout',{exact:true})).toBeChecked();
 await expect(page.getByLabel('Custom timeout in seconds')).toBeEnabled();
 await expect(page.getByLabel('Custom timeout in seconds')).toHaveValue('45');
});
