// Synthetic design interactions only. This does not exercise Quickthorn or a native webview.
import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {chromium} from '../../../apps/quickthorn-desktop/frontend/node_modules/playwright/index.mjs';
const browser=await chromium.launch({headless:true});
const page=await browser.newPage({viewport:{width:1280,height:800}});
const evidence=new URL('../evidence/workspace-favorites-preview/',import.meta.url);
const errors=[];page.on('pageerror',e=>errors.push(e.message));
const scenario=value=>page.selectOption('#scenario',value);
const search=value=>page.fill('#search',value);
const open=()=>page.click('#favorites-button');
const path=side=>page.locator(`[data-pane=${side}] .path`).getAttribute('title');
const capture=async name=>{await page.screenshot({path:new URL(name+'.png',evidence).pathname});};
await mkdir(evidence,{recursive:true});
try {
 await page.goto(new URL('../favorites-preview.html',import.meta.url).href);
 assert.equal(await page.locator('#search').evaluate(e=>e===document.activeElement),true);
 await capture('daylight');
 await search('quickthorn');await page.keyboard.press('Enter');assert.equal(await path('left'),'/home/irena/Projects/quickthorn');assert.equal(await path('right'),'/home/irena/Projects');
 await scenario('everyday');await search('archive');await page.keyboard.press('Alt+Enter');assert.equal(await path('right'),'/media/Archive/Projects');assert.equal(await path('left'),'/home/irena/temp');assert.equal(await page.locator('.pane.active').getAttribute('data-pane'),'left');assert.equal(await page.locator('[data-pane=left] tr.selected').innerText().then(s=>s.includes('logo.svg')),true);
 await open();await search('design');await page.keyboard.press('Control+Enter');assert.equal(await page.locator('[data-pane=left] .pane-tab').count(),3);assert.equal(await path('left'),'/home/irena/Projects/quickthorn/design');
 await scenario('duplicates');assert.equal(await page.locator('[role=option]').count(),2);await capture('duplicate-names');await search('client-b src');await page.keyboard.press('Enter');assert.equal(await path('left'),'/home/irena/Projects/client-b/src');
 await scenario('empty');assert(await page.locator('.empty').isVisible());await page.click('#save-current');assert.equal(await page.locator('[role=option]').count(),1);await page.click('#feedback button');assert.equal(await page.locator('[role=option]').count(),0);await search('~/Documents');await page.keyboard.press('Enter');assert.equal(await path('left'),'/home/irena/Documents');
 await scenario('everyday');await page.click('[data-filter=tabs]');await search('quickthorn');await page.keyboard.press('Enter');assert.equal(await page.locator('[data-pane=left] .pane-tab').count(),2);assert.equal(await path('left'),'/home/irena/Projects/quickthorn');
 await scenario('remote');await page.keyboard.press('Enter');assert(await page.locator('#recovery').isVisible());assert.equal(await path('left'),'/home/irena/temp');await capture('remote-recovery');await page.getByRole('button',{name:'Simulate reconnect',exact:true}).click();assert.equal(await path('left'),'sftp://dev-server/var/log');
 await scenario('missing');await page.keyboard.press('Enter');assert.equal(await path('left'),'/home/irena/temp');assert(await page.locator('#recovery-title').innerText().then(s=>s==='Folder not found'));await page.getByRole('button',{name:'Edit favorite',exact:true}).click();await page.fill('#edit-path','/home/irena/Projects/repaired');await page.getByRole('button',{name:'Save changes',exact:true}).click();await page.click('#done-manager');await search('old client');await page.keyboard.press('Enter');assert.equal(await path('left'),'/home/irena/Projects/repaired');
 await scenario('everyday');await page.click('#manage');await page.fill('#edit-name','Quickthorn workspace');await page.getByRole('button',{name:'Save changes',exact:true}).click();await capture('manager');await page.click('#remove-favorite');await page.click('#undo-remove');assert(await page.locator('#manage-list').innerText().then(s=>s.includes('Quickthorn workspace')));await page.click('#done-manager');await search('Quickthorn workspace');assert.equal(await page.locator('[role=option]').count(),1);
 await scenario('everyday');await page.click('#manage');await page.click('#add-favorite');await page.fill('#edit-name','src');await page.fill('#edit-path','/home/irena/Projects/client-c/src');await page.fill('#edit-alias','quickthorn');await page.getByRole('button',{name:'Save changes',exact:true}).click();assert(await page.locator('#edit-error').innerText().then(s=>s.includes('alias')));await page.fill('#edit-alias','client-c');await page.getByRole('button',{name:'Save changes',exact:true}).click();await page.click('#done-manager');await search('src');assert.equal(await page.locator('[role=option]').count(),3);
 await scenario('many');assert.equal(await page.locator('[role=option]').count(),50);await search('p999');assert.equal(await page.locator('[role=option]').first().getAttribute('aria-label').then(s=>s.includes('Project 0999')),true);
 await scenario('everyday');await page.selectOption('#theme','night');await capture('night');await page.keyboard.press('Escape');await page.getByRole('button',{name:'Favorites for right pane',exact:true}).click();assert.equal(await page.locator('#target-label').innerText(),'Right pane');await search('downloads');await page.keyboard.press('Enter');assert.equal(await path('right'),'/home/irena/Downloads');
 await scenario('everyday');await page.keyboard.press('Escape');await page.keyboard.press('Control+d');assert(await page.locator('#picker').isVisible());await page.keyboard.press('Alt+2');assert.equal(await path('left'),'/home/irena/Projects/quickthorn/design');
 await scenario('everyday');await page.click('#open-options');await page.getByRole('button',{name:'Open in other pane Alt+Enter',exact:true}).click();assert.equal(await path('right'),'/home/irena/Projects/quickthorn');
 for(const [width,height,name] of [[1024,768,'narrow'],[640,780,'compact']]){
  await page.setViewportSize({width,height});await scenario('everyday');await capture(name);
  const geometry=await page.locator('#picker').evaluate(el=>{const r=el.getBoundingClientRect();return {left:r.left,right:r.right,top:r.top,bottom:r.bottom,overflow:document.documentElement.scrollWidth>innerWidth};});
  assert(geometry.left>=0&&geometry.right<=width&&geometry.top>=0&&geometry.bottom<=height,name+' picker fits viewport');assert.equal(geometry.overflow,false,name+' has no horizontal page overflow');
 }
 assert.deepEqual(errors,[]);console.log('Passed: search, pane targeting/selection, tabs, same-name favorites, save/undo, direct paths, remote/missing recovery, manager validation, 1,000 entries, quick keys and layout bounds.');
} finally {await browser.close();}
