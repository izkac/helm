import {mkdtemp, mkdir, readFile, readdir, writeFile} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {createHash} from "node:crypto";
import {execFile} from "node:child_process";
import {promisify} from "node:util";
import {PluginClient, TauriPage} from "@srsholmes/tauri-playwright";
import {expect, test} from "./fixtures.ts";
import {startDesktopWithFixture, stopDesktop, type RunningDesktop} from "./helpers/app.ts";
import type {SmokeFixture} from "./helpers/fixture.ts";
import {beginInAppDrag, dwellInAppDrag, moveInAppDragTo, dropInAppDrag, endInAppDrag, exactRowId} from "./helpers/drag.ts";
import {nativeDragInput, nativeExternalDragInput, nativeKeyInput, nativeWheelInput} from "./helpers/nativeInput.ts";
import {nativeClickSelector} from "./helpers/operations.ts";
import {startExternalDragSource, type ExternalDragSource} from "./helpers/externalDragSource.ts";
import {QUICKTHORN_PLAYWRIGHT_SOCKET} from "./helpers/socket.ts";

const control='[data-favorite-drop="control"]';
const entry='[data-favorite-entry="native-archive"][aria-disabled="false"]';
const dialog="dialog.transfer-request";
const input=dialog+' input[role="combobox"]';
let desktop:RunningDesktop|undefined, foreign:ExternalDragSource|undefined, restarted:PluginClient|undefined, page:TauriPage|undefined;
let out:string, fixture:SmokeFixture, destination:string, folder:string, payload:Buffer, records:Record<string,unknown>;
const sha=(bytes:Buffer)=>createHash("sha256").update(bytes).digest("hex");
const roles=["internal-move.bin","copy.bin","picker.bin","external.bin","decoy.bin"];

