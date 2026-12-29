// Design-fixture checks, not a Quickthorn product or native e2e test.
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from '../../../apps/quickthorn-desktop/frontend/node_modules/playwright/index.mjs';
const browser = await chromium.launch({headless:true});
const page = await browser.newPage({viewport:{width:1280,height:800}});
const errors=[]; page.on('pageerror', e=>errors.push(e.message));
const output=new URL('../evidence/workspace-find-redesign/capability-preview/',import.meta.url);
await mkdir(output,{recursive:true});
const scenario=async value=>page.selectOption('#scenario',value);
const status=()=>page.locator('#status').innerText();
const names=()=>page.locator('#hits tr').evaluateAll(rows=>rows.map(r=>r.getAttribute('aria-label')));
const open=async id=>page.click(id==='#saved'?'#main-saved-tab':'#main-advanced-tab');
const submit=async()=>{await page.click('#search');if((await page.locator('#search').innerText())==='Stop search')await page.click('#search');};
try {
 await page.goto(new URL('../find-preview.html',import.meta.url).href);
 assert.equal(await status(),'9 matches');
 await page.click('#main-advanced-tab');assert(await page.locator('#advanced-panel').isVisible());assert(await page.locator('#search').isVisible());await page.fill('#exclude-files','*.bak');assert.equal(await page.locator('#main-advanced-tab').innerText(),'Advanced (1)');await page.click('#main-search-tab');assert.equal(await page.inputValue('#exclude-files'),'*.bak');assert.equal(await status(),'9 matches');
 await page.locator('#main-search-tab').focus();await page.keyboard.press('ArrowRight');assert.equal(await page.locator('#main-advanced-tab').getAttribute('aria-selected'),'true');await page.keyboard.press('End');assert(await page.locator('#saved').isVisible());await page.keyboard.press('Home');assert(await page.locator('#body').isVisible());
 await page.fill('#pattern','logo-mono');await page.click('#main-saved-tab');await page.click('#search');assert(await page.locator('#body').isVisible());assert.equal((await names()).length,1);await page.click('#search');await scenario('results');
 for(const id of ['pattern','content','scope','depth','root','file-type'])assert(await page.locator('#'+id).evaluate(e=>{const a=e.getBoundingClientRect(),b=document.querySelector('.criteria-fields').getBoundingClientRect();return a.top>=b.top&&a.bottom<=b.bottom;}),id+' visible without scrolling');
 await page.locator('#hits tr').nth(1).click();await page.locator('#result-table').evaluate(e=>e.scrollTop=70);const keptScroll=await page.locator('#result-table').evaluate(e=>e.scrollTop);await page.click('#main-advanced-tab');await page.click('#main-saved-tab');await page.click('#main-search-tab');assert.equal(await page.locator('#result-table').evaluate(e=>e.scrollTop),keptScroll);assert.equal(await page.locator('#hits tr.active').getAttribute('aria-label'),'logo-mono.svg');await scenario('results');
 assert.equal(await page.locator('#scope').evaluate(e=>e.closest('label').nextElementSibling.querySelector('input')?.id),'depth');await page.fill('#depth','0');assert.equal(await page.locator('#main-advanced-tab').innerText(),'Advanced');await submit();assert.deepEqual(await names(),['.logo-draft.svg','logos']);await scenario('results');
 const resultHeight=await page.locator('#result-table').evaluate(e=>e.clientHeight);
 await open('#advanced');await page.click('#main-search-tab');
 assert.equal(await page.locator('#result-table').evaluate(e=>e.clientHeight),resultHeight);
 await open('#advanced');await page.fill('#exclude-files','*.bak');await page.fill('#exclude-folders','node_modules;archive');await page.uncheck('#hidden-files');await submit();
 assert.equal((await names()).length,5);assert(!(await names()).some(n=>/bak|cache|old|draft/.test(n)));
 await scenario('results');await open('#name-options');await page.check('#name-case');await page.click('#main-search-tab');await page.fill('#pattern','');await open('#advanced');await page.fill('#exclude-files','LOGO*');await submit();assert(!(await names()).includes('LOGO_README.md'));assert((await names()).includes('logo.svg'));
 await scenario('results');await open('#advanced');await page.fill('#size-min','3000');await submit();assert.deepEqual(await names(),['LOGO_README.md','logo-old.svg','logo-cache.svg']);
 await scenario('results');await open('#advanced');await page.fill('#size-min','10M');await page.fill('#size-max','1K');await page.click('#main-saved-tab');await page.click('#search');assert.equal(await page.locator('#main-advanced-tab').getAttribute('aria-selected'),'true');assert.equal(await status(),'9 matches');assert.equal(await page.locator('#size-max').getAttribute('aria-invalid'),'true');
 await scenario('results');await open('#name-options');await page.selectOption('#name-mode','regex');await page.click('#main-search-tab');await page.fill('#pattern','[');await page.click('#search');assert.equal(await status(),'9 matches');assert.equal(await page.locator('#pattern').getAttribute('aria-invalid'),'true');
 await scenario('results');await open('#name-options');await page.selectOption('#name-mode','exact');await page.click('#main-search-tab');await page.fill('#pattern','logo.svg');await submit();assert.deepEqual(await names(),['logo.svg']);
 await scenario('results');await open('#advanced');await page.selectOption('#modified','range');await page.fill('#date-from','2026-09-08');await page.fill('#date-to','2026-09-09');await submit();assert.deepEqual(await names(),['logo.svg','LOGO_README.md','logo-cache.svg','.logo-draft.svg']);
 await scenario('results');await open('#advanced');await page.selectOption('#modified','range');await page.fill('#date-from','2026-09-09');await page.fill('#date-to','2026-09-08');await page.click('#search');assert.equal(await status(),'9 matches');assert.equal(await page.locator('#date-to').getAttribute('aria-invalid'),'true');
 await scenario('locations');assert.equal((await names()).length,10);assert((await names()).includes('logo-export.svg'));
 await page.selectOption('#scope','selected');await submit();assert.equal((await names()).length,5);
 await scenario('content');assert.equal((await names()).length,6);assert(await page.locator('#inspector').isVisible());await page.locator('#hits tr').filter({has:page.locator('td', {hasText:'LOGO_README.md'})}).click();assert.match(await page.locator('#inspect-text').innerText(),/clear space/);
 await open('#text-options');await page.selectOption('#content-rule','not');await submit();assert(!(await names()).includes('brand.psd'));assert(!(await names()).includes('logos'));assert.deepEqual(await names(),['logo-old.svg','logo.svg.bak','logo-cache.svg','.logo-draft.svg']);
 await scenario('results');await page.locator('#hits tr').nth(1).click();await page.keyboard.press('F3');assert.equal(await page.locator('#inspect-name').innerText(),'logo-mono.svg');await page.keyboard.press('ArrowDown');assert.equal(await page.locator('#inspect-name').innerText(),'logo-dark.svg');assert.equal(await page.evaluate(()=>document.activeElement?.getAttribute('aria-label')),'logo-dark.svg');
 await scenario('results');await page.fill('#refine','not-a-match');assert.equal(await status(),'0 of 9 matches');await page.click('#message-action');assert.equal(await status(),'9 matches');
 await page.locator('#hits tr').nth(1).click();await page.selectOption('#sort','size');await page.click('#preview');assert.equal(await page.locator('#inspect-name').innerText(),'logo-mono.svg');await page.keyboard.press('Escape');assert(!(await page.locator('#inspector').isVisible()));assert(await page.locator('#dialog').isVisible());
 await scenario('saved');await page.fill('#save-name','My logo search');await page.click('#save-draft');await page.click('#main-search-tab');await page.fill('#pattern','notes');assert.match(await page.locator('#query').innerText(),/^logo in/);await page.click('#main-saved-tab');await page.click('#load-saved');assert.equal(await page.inputValue('#pattern'),'logo');assert.equal(await status(),'9 matches');
 await page.click('#save-draft');assert.match(await page.locator('#saved-feedback').innerText(),/already exists/);await page.fill('#save-name','Renamed search');await page.click('#rename-saved');assert.equal(await page.inputValue('#saved-list'),'Renamed search');await page.click('#delete-saved');assert.equal(await status(),'9 matches');
 await scenario('results');await page.click('#search');await page.click('#close-dialog');await page.click('#background-stop');await page.click('#reopen');assert.match(await status(),/^Stopped/);await page.click('#feed');await page.click('#close-results');assert(await page.locator('#search-strip').isHidden());await page.selectOption('#scenario','results');
 const scenarios=await page.locator('#scenario option').evaluateAll(o=>o.map(e=>e.value));for(const value of scenarios){await scenario(value);assert.equal(await page.locator('html').evaluate(e=>e.scrollWidth<=innerWidth),true,value);}
 // One batched visual pass: both themes, content, advanced, saved, narrow and text zoom.
 for(const [name,width,height,view,theme] of [
  ['daylight',1280,800,'results','light'],['night-content',1280,800,'content','night'],
  ['advanced',1280,800,'advanced','light'],['advanced-night',1280,800,'advanced','night'],['saved',1280,800,'saved','light'],
  ['compact',1024,768,'results','light'],['narrow-criteria',760,800,'locations','light'],
  ['narrow-results',390,844,'content','night'],['narrow-advanced',390,844,'advanced','light'],['narrow-saved',390,844,'saved','night']]) {
  await page.setViewportSize({width,height});await page.selectOption('#theme',theme);await scenario(view);await page.evaluate(()=>window.scrollTo(0,0));
  assert.equal(await page.locator('html').evaluate(e=>e.scrollWidth<=innerWidth),true,name);
  if(await page.locator('#jump').isVisible())assert(await page.locator('#jump').evaluate(e=>e.getBoundingClientRect().bottom<=document.querySelector('.results').getBoundingClientRect().bottom),'result actions contained: '+name);
  await page.screenshot({path:fileURLToPath(new URL(name+'.png',output)),fullPage:true});
 }
 await page.setViewportSize({width:1024,height:768});await scenario('results');await page.locator('#app').evaluate(e=>e.style.zoom='1.5');await page.evaluate(()=>window.scrollTo(0,0));
 assert.equal(await page.locator('html').evaluate(e=>e.scrollWidth<=innerWidth),true,'enlarged UI');
 await page.screenshot({path:fileURLToPath(new URL('enlarged.png',output)),fullPage:true});
 assert.deepEqual(errors,[]);console.log('PASS: criteria, invalid drafts, saved searches, multi-root scope, content, stable selection, lifecycle, all 15 scenarios and 11 captures. Product e2e: notApplicable.');
} finally {await browser.close();}
