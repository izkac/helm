/* Design fixture only: memory-only folders and favorites. No Quickthorn API or filesystem access. */
'use strict';
const $ = selector => document.querySelector(selector);
const $$ = selector => [...document.querySelectorAll(selector)];
const escapeHtml = value => String(value).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
const icon = (name, className = '') => `<svg class="${className}" aria-hidden="true"><use href="#i-${name}"/></svg>`;
const home = '/home/irena';
const short = path => path.replace(/^\/home\/irena(?=\/|$)/, '~');
const basename = path => path.split('/').filter(Boolean).at(-1) || '/';
const seed = [
  {id:'quickthorn',name:'Quickthorn',path:home+'/Projects/quickthorn',group:'Work',alias:'quickthorn',key:'1'},
  {id:'design',name:'Design assets',path:home+'/Projects/quickthorn/design',group:'Work',alias:'design',key:'2'},
  {id:'projects',name:'Projects',path:home+'/Projects',group:'Work',alias:'projects',key:'3'},
  {id:'downloads',name:'Downloads',path:home+'/Downloads',group:'Personal',alias:'dl',key:''},
  {id:'archive',name:'Archive',path:'/media/Archive/Projects',group:'Storage',alias:'archive',key:'4'},
  {id:'logs',name:'Server logs',path:'sftp://dev-server/var/log',group:'Servers',alias:'logs',key:'',remote:true,connected:false},
  {id:'src-a',name:'src',path:home+'/Projects/client-a/src',group:'Work',alias:'client-a',key:''},
  {id:'src-b',name:'src',path:home+'/Projects/client-b/src',group:'Work',alias:'client-b',key:''},
];
let favorites, recents, panes, active = 'left', captured = 'left', capturedTabs, filter = 'all', results = [], selected = 0;
let editId = null, editingNew = false, removed = null, undoSave = null, pending = null, sequence = 0, opener = null;
const paneName = side => side === 'left' ? 'Left' : 'Right';
const current = side => panes[side].tabs.find(tab => tab.id === panes[side].activeTab);
const tab = path => ({id:'tab-'+(++sequence),path});
function log(text) { $('#action-log').textContent = text; }
function reset(scenario = 'everyday') {
  if ($('#manager').open) $('#manager').close();
  favorites = structuredClone(seed);
  recents = [home+'/temp',home+'/Documents/Invoices',home+'/Pictures/Screenshots',home+'/Projects/quickthorn/docs'];
  const left = tab(home+'/temp'), right = tab(home+'/Projects');
  panes = {left:{tabs:[left,tab(home+'/Projects/quickthorn')],activeTab:left.id,selection:'logo.svg'},right:{tabs:[right],activeTab:right.id,selection:null}};
  active = 'left'; removed = null; pending = null; undoSave = null;
  if (scenario === 'empty') { favorites = []; recents = []; }
  if (scenario === 'many') favorites = Array.from({length:1000}, (_, i) => ({id:'project-'+i,name:'Project '+String(i+1).padStart(4,'0'),path:home+'/Projects/project-'+String(i+1).padStart(4,'0'),group:'Projects',alias:'p'+(i+1),key:''}));
  if (scenario === 'missing') favorites.unshift({id:'missing',name:'Old client assets',path:home+'/Projects/retired-client/assets',group:'Work',missing:true,key:''});
  renderPanes(); openPicker('left');
  const query = {duplicates:'src',remote:'logs',missing:'Old client',many:'',empty:'',everyday:''}[scenario];
  $('#search').value = query; renderResults();
  log('Try typing “quickthorn”, then Enter. Open in other pane keeps the source selection.');
}
function fixtureFiles(path) {
  if (path.endsWith('/temp')) return [['favicon.svg','svg','1.1 KB'],['logo-dark.svg','svg','2.0 KB'],['logo-icon.svg','svg','1.1 KB'],['logo-mono.svg','svg','1.4 KB'],['logo.svg','svg','2.3 KB'],['LOGO_README.md','md','3.0 KB'],['vite.svg','svg','1.5 KB'],['atlas.svg','svg','2.6 KB']];
  if (path.endsWith('/var/log')) return [['archive','','—'],['application.log','log','142 KB'],['access.log','log','86 KB'],['system.log','log','24 KB']];
  if (path.endsWith('/Projects')) return [['quickthorn','','—'],['client-a','','—'],['client-b','','—'],['design-system','','—'],['notes.md','md','2.4 KB']];
  if (path.endsWith('/design')) return [['workspace-refresh','','—'],['identity','','—'],['README.md','md','1.8 KB']];
  if (path.endsWith('/quickthorn')) return [['apps','','—'],['crates','','—'],['design','','—'],['docs','','—'],['openspec','','—'],['Cargo.toml','toml','3.1 KB'],['README.md','md','5.8 KB']];
  return [['assets','','—'],['documents','','—'],['README.md','md','2.1 KB']];
}
function renderPanes() {
  $('#panes').innerHTML = ['left','right'].map(side => {
    const state = panes[side], path = current(side).path, files = fixtureFiles(path);
    return `<section class="pane ${side === active ? 'active' : ''}" data-pane="${side}" aria-label="${paneName(side)} file pane"><div class="pane-tabs">${state.tabs.map(t => `<button class="pane-tab ${t.id === state.activeTab ? 'current' : ''}" data-tab="${t.id}" title="${escapeHtml(t.path)}">${escapeHtml(basename(t.path))}</button>`).join('')}<span class="active-pane-label">${active===side?'Active pane':''}</span></div><div class="pathbar"><button class="icon-button" data-activate="${side}" aria-label="Focus ${side} pane">${icon('grid')}</button><button class="path" data-path="${side}" title="${escapeHtml(path)}" aria-label="Enter path for ${side} pane">${escapeHtml(short(path)).replaceAll('/',' / ')}</button><button class="pane-favorites" data-picker="${side}" aria-label="Favorites for ${side} pane" aria-haspopup="dialog">${icon('star')}${icon('chevron','small')}</button></div><div class="listing"><table><thead><tr><th>Name</th><th>Ext</th><th>Size</th><th>Modified</th></tr></thead><tbody>${files.map(f => `<tr class="${state.selection===f[0]?'selected':''}"><td><span>${icon(f[1]?'file':'folder')}${escapeHtml(f[0])}</span></td><td>${f[1]}</td><td>${f[2]}</td><td>10 Sep 2026 11:43</td></tr>`).join('')}</tbody></table></div><div class="pane-footer"><span>${files.length} items${state.selection?' · 1 selected':''}</span><span>Sample listing</span></div></section>`;
  }).join('');
  $$('[data-picker]').forEach(b => b.onclick = () => openPicker(b.dataset.picker,b));
  $$('[data-activate]').forEach(b => b.onclick = () => {active=b.dataset.activate;renderPanes();});
  $$('[data-path]').forEach(b => b.onclick = () => {openPicker(b.dataset.path,b);$('#search').value=current(b.dataset.path).path;renderResults();$('#search').select();});
  $$('[data-tab]').forEach(b => b.onclick = () => {const side=b.closest('[data-pane]').dataset.pane;panes[side].activeTab=b.dataset.tab;active=side;renderPanes();log('Switched to '+short(current(side).path)+' in the '+side+' pane.');});
}
function positionPicker() {
  if (!$('#picker').open) return;
  const rect = $(`[data-pane="${captured}"] .pathbar`).getBoundingClientRect();
  const list = $('#results');
  const chromeHeight = $('#picker').offsetHeight - list.offsetHeight;
  const contentHeight = [...list.children].reduce((sum, child) => sum + child.offsetHeight, 12);
  const available = innerHeight - rect.bottom - 21 - chromeHeight;
  list.style.height = Math.max(115, Math.min(306, contentHeight, available)) + 'px';
  const box = $('#picker').getBoundingClientRect();
  const left = Math.max(16,Math.min(rect.left,innerWidth-box.width-16));
  const top = Math.max(16,Math.min(rect.bottom+5,innerHeight-box.height-16));
  $('#picker').style.left=left+'px'; $('#picker').style.top=top+'px';
}
function openPicker(side=active, source=document.activeElement) {
  captured=side;capturedTabs={left:panes.left.activeTab,right:panes.right.activeTab};opener=source;
  filter='all';selected=0;pending=null;
  $('#search').value='';$('#feedback').hidden=true;$('#recovery').hidden=true;toggleMenu(false);
  $('#target-label').textContent=paneName(side)+' pane';
  if (!$('#picker').open) $('#picker').show();
  $('#favorites-button').setAttribute('aria-expanded','true');
  renderResults();$('#search').focus();positionPicker();
}
function closePicker() {
  $('#picker').close();toggleMenu(false);$('#favorites-button').setAttribute('aria-expanded','false');
  if (opener?.isConnected) opener.focus(); else $('#favorites-button').focus();
}
function normalizedPath(value) {
  const expanded=value.startsWith('~') ? home+value.slice(1) : value;
  if (/^[a-z]+:\/\//i.test(expanded)||/^[a-z]:[\\/]/i.test(expanded)||expanded.startsWith('\\\\')) return expanded;
  const absolute=expanded.startsWith('/')?expanded:current(captured).path+'/'+expanded;
  const parts=[];for(const part of absolute.split('/')){if(part==='..')parts.pop();else if(part&&part!=='.')parts.push(part);}return '/'+parts.join('/');
}
function pathInput(query) { return /^(\/|~\/|\.\.?\/|[a-z]:[\\/]|\\\\|sftp:\/\/)/i.test(query); }
function matchScore(item, query) {
  if (!query) return 0;
  const name=item.name.toLocaleLowerCase(), alias=(item.alias||'').toLocaleLowerCase();
  if(name===query||alias===query)return 10000;
  const text=[name,alias,item.group||'',item.path].join(' ').toLocaleLowerCase();
  let score=0;
  for(const word of query.split(/\s+/)) {
    if(name.startsWith(word)||alias.startsWith(word))score+=1000;
    else if(text.includes(word))score+=500;
    else {let p=0;for(const c of text)if(c===word[p])p++;if(p<word.length)return -1;score+=10;}
  }
  return score;
}
function allResults() {
  const query=$('#search').value.trim().toLocaleLowerCase();
  if(pathInput($('#search').value.trim())){
    const path=normalizedPath($('#search').value.trim());
    const existing=favorites.find(f=>f.path===path);
    return [{...existing,id:'path-entry',name:'Open path',path,source:'path',group:'',alias:'',remote:path.startsWith('sftp://')}];
  }
  let items=[];
  if(filter==='all'||filter==='favorites')items.push(...favorites.map((f,i)=>({...f,source:'favorites',order:i})));
  if(filter==='all'||filter==='recent')items.push(...recents.map((path,i)=>({id:'recent-'+path,name:basename(path),path,source:'recent',order:i})));
  if(filter==='tabs'||filter==='all'&&query)for(const side of ['left','right'])for(const t of panes[side].tabs)items.push({id:t.id,name:basename(t.path),path:t.path,source:'tabs',side,order:items.length});
  const seen=new Set();items=items.filter(i=>{if(filter==='tabs')return true;if(seen.has(i.path))return false;seen.add(i.path);return true;});
  items=items.map(item=>({...item,score:matchScore(item,query)})).filter(item=>item.score>=0);
  if(query){
    const direct=items.filter(item=>query.split(/\s+/).every(word=>[item.name,item.alias||'',item.group||'',item.path].join(' ').toLocaleLowerCase().includes(word)));
    if(direct.length)items=direct;
  }
  if(query)items.sort((a,b)=>b.score-a.score||Number(b.source==='favorites')-Number(a.source==='favorites')||a.order-b.order||a.id.localeCompare(b.id));
  else if(filter==='all')items=items.filter(i=>i.source==='favorites'||i.order<5);
  return items;
}
function highlighted(text) {
  const query=$('#search').value.trim().toLocaleLowerCase();
  if(!query||pathInput(query))return escapeHtml(text);
  const terms=query.split(/\s+/), ranges=[];
  for(const term of terms){const index=text.toLocaleLowerCase().indexOf(term);if(index>=0)ranges.push([index,index+term.length]);}
  let html='';for(let i=0;i<text.length;i++){const hit=ranges.some(([a,b])=>i>=a&&i<b),prev=ranges.some(([a,b])=>i-1>=a&&i-1<b);if(hit&&!prev)html+='<mark>';if(!hit&&prev)html+='</mark>';html+=escapeHtml(text[i]);}if(ranges.some(([a,b])=>text.length-1>=a&&text.length-1<b))html+='</mark>';return html;
}
function renderResults() {
  const matched=allResults();results=matched.slice(0,50);selected=Math.max(0,Math.min(selected,results.length-1));
  const query=$('#search').value.trim();
  $('#results').scrollTop=0;
  $('#clear-search').hidden=!query;
  $('#result-count').textContent=matched.length>50?'50 of '+matched.length:String(matched.length);
  $$('.filters button').forEach(b=>b.setAttribute('aria-pressed',String(b.dataset.filter===filter)));
  let lastSection='';
  $('#results').innerHTML=results.map((item,index)=>{
    let section='';if(!query&&filter==='all'&&lastSection!==item.source){lastSection=item.source;section=`<div class="result-section" role="presentation">${item.source==='favorites'?'Favorites':'Recent folders'}</div>`;}
    const inTab=['left','right'].find(side=>panes[side].tabs.some(t=>t.path===item.path));
    const meta=item.source==='tabs'?'Switch to '+paneName(item.side)+' tab':item.remote?'SFTP · '+(item.connected?'Connected':'Disconnected'):item.missing?'Needs attention':item.group||(item.source==='recent'?'Recent':'');
    return section+`<div class="result" role="option" id="result-${index}" data-result="${index}" data-source="${item.source}" aria-selected="${index===selected}" aria-label="${escapeHtml(item.name+' · '+short(item.path)+' · '+meta)}">${icon(item.remote?'server':item.source==='favorites'?'star':item.source==='recent'?'clock':item.source==='tabs'?'tabs':'folder','result-icon')}<div class="result-main"><div class="result-title"><span>${highlighted(item.name)}</span><span class="result-meta">${escapeHtml(meta)}</span></div><span class="result-path" title="${escapeHtml(item.path)}">${highlighted(short(item.path))}${inTab&&item.source!=='tabs'?' · Open in '+paneName(inTab):''}</span></div>${item.key?'<kbd>Alt+'+item.key+'</kbd>':''}</div>`;
  }).join('');
  if(!results.length)$('#results').innerHTML=`<div class="empty">${icon(query?'search':'star')}<strong>${query?'No folders match “'+escapeHtml(query)+'”':filter==='tabs'?'No open tabs':filter==='recent'?'No recent folders':'Keep your next destination close.'}</strong><p>${query?'Try a name, a parent folder, or paste a full path.':'Add the current folder or paste a path to get started.'}</p>${query?'<button id="empty-clear">Clear search</button>':''}</div>`;
  $$('[data-result]').forEach(row=>row.onclick=()=>{selected=Number(row.dataset.result);openResult('here');});
  if($('#empty-clear'))$('#empty-clear').onclick=clearSearch;
  $('#search').setAttribute('aria-activedescendant',results.length?'result-'+selected:'');
  $('#open').disabled=$('#open-options').disabled=!results.length;
  const saved=favorites.some(f=>f.path===current(captured).path);
  $('#save-current').innerHTML=icon(saved?'check':'plus')+'<span>'+(saved?'Current folder saved · Edit':'Add current folder')+'</span>';
  positionPicker();
}
function moveSelection(delta) {
  selected=Math.max(0,Math.min(results.length-1,selected+delta));
  $$('[data-result]').forEach(row=>row.setAttribute('aria-selected',String(Number(row.dataset.result)===selected)));
  $('#search').setAttribute('aria-activedescendant',results.length?'result-'+selected:'');
  $('#result-'+selected)?.scrollIntoView({block:'nearest'});
}
function clearSearch(){ $('#search').value='';selected=0;$('#recovery').hidden=true;renderResults();$('#search').focus(); }
function toggleMenu(value) {$('#open-menu').hidden=!value;$('#open-options').setAttribute('aria-expanded',String(value));}
function recovery(title,message,actions) {
  $('#recovery-title').textContent=title;$('#recovery-copy').textContent=message;$('#recovery-actions').replaceChildren();
  for(const [label,action] of actions){const button=document.createElement('button');button.textContent=label;button.onclick=action;$('#recovery-actions').append(button);}
  $('#recovery').hidden=false;positionPicker();$('#recovery-actions button')?.focus();
}
async function openResult(target, forcedItem) {
  const item=forcedItem||results[selected];if(!item)return;toggleMenu(false);
  if(target==='copy'){
    try{await navigator.clipboard.writeText(item.path);showFeedback('Path copied.');}
    catch{showFeedback('Copy this sample path: '+item.path);}return;
  }
  if(item.missing){recovery('Folder not found','This sample folder was moved or removed. Your pane stays where it is.',[['Edit favorite',()=>openManager(item.id)],['Back to search',()=>{$('#recovery').hidden=true;$('#search').focus();positionPicker();}]]);return;}
  if(item.remote&&!item.connected){
    pending={target,item};recovery('Connect to Dev server',short(item.path)+' will open after connecting. This demo simulates the connection; it never contacts a server.',[['Simulate reconnect',()=>{const next=pending;pending=null;const saved=favorites.find(f=>f.id===next.item.id);if(saved)saved.connected=true;$('#recovery').hidden=true;openResult(next.target,{...next.item,connected:true});}],['Cancel',()=>{pending=null;$('#recovery').hidden=true;$('#search').focus();positionPicker();}]]);return;
  }
  let side=target.startsWith('other')?(captured==='left'?'right':'left'):captured;
  const oldSourceSelection=panes[captured].selection;
  if(item.source==='tabs'&&target==='here'){side=item.side;panes[side].activeTab=item.id;active=side;}
  else if(target==='new'||target==='other-new'){const created=tab(item.path);panes[side].tabs.push(created);panes[side].activeTab=created.id;panes[side].selection=null;if(target==='new')active=side;}
  else {const destination=panes[side].tabs.find(t=>t.id===capturedTabs[side]);if(!destination){showFeedback('That target tab is no longer open. Close and reopen Favorites.');return;}if(destination.path!==item.path){destination.path=item.path;panes[side].selection=null;}if(target==='here')active=side;}
  if(target.startsWith('other'))active=captured;
  recents=[item.path,...recents.filter(p=>p!==item.path)].slice(0,200);
  renderPanes();closePicker();$(`[data-picker="${active}"]`).focus();
  log((item.source==='tabs'&&target==='here'?'Switched to':'Opened')+' '+short(item.path)+' in '+side+' pane'+(target.includes('new')?' · New tab':'')+(target.startsWith('other')?' · '+paneName(captured)+' pane kept focus'+(oldSourceSelection?' and its selected '+oldSourceSelection:''):'')+'.');
}
function showFeedback(message,undo) {const area=$('#feedback');area.textContent=message;area.hidden=false;if(undo){const button=document.createElement('button');button.textContent='Undo';button.onclick=undo;area.append(button);}positionPicker();}
function saveCurrent() {
  const path=current(captured).path, existing=favorites.find(f=>f.path===path);
  if(existing){openManager(existing.id);return;}
  const entry={id:'favorite-'+(++sequence),name:basename(path),path,group:'',alias:'',key:''};favorites.push(entry);undoSave=entry.id;
  renderResults();showFeedback('Saved “'+entry.name+'”.',()=>{favorites=favorites.filter(f=>f.id!==undoSave);undoSave=null;renderResults();showFeedback('Favorite removed. The folder is unchanged.');});log('Added '+short(path)+' to favorites.');
}
function openManager(id=favorites[0]?.id) {
  closePicker();$('#manage-search').value='';editId=id;editingNew=!id;
  if(!$('#manager').open)$('#manager').showModal();
  renderManager();loadEditor();$('#edit-name').focus();
}
function closeManager(){ $('#manager').close();openPicker(captured,$('#favorites-button')); }
function renderManager() {
  const query=$('#manage-search').value.toLocaleLowerCase();
  const items=favorites.filter(f=>(f.name+' '+f.path).toLocaleLowerCase().includes(query));
  $('#manage-list').innerHTML=items.slice(0,100).map(f=>`<button data-edit-id="${f.id}" aria-pressed="${f.id===editId}">${escapeHtml(f.name)}<small>${escapeHtml(short(f.path))}</small></button>`).join('');
  if(items.length>100)$('#manage-list').insertAdjacentHTML('beforeend','<p class="muted">Showing 100. Search to find another favorite.</p>');
  $$('[data-edit-id]').forEach(b=>b.onclick=()=>{editId=b.dataset.editId;editingNew=false;renderManager();loadEditor();});
  $('#undo-remove').hidden=!removed;
}
function loadEditor() {
  const f=favorites.find(entry=>entry.id===editId)||{name:'',path:'',group:'',alias:'',key:''};
  for(const field of ['name','path','group','alias','key'])$('#edit-'+field).value=f[field]||'';
  $('#edit-error').textContent='';const index=favorites.findIndex(entry=>entry.id===editId);
  $('#move-up').disabled=index<=0;$('#move-down').disabled=index<0||index===favorites.length-1;$('#remove-favorite').disabled=index<0;
}
function reorder(delta){const index=favorites.findIndex(f=>f.id===editId);if(index<0||index+delta<0||index+delta>=favorites.length)return;const [entry]=favorites.splice(index,1);favorites.splice(index+delta,0,entry);renderManager();loadEditor();$('#manager-feedback').textContent='Saved order updated. Folder locations are unchanged.';}
$('#edit-form').onsubmit=e=>{
  e.preventDefault();const values=Object.fromEntries(['name','path','group','alias','key'].map(field=>[field,$('#edit-'+field).value.trim()]));
  let error='';if(!values.name)error='Enter a name.';else if(!/^(\/|~\/|sftp:\/\/|[a-z]:[\\/]|\\\\)/i.test(values.path))error='Use an absolute folder path, ~/ path, or sftp:// address.';
  const path=normalizedPath(values.path);
  if(!error&&favorites.some(f=>f.id!==editId&&f.path===path))error='That folder already has a favorite. Edit the existing entry.';
  if(!error&&values.alias&&favorites.some(f=>f.id!==editId&&f.alias?.toLocaleLowerCase()===values.alias.toLocaleLowerCase()))error='That alias is already assigned. Choose another.';
  if(!error&&values.key&&favorites.some(f=>f.id!==editId&&f.key===values.key))error='Alt+'+values.key+' is already assigned. Choose another quick key.';
  $('#edit-error').textContent=error;if(error)return;
  const existing=favorites.find(f=>f.id===editId);const saved={...existing,...values,path,id:existing?.id||'favorite-'+(++sequence),remote:path.startsWith('sftp://')};
  if(existing?.path!==path){saved.missing=false;saved.connected=false;}
  if(existing)favorites[favorites.indexOf(existing)]=saved;else favorites.push(saved);
  editId=saved.id;editingNew=false;renderManager();loadEditor();$('#manager-feedback').textContent='Saved “'+saved.name+'”. The folder itself was not renamed.';
};
$('#add-favorite').onclick=()=>{editId=null;editingNew=true;renderManager();loadEditor();$('#edit-name').focus();};
$('#cancel-edit').onclick=()=>{loadEditor();$('#manager-feedback').textContent='Unsaved field edits discarded.';};
$('#move-up').onclick=()=>reorder(-1);$('#move-down').onclick=()=>reorder(1);
$('#remove-favorite').onclick=()=>{const index=favorites.findIndex(f=>f.id===editId);if(index<0)return;removed={entry:favorites[index],index};favorites.splice(index,1);editId=favorites[Math.min(index,favorites.length-1)]?.id;renderManager();loadEditor();$('#manager-feedback').textContent='Favorite removed. Its folder is untouched.';};
$('#undo-remove').onclick=()=>{if(!removed)return;favorites.splice(removed.index,0,removed.entry);editId=removed.entry.id;removed=null;renderManager();loadEditor();$('#manager-feedback').textContent='Favorite restored.';};
$('#manage-search').oninput=renderManager;
$('#done-manager').onclick=$('#close-manager').onclick=closeManager;
$('#manager').addEventListener('cancel',e=>{e.preventDefault();closeManager();});
$('#theme').onchange=()=>{document.documentElement.dataset.theme=$('#theme').value;positionPicker();};
$('#scenario').onchange=()=>reset($('#scenario').value);
$('#reset').onclick=()=>reset($('#scenario').value);
$('#favorites-button').onclick=()=>openPicker(active,$('#favorites-button'));
$('#locations').onclick=()=>{openPicker(active,$('#locations'));showFeedback('Favorites shares the same picker from Locations. Drives and network browsing stay in Locations.');};
$('#close-picker').onclick=closePicker;$('#picker').addEventListener('cancel',e=>{e.preventDefault();closePicker();});
$('#search').oninput=()=>{selected=0;$('#recovery').hidden=true;renderResults();};
$('#clear-search').onclick=clearSearch;
$$('[data-filter]').forEach(b=>b.onclick=()=>{filter=b.dataset.filter;selected=0;$('#recovery').hidden=true;renderResults();$('#search').focus();});
$('#save-current').onclick=saveCurrent;$('#manage').onclick=()=>openManager();
$('#open').onclick=()=>openResult('here');$('#open-options').onclick=()=>{toggleMenu($('#open-menu').hidden);if(!$('#open-menu').hidden)$('#open-menu button').focus();};
$$('[data-target]').forEach(b=>b.onclick=()=>openResult(b.dataset.target));
window.addEventListener('resize',positionPicker);
document.addEventListener('keydown',e=>{
  if(e.isComposing)return;
  if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='d'&&!$('#manager').open){e.preventDefault();if($('#picker').open)closePicker();else openPicker();return;}
  if(!$('#picker').open||$('#manager').open)return;
  if(e.key==='Escape'){e.preventDefault();if(!$('#open-menu').hidden){toggleMenu(false);$('#search').focus();}else if(!$('#recovery').hidden){$('#recovery').hidden=true;pending=null;positionPicker();$('#search').focus();}else closePicker();return;}
  if(e.altKey&&/^[1-9]$/.test(e.key)){const f=favorites.find(f=>f.key===e.key);if(f){e.preventDefault();openResult('here',{...f,source:'favorites'});}return;}
  if(e.target===$('#search')){
    if(e.key==='ArrowDown'||e.key==='ArrowUp'){e.preventDefault();moveSelection(e.key==='ArrowDown'?1:-1);}
    if(e.key==='Enter'){e.preventDefault();openResult(e.ctrlKey||e.metaKey?'new':e.altKey?'other':'here');}
  }
  if(e.key==='Tab'){
    const focusable=$$('#picker button:not(:disabled),#picker input').filter(el=>el.getClientRects().length);
    const index=focusable.indexOf(document.activeElement);
    if(e.shiftKey&&index===0){e.preventDefault();focusable.at(-1).focus();}
    else if(!e.shiftKey&&index===focusable.length-1){e.preventDefault();focusable[0].focus();}
  }
});
document.addEventListener('pointerdown',e=>{
  if(!$('#picker').open||$('#picker').contains(e.target)||$('#manager').open||!$('#app').contains(e.target))return;
  closePicker();e.preventDefault();e.stopPropagation();
  document.addEventListener('click',click=>{click.preventDefault();click.stopImmediatePropagation();},{capture:true,once:true});
},true);
reset();