test.beforeEach(async ({}, info)=>{
  const isolation=await mkdtemp(join(tmpdir(),"quickthorn-favorite-native-"));
  out=process.env.QUICKTHORN_NATIVE_EVIDENCE || join(isolation,"evidence");
  await mkdir(out,{recursive:true});
  const root=join(isolation,"source");destination=join(isolation,"Archive");folder=join(root,"save-folder");
  await mkdir(folder,{recursive:true});await mkdir(destination);
  payload=Buffer.from(`native exact bytes\0${info.title}\n`);
  for (const [i,name] of roles.entries()) await writeFile(join(root,name),Buffer.concat([payload,Buffer.from(String(i))]));
  await writeFile(join(folder,"leaf.txt"),"saved folder child\n");
  const settingsFile=join(isolation,"settings.toml");
  const theme=info.title.includes("08 Daylight")?"light":info.title.includes("08 Night")?"night-quickthorn":"dark";
  await writeFile(settingsFile,`version = 1\n[ui]\ntheme = "${theme}"\nfirst_run_seen = true\n`);
  const segments=destination.split("/").filter(Boolean).map(value=>`{kind="text",value=${JSON.stringify(value)}}`).join(",");
  await writeFile(join(isolation,"hotlist.toml"),`version = 2\nrevision = 0\n[[favorite]]\nid="native-archive"\nname="Archive"\n[favorite.target]\nkind="local"\nsegments=[${segments}]\n`);
  fixture={root,isolation,settingsFile,entryNames:[...roles,"save-folder"]};
  records={title:info.title,isolation,destination,started:new Date().toISOString(),checks:[],captures:[]};
  desktop=await startDesktopWithFixture(fixture);
  records.desktopPid=desktop.process.pid;
  records.binary=desktop.binary;records.binarySha256=sha(await readFile(desktop.binary));
});
test.afterEach(async ({},info)=>{
  try {
    if(page){
      records.jobs=await jobs().catch(error=>({error:String(error)}));
      await page.screenshot({path:join(out,`${info.title.replace(/\W+/g,"-")}.png`)}).catch(()=>{});
      records.finalDom=await page.content().catch(()=>"");
      records.nativeKeys=JSON.parse(await page.evaluate<string>('JSON.stringify(window.__nativeAcceptanceKeys ?? [])').catch(()=>"[]"));
      records.nativeDragEvents=JSON.parse(await page.evaluate<string>('JSON.stringify(window.__nativeAcceptanceDrags ?? [])').catch(()=>"[]"));
    }
    records.foreignEvents=foreign?.events;
    records.destinationFiles=await readdir(destination);
    records.hotlist=await readFile(join(fixture.isolation,"hotlist.toml"),"utf8");
    records.status=info.status;records.errors=info.errors.map(error=>error.message);
    await writeFile(join(out,`${info.title.replace(/\W+/g,"-")}.json`),JSON.stringify(records,null,2)+"\n");
  } finally {
    if(page) await endInAppDrag(page).catch(()=>{});
    await foreign?.stop();foreign=undefined;
    restarted?.disconnect();restarted=undefined;
    if(desktop) await stopDesktop(desktop.process);desktop=undefined;page=undefined;
  }
});
async function ready(tauri:TauriPage){
  expect(tauri instanceof TauriPage).toBe(true);
  page=await tauri.waitForWindow(window=>window.label==="main",{timeout:30000});
  await page.waitForSelector('[data-testid="pane-left-rows"] .row',30000);
  await page.evaluate(`(() => { window.__nativeAcceptanceKeys=[];
    document.addEventListener("keydown",event=>window.__nativeAcceptanceKeys.push({key:event.key,trusted:event.isTrusted,target:event.target?.outerHTML,value:event.target?.value}),true);
  })()`);
  await page.evaluate('window.__TAURI__.event.listen("quickthorn-native-drag",event=>(window.__nativeAcceptanceDrags??=[]).push(event.payload)).then(()=>true)');
  return page;
}
async function jobs():Promise<Array<{state:string;failure_count:number;skipped:number}>>{
  const response=JSON.parse(await page!.evaluate<string>('window.__TAURI__.core.invoke("run_query",{query:"Jobs"}).then(JSON.stringify)'));
  expect(Array.isArray(response.Jobs),"actual Jobs wire shape").toBe(true);return response.Jobs;
}
async function noJobs(){expect(await jobs()).toEqual([]);expect(await readdir(destination)).toEqual([]);}
async function select(name:string,side:"left"|"right"="left"){
  const selector=`#${await exactRowId(page!,side,name)}`;
  await nativeClickSelector(page!,selector);
  await expect(page!.locator(selector)).toHaveClass(/row--cursor/);
  return selector;
}
async function request(operation:"Copy"|"Move",origin:string){
  await page!.waitForSelector(dialog,20000);
  await expect(page!.locator("#transfer-request-title")).toHaveText(operation);
  await expect(page!.locator(dialog+" .shell-overlay__hint").first()).toContainText(`Source: ${origin}`);
  await expect(page!.locator(input)).toHaveValue(destination+"/");
  await page!.waitForFunction(`!document.querySelector('${dialog} .shell-overlay__btn--primary')?.disabled`,20000);
  await noJobs();
}
async function confirm(name:string,move=false){
  const expected=await readFile(join(fixture.root,name));
  await nativeClickSelector(page!,dialog+" .shell-overlay__btn--primary");
  await page!.waitForFunction(`!document.querySelector(${JSON.stringify(dialog)})`,20000);
  await expect(async()=>{
    expect(await readFile(join(destination,name))).toEqual(expected);
    const actual=await jobs();expect(actual).toHaveLength(1);expect(actual[0]!.state).toBe("Completed");
    expect(actual[0]!.failure_count).toBe(0);expect(actual[0]!.skipped).toBe(0);
  }).toPass({timeout:30000});
  if(move) expect(await readdir(fixture.root)).not.toContain(name);
  else expect(await readFile(join(fixture.root,name))).toEqual(expected);
  expect(await readdir(destination)).toEqual([name]);
  records.domain={name,sha256:sha(expected),sourcePresent:!move,exactJobs:1};
}
async function spring(source:string,shift=false){
  await beginInAppDrag(page!,source,control);
  const timing=await dwellInAppDrag(page!,600);records.dwell=timing;
  expect(timing.elapsedMs).toBeGreaterThanOrEqual(timing.requestedMs);
  await page!.waitForSelector(entry,20000);
  await moveInAppDragTo(page!,entry,{shiftKey:shift});
  await expect(page!.locator(".favorite-drop-feedback")).toHaveText(`${shift?"Move":"Copy"} to Archive…`);
}

