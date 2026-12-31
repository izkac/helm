import { describe, it, expect, vi } from "vitest";
import { ClipboardController } from "./controller";
import { CoreCommandGateway } from "../coreCommandGateway";
const source = {source_id: 21, pane: "left" as const, tab: 2, generation: 8, fallback_index: null};
const destination = {pane:"right" as const, tab:3, path:"/destination"};
const exported = { ...source, cut_offer: 73, directory:"/source", entries:[{name:"a.txt",path:"/source/a.txt",os_path:"/source/a.txt"}] };
function deferred<T>() { let resolve!:(value:T)=>void; const promise=new Promise<T>(r=>{resolve=r}); return {promise,resolve}; }
function harness() {
 // Captures now go through `Command::Execute`, which answers with the chosen
 // set core resolved; imports still answer with the queued job.
 const send=vi.fn(async (command:unknown)=>("Execute" in (command as object)?{FileExport:exported}:{JobQueued:4}));
 const gateway=new CoreCommandGateway(send);
 const native={write:vi.fn(async()=>{}), read:vi.fn(async()=>({Offer:{lease:1,files:{paths:["/source/a.txt"],cut:true}}})),finish:vi.fn(async()=>{}),clear:vi.fn(async()=>{}),reconcile:vi.fn(async()=>false)};
 const message=vi.fn();
 const controller=new ClipboardController({gateway,native,message,accepted:vi.fn()});
 return {controller,gateway,send,native,message};
}
describe("native clipboard orchestration",()=>{
 it("captures the rendered source through the command that stages the offer, before an asynchronous write",async()=>{
  const h=harness();
  await h.controller.run("file.clipboard_cut",source,destination);
  // The COMMAND, not `Query::ExportFiles`: only the command stages the Cut
  // offer in core, which is what makes the source rows pending-cut
  // (`file-interchange`). A capture that only read left that state inert.
  expect(h.send).toHaveBeenCalledWith({Execute:{id:"file.clipboard_cut",args:{fallback_index:source.fallback_index}}});
  expect(h.native.write).toHaveBeenCalledWith({Files:{paths:["/source/a.txt"],cut:true}}, exported.cut_offer);
  // That one command and nothing else crossed the boundary: the capture is
  // not a read plus a command, and it submits no job of its own.
  expect(h.send).toHaveBeenCalledTimes(1);
 });
 it("addresses the row the capture names, not whichever row the cursor is on",async()=>{
  const h=harness();
  // A context menu opened over a row that is not the cursor's renders a source
  // carrying that row's index. Deliberately different from `source`'s, so a
  // controller that dropped the address — or hardcoded one — fails here.
  const addressed={...source,fallback_index:7};
  expect(addressed.fallback_index).not.toBe(source.fallback_index);
  await h.controller.run("file.clipboard_cut",addressed,destination);
  expect(h.send).toHaveBeenCalledWith({Execute:{id:"file.clipboard_cut",args:{fallback_index:addressed.fallback_index}}});
 });
 it("holds only clipboard busy while owner read is pending; concurrent Paste creates one queued job",async()=>{
  const h=harness(); const waiting=deferred<any>(); h.native.read.mockReturnValueOnce(waiting.promise);
  const first=h.controller.run("file.clipboard_paste",source,destination);
  await h.controller.run("file.clipboard_paste",source,destination);
  await h.gateway.dispatch({Navigate:{path:"/elsewhere"}});
  expect(h.send).toHaveBeenCalledWith({Navigate:{path:"/elsewhere"}});
  waiting.resolve({Offer:{lease:7,files:{paths:["/source/a.txt"],cut:true}}});
  await first;
  expect(h.native.read).toHaveBeenCalledTimes(1);
  expect(h.send.mock.calls.filter(([c])=>"ImportFiles" in (c as object))).toHaveLength(1);
  expect(h.send).toHaveBeenLastCalledWith({ImportFiles:{destination,sources:["/source/a.txt"],intent:"Move",conflict:"Ask",error:"Continue"}});
  expect(h.native.finish).toHaveBeenCalledWith(7,4);
 });
 it("empties the clipboard before core drops the Cut, needing no file or folder",async()=>{
  const h=harness(); const waiting=deferred<void>(); h.native.clear.mockReturnValueOnce(waiting.promise);
  const clearing=h.controller.run("clipboard.clear",null,null);
  expect(h.native.clear).toHaveBeenCalledTimes(1);
  expect(h.send).not.toHaveBeenCalled();
  waiting.resolve(); await clearing;
  expect(h.send.mock.calls.map(([command])=>(command as any).Execute.id)).toEqual(["clipboard.clear"]);
  expect(h.message).toHaveBeenLastCalledWith("Clipboard cleared.");
  expect(h.native.write).not.toHaveBeenCalled();
 });
 it("keeps the Cut and says why when the clipboard could not be cleared",async()=>{
  const h=harness(); h.native.clear.mockRejectedValueOnce("Clipboard is busy; try again");
  await h.controller.run("clipboard.clear",source,destination);
  expect(h.send).not.toHaveBeenCalled();
  expect(h.message.mock.calls).toEqual([["Clipboard is busy; try again"]]);
 });
 it("releases a refused import for retry and does not resume or resubmit a consumed Cut",async()=>{
  const h=harness(); h.send.mockRejectedValueOnce(new Error("Destination changed"));
  await h.controller.run("file.clipboard_paste",source,destination);
  expect(h.native.finish).toHaveBeenCalledWith(1,null);
  await h.controller.run("file.clipboard_paste",source,destination);
  expect(h.native.finish).toHaveBeenLastCalledWith(1,4);
  h.native.read.mockResolvedValueOnce({Consumed:{job:4}} as any);
  await h.controller.run("file.clipboard_paste",source,destination);
  expect(h.send).toHaveBeenCalledTimes(2);
  expect(h.message).toHaveBeenLastCalledWith(expect.stringContaining("Queue"));
 });
 it("writes exact chosen paths as native text and refuses missing rendered identity",async()=>{
  const h=harness(); await h.controller.run("file.copy_path",source,destination);
  expect(h.send).toHaveBeenCalledWith({Execute:{id:"file.copy_path",args:{fallback_index:source.fallback_index}}});
  expect(h.native.write).toHaveBeenCalledWith({Text:"/source/a.txt"});
  await h.controller.run("file.clipboard_copy",null,destination);
  // The refused run captured nothing at all: still the one command the
  // Copy Path above sent, and no second one for the missing identity.
  expect(h.send).toHaveBeenCalledTimes(1);
  expect(h.message).toHaveBeenLastCalledWith(expect.stringContaining("rendered"));
 });
});