test("01 genuine internal Shift Move retains pane capture and waits for confirmation",async({tauriPage})=>{
  await ready(tauriPage);const source=await select(roles[0]!);
  try {
    await spring(source,true);
    await dropInAppDrag(page!,{shiftKey:true});
    await request("Move","left pane");
    await confirm(roles[0]!,true);
  } finally {await endInAppDrag(page!);}
});
test("02 helper stationary spring and early crossing use native feedback without writes",async({tauriPage})=>{
  await ready(tauriPage);const source=await select(roles[1]!);
  try {
    await beginInAppDrag(page!,source,control);
    await moveInAppDragTo(page!,'[data-testid="pane-left-rows"]');
    await dwellInAppDrag(page!,650);
    expect(await page!.locator('[data-favorite-drop="menu"]').count()).toBe(0);
    await endInAppDrag(page!);
    await spring(source);
    await endInAppDrag(page!);
    expect(await page!.locator('[data-favorite-drop="menu"]').count()).toBe(0);
    await noJobs();
  } finally {await endInAppDrag(page!);}
});
test("03 destination suggestion fills only then confirms exact copy bytes",async({tauriPage})=>{
  await ready(tauriPage);await select(roles[1]!);await nativeKeyInput({key:"F5"});
  await page!.waitForSelector(input,20000);await page!.locator(input).fill("archive");
  await page!.waitForSelector('[aria-label="Favorite destinations"] [aria-disabled="false"]',20000);
  await nativeKeyInput({key:"Down"});await nativeKeyInput({key:"Return"});
  await request("Copy","left pane");
  await expect(page!.locator("#transfer-request-meaning")).toHaveText("Directory: items keep their original names.");
  await confirm(roles[1]!);
});
test("04 literal Enter preserves archive and rename text with ordinary refusal and no job",async({tauriPage})=>{
  await ready(tauriPage);await select(roles[1]!);await nativeKeyInput({key:"F5"});await page!.waitForSelector(input,20000);
  for(const literal of ["archive","report-v2.docx"]){
    await page!.locator(input).fill(literal);
    if(literal==="archive")await page!.waitForSelector('[aria-label="Favorite destinations"] [aria-disabled="false"]',20000);
    await nativeKeyInput({key:"Return"});
    const key=JSON.parse(await page!.evaluate<string>('JSON.stringify(window.__nativeAcceptanceKeys.at(-1))'));
    expect(key.key).toBe("Enter");expect(key.trusted).toBe(true);expect(key.value).toBe(literal);
    expect(key.target).toContain('role="combobox"');
    await expect(page!.locator(input)).toHaveValue(literal);
    await expect(page!.locator("#transfer-request-refusal")).toContainText("Enter a full path");
    await noJobs();expect(await readFile(join(fixture.root,roles[1]!))).toEqual(Buffer.concat([payload,Buffer.from("1")]));
  }
});
async function picker(operation:"Copy"|"Move"){
  await nativeClickSelector(page!,'[data-testid="pane-right-favorites"]');
  await page!.waitForSelector('[data-testid="favorites-search"]:not(:disabled)',20000);
  await page!.getByTestId("favorites-search").fill("archive");
  await page!.waitForFunction('document.querySelector("#favorites-results [aria-selected=true]")?.textContent.includes("Archive")',20000);
  await nativeClickSelector(page!,'[aria-label="More folder actions"]');
  await activatePickerAction(operation);
  await request(operation,"right pane");
}
async function activatePickerAction(operation:"Copy"|"Move"){
  const action=page!.locator('[aria-label="Folder actions"] button').filter({hasText:`${operation} selection here`});
  await expect(action).toHaveText(new RegExp(`^${operation} selection here`));
  await expect(async()=>{
    const reason=await page!.evaluate<string|null>('document.querySelector("#picker-transfer-reason")?.textContent ?? null');
    expect(await action.isEnabled(),`${operation} is not offered: ${reason}`).toBe(true);
  }).toPass({timeout:20000,intervals:[50,100]});
  const box=await action.boundingBox();if(!box)throw Error("The chosen picker action is not visible");
  records.pickerAction={operation,box,text:await action.textContent()};
  const scale=await page!.evaluate<number>("window.devicePixelRatio");
  await nativeDragInput({phase:"click",target:[box.x+box.width/2,box.y+box.height/2],scale});
}
for(const operation of ["Copy","Move"] as const)test(`05 picker ${operation} uses inactive invoking right pane and cancel returns unchanged`,async({tauriPage})=>{
  await ready(tauriPage);await select(roles[2]!,"right");await select(roles[4]!,"left");
  await picker(operation);
  await nativeClickSelector(page!,dialog+" .transfer-request__action-buttons .shell-overlay__btn:not(.shell-overlay__btn--primary)");
  await page!.waitForFunction(`!document.querySelector(${JSON.stringify(dialog)})`,20000);
  await page!.waitForFunction('document.activeElement === document.querySelector("[data-testid=favorites-search]")',20000);
  records.cancelReturnedSearchFocus=true;
  await expect(page!.getByTestId("favorites-search")).toHaveValue("archive");
  await expect(page!.locator('#favorites-results [aria-selected="true"] .favorites-picker__line-name')).toHaveText("Archive");
  await noJobs();
  // The picker retained its Open menu and invoking pane after cancellation.
  await nativeKeyInput({key:operation==="Copy"?"F5":"F6"});
  const key=JSON.parse(await page!.evaluate<string>('JSON.stringify(window.__nativeAcceptanceKeys.at(-1))'));
  expect(key.key).toBe(operation==="Copy"?"F5":"F6");expect(key.trusted).toBe(true);
  await request(operation,"right pane");await confirm(roles[2]!,operation==="Move");
  await page!.waitForFunction('document.activeElement?.closest("[data-testid=pane-right]") != null',20000);
  await expect(page!.getByTestId("pane-right")).toHaveAttribute("data-active","true");
  expect(await readFile(join(fixture.root,roles[4]!))).toEqual(Buffer.concat([payload,Buffer.from("4")]));
});
test("05 picker Copy works while the active pane shows another folder",async({tauriPage})=>{
  await ready(tauriPage);await select(roles[2]!,"right");
  await select("save-folder","left");await nativeKeyInput({key:"Return"});
  await select("leaf.txt","left");
  await picker("Copy");await confirm(roles[2]!);
});
for(const cancel of [false,true])test(`06 foreign Shift drop ${cancel?"cancel":"confirm"} uses nondeleting copy handshake`,async({tauriPage})=>{
  await ready(tauriPage);
  foreign=await startExternalDragSource([join(fixture.root,roles[3]!)],[1320,700,240,160]);
  const geometry=JSON.parse(await page!.evaluate<string>(`JSON.stringify((()=>{const r=document.querySelector('${control}').getBoundingClientRect();return {target:[r.left+r.width/2,r.top+r.height/2],scale:window.devicePixelRatio}})())`));
  try {
    await nativeExternalDragInput({sourcePid:foreign.pid,source:[60,60],...geometry,shiftKey:true});
    records.dwell=await nativeDragInput({phase:"dwell",durationMs:600});
    await page!.waitForSelector(entry,20000);
    const target=JSON.parse(await page!.evaluate<string>(`JSON.stringify((()=>{const r=document.querySelector('${entry}').getBoundingClientRect();return {target:[r.left+r.width/2,r.top+r.height/2],scale:window.devicePixelRatio}})())`));
    await nativeDragInput({phase:"waypoint",...target,shiftKey:true});
    await expect(page!.locator(".favorite-drop-feedback")).toHaveText("Copy to Archive…");
    await nativeDragInput({phase:"drop",...target,shiftKey:true});
    await request("Copy","dropped items");
    await expect(async()=>{expect(foreign!.events.some(event=>event.event==="end")).toBe(true);}).toPass({timeout:15000});
    expect(foreign.events.filter(event=>event.event==="data-delete")).toEqual([]);
    expect(foreign.events.find(event=>event.event==="end")?.action).toBe("copy");
    expect(foreign.events.some(event=>event.event==="data-get")).toBe(true);
    if(cancel){await nativeClickSelector(page!,dialog+" .transfer-request__action-buttons .shell-overlay__btn:not(.shell-overlay__btn--primary)");await noJobs();}
    else await confirm(roles[3]!);
    expect(await readFile(join(fixture.root,roles[3]!))).toEqual(Buffer.concat([payload,Buffer.from("3")]));
  } finally {await nativeDragInput({phase:"end"});}
});
test("07 single folder offer persists once across complete process restart",async({tauriPage})=>{
  await ready(tauriPage);const source=await select("save-folder");
  const initialStore=await readFile(join(fixture.isolation,"hotlist.toml"),"utf8");
  await beginInAppDrag(page!,source,control);await dropInAppDrag(page!);
  await page!.waitForSelector('[data-testid="dropped-favorite-offer"]',20000);
  await expect(page!.locator("#dropped-favorite-title")).toHaveText("Save folder as favorite?");
  await nativeKeyInput({key:"Escape"});
  expect(await readFile(join(fixture.isolation,"hotlist.toml"),"utf8")).toBe(initialStore);await noJobs();
  await beginInAppDrag(page!,source,control);await dropInAppDrag(page!);
  await page!.waitForSelector('[data-testid="dropped-favorite-offer"] .shell-overlay__btn--primary:not(:disabled)',20000);
  await nativeKeyInput({key:"Return"});
  await expect(page!.locator("#dropped-favorite-title")).toHaveText("Saved to favorites");
  const savedStore=await readFile(join(fixture.isolation,"hotlist.toml"),"utf8");
  expect((savedStore.match(/\[\[favorite\]\]/g)??[])).toHaveLength(2);
  expect(savedStore).toContain('name = "save-folder"');
  const oldPid=desktop!.process.pid;await stopDesktop(desktop!.process);desktop=await startDesktopWithFixture(fixture);
  expect(desktop.process.pid).not.toBe(oldPid);
  restarted=new PluginClient(QUICKTHORN_PLAYWRIGHT_SOCKET);await restarted.connect();
  await ready(new TauriPage(restarted));
  await nativeKeyInput({key:"d",ctrlKey:true});
  await page!.waitForSelector('[data-testid="favorites-search"]:not(:disabled)',20000);
  await page!.getByTestId("favorites-search").fill("save-folder");
  await page!.waitForFunction('document.querySelector("#favorites-results")?.textContent.includes("save-folder")',20000);
  expect(await readFile(join(fixture.isolation,"hotlist.toml"),"utf8")).toBe(savedStore);
  // The first Escape clears the search text, the second closes the picker.
  await nativeKeyInput({key:"Escape"});await nativeKeyInput({key:"Escape"});
  await expect(page!.getByTestId("favorites-picker")).toHaveCount(0);
  const folderRow=await select("save-folder");await beginInAppDrag(page!,folderRow,control);await dropInAppDrag(page!);
  await page!.waitForSelector('[data-testid="favorites-manager"]',20000);
  expect(await readFile(join(fixture.isolation,"hotlist.toml"),"utf8")).toBe(savedStore);
  expect(await readFile(join(folder,"leaf.txt"),"utf8")).toBe("saved folder child\n");await noJobs();
  records.restart={oldPid,newPid:desktop.process.pid,store:savedStore};
});

for(const theme of ["Daylight","Night"] as const)for(const [width,height]of [[1280,800],[1024,768]])
test(`08 ${theme} ${width}x${height} five raw surfaces before human acceptance`,async({tauriPage})=>{
  test.setTimeout(180000);await ready(tauriPage);
  const run=promisify(execFile);
  const windows=(await run("wmctrl",["-lp"])).stdout.split("\n").map(line=>line.trim().split(/\s+/));
  const wid=windows.find(parts=>parts[2]===String(desktop!.process.pid))?.[0];
  expect(wid,"exact fixture WM window").toBeTruthy();
  await run("wmctrl",["-i","-r",wid!,"-b","remove,maximized_vert,maximized_horz"]);
  await run("wmctrl",["-i","-r",wid!,"-e",`0,40,40,${width},${height}`]);
  await page!.waitForFunction(`innerWidth===${width} && innerHeight===${height}`,10000);
  await expect(page!.locator("html")).toHaveAttribute("data-theme",theme==="Daylight"?"light":"night-quickthorn");
  async function capture(surface:string,selector:string){
    const geometry=JSON.parse(await page!.evaluate<string>(`JSON.stringify((()=>{
      const e=document.querySelector(${JSON.stringify(selector)}),r=e.getBoundingClientRect();
      return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height,scrollWidth:e.scrollWidth,clientWidth:e.clientWidth,viewport:[innerWidth,innerHeight],theme:document.documentElement.dataset.theme};
    })())`));
    expect(geometry.left).toBeGreaterThanOrEqual(0);expect(geometry.top).toBeGreaterThanOrEqual(0);
    expect(geometry.right).toBeLessThanOrEqual(width!);expect(geometry.bottom).toBeLessThanOrEqual(height!);
    expect(geometry.scrollWidth).toBeLessThanOrEqual(geometry.clientWidth);
    const file=`${theme}-${width}x${height}-${surface}.png`;
    await page!.screenshot({path:join(out,file)});
    (records.captures as unknown[]).push({file,surface,geometry});
    if(surface==="picker-actions"){
      const menu=JSON.parse(await page!.evaluate<string>(`JSON.stringify((()=>{
        const menu=document.querySelector('[aria-label="Folder actions"]');
        const r=menu.getBoundingClientRect();
        const actions=Array.from(menu.querySelectorAll("button")).slice(0,2).map(button=>{
          const b=button.getBoundingClientRect(),hit=document.elementFromPoint(b.left+b.width/2,b.top+b.height/2);
          return {text:button.textContent,left:b.left,top:b.top,right:b.right,bottom:b.bottom,hitAtCenter:!!hit&&button.contains(hit),disabled:button.disabled};
        });
        return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,scrollTop:menu.scrollTop,scrollHeight:menu.scrollHeight,clientHeight:menu.clientHeight,actions};
      })())`));
      records.pickerMenu=menu;
      expect(menu.left,"picker Open menu must be within the viewport").toBeGreaterThanOrEqual(0);
      expect(menu.top,"picker Open menu must be within the viewport").toBeGreaterThanOrEqual(0);
      expect(menu.right).toBeLessThanOrEqual(width!);expect(menu.bottom).toBeLessThanOrEqual(height!);
      for(const [index,operation]of ["Copy","Move"].entries()){
        const action=menu.actions[index];expect(action.text).toMatch(new RegExp(`^${operation} selection here`));
        expect(action.top,`${operation} action must be on-screen`).toBeGreaterThanOrEqual(0);
        expect(action.bottom).toBeLessThanOrEqual(height!);
        expect(action.disabled).toBe(false);
        expect(action.hitAtCenter,`${operation} action must receive actual pointer input without clipping`).toBe(true);
      }
      expect(menu.scrollHeight,"the bounded menu must retain its overflowing actions").toBeGreaterThan(menu.clientHeight);
      const target:[number,number]=[(menu.left+menu.right)/2,(menu.top+menu.bottom)/2];
      const scale=await page!.evaluate<number>("window.devicePixelRatio");
      await nativeWheelInput({target,direction:"down",ticks:12,scale});
      await page!.waitForFunction('document.querySelector("[aria-label=\\"Folder actions\\"]").scrollTop > 0',10000);
      const scrolled=JSON.parse(await page!.evaluate<string>(`JSON.stringify((()=>{
        const menu=document.querySelector('[aria-label="Folder actions"]'),button=menu.querySelector(':scope > button:last-child');
        const r=button.getBoundingClientRect(),hit=document.elementFromPoint(r.left+r.width/2,r.top+r.height/2);
        return {scrollTop:menu.scrollTop,text:button.textContent,hitAtCenter:!!hit&&button.contains(hit)};
      })())`));
      records.pickerMenuScroll=scrolled;
      expect(scrolled.scrollTop).toBeGreaterThan(0);expect(scrolled.text).toBe("Reload favorites");
      expect(scrolled.hitAtCenter,"the last menu action must be reachable with real wheel input").toBe(true);
      await nativeWheelInput({target,direction:"up",ticks:12,scale});
      await page!.waitForFunction('document.querySelector("[aria-label=\\"Folder actions\\"]").scrollTop === 0',10000);
    }
    if(surface==="picker-stacked-request"){
      const stack=JSON.parse(await page!.evaluate<string>(`JSON.stringify((()=>{
        const picker=document.querySelector('[data-testid="favorites-picker"]');
        const request=document.querySelector('dialog.transfer-request');
        const button=request.querySelector('.shell-overlay__btn--primary'),r=button.getBoundingClientRect();
        const hit=document.elementFromPoint(r.left+r.width/2,r.top+r.height/2);
        return {pickerOpen:picker.open,requestOpen:request.open,buttonDisabled:button.disabled,confirmHitAtCenter:!!hit&&button.contains(hit),activeElement:document.activeElement?.outerHTML};
      })())`));
      records.stackedRequest=stack;
      expect(stack.pickerOpen).toBe(true);expect(stack.requestOpen).toBe(true);
      expect(stack.buttonDisabled).toBe(false);expect(stack.confirmHitAtCenter).toBe(true);
    }
  }
  await select(roles[1]!);await nativeKeyInput({key:"F5"});await page!.waitForSelector(input,20000);
  await page!.locator(input).fill("archive");await page!.waitForSelector('[aria-label="Favorite destinations"] [aria-disabled="false"]',20000);
  await capture("destination-suggestions",dialog);
  await nativeClickSelector(page!,dialog+" .transfer-request__action-buttons .shell-overlay__btn:not(.shell-overlay__btn--primary)");
  await nativeKeyInput({key:"d",ctrlKey:true});await page!.waitForSelector('[data-testid="favorites-search"]:not(:disabled)',20000);
  await page!.getByTestId("favorites-search").fill("archive");
  await page!.waitForFunction('document.querySelector("#favorites-results [aria-selected=true]")?.textContent.includes("Archive")',20000);
  await nativeClickSelector(page!,'[aria-label="More folder actions"]');
  await capture("picker-actions",'[data-testid="favorites-picker"]');
  await activatePickerAction("Copy");await request("Copy","left pane");
  await expect(page!.getByTestId("favorites-picker")).toBeVisible();
  await capture("picker-stacked-request",dialog);
  await nativeClickSelector(page!,dialog+" .transfer-request__action-buttons .shell-overlay__btn:not(.shell-overlay__btn--primary)");
  await page!.waitForFunction(`!document.querySelector(${JSON.stringify(dialog)})`,20000);
  // One Escape each for the actions menu, the search text and the picker.
  for(let step=0;step<3;step+=1){await nativeKeyInput({key:"Escape"});await new Promise(resolve=>setTimeout(resolve,150));}
  await page!.waitForFunction("!document.querySelector('[data-testid=\"favorites-picker\"]')",20000);
  const source=await select(roles[1]!);
  try{await spring(source);await capture("spring-drop-menu",'[data-favorite-drop="menu"]');}finally{await endInAppDrag(page!);}
  const folderRow=await select("save-folder");await beginInAppDrag(page!,folderRow,control);await dropInAppDrag(page!);
  await page!.waitForSelector('[data-testid="dropped-favorite-offer"] .shell-overlay__btn--primary:not(:disabled)',20000);
  await capture("save-folder-offer",'[data-testid="dropped-favorite-offer"]');
  await nativeKeyInput({key:"Escape"});await noJobs();
});
