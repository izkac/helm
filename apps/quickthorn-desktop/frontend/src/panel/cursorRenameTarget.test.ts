import { expect, it, vi } from "vitest";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { WindowResult } from "../generated/api";
import { readCursorRenameTarget } from "./cursorRenameTarget";

const status: WindowResult = {source_id:7,generation:2,complete:true,enumeration_phase:"Complete",total:3,cursor_index:2,rows:[]};
const row = {name:"clicked.txt",is_dir:false,is_hidden:false,is_symlink:false,selected:false,size:1,entry_token:"same-object"};

it("reads the actual core cursor after a queued click, without consulting rendered rows", async () => {
  let release!: () => void;
  let index = 1;
  const gateway = new CoreCommandGateway(async () => { await new Promise<void>(resolve => {release=resolve;}); index=2; return null; });
  const click = gateway.execute("cursor.to",{index:2});
  const read = vi.fn(async (_offset:number,len:number) => ({...status,cursor_index:index,rows:len ? [row] : []}));
  const pending = gateway.capture(() => readCursorRenameTarget("left",3,read,()=>true));
  await vi.waitFor(()=>expect(release).toBeTypeOf("function"));
  expect(read).not.toHaveBeenCalled();
  release(); await click;
  expect(await pending).toMatchObject({index:2,name:"clicked.txt",entry_token:"same-object"});
  expect(read.mock.calls).toEqual([[0,0],[2,1]]);
});

it.each([
  {source_id:8}, {generation:3}, {cursor_index:1}, {rows:[]},
])("refuses a changed cursor/source/view instead of retargeting (%j)", async change => {
  const read=vi.fn().mockResolvedValueOnce(status).mockResolvedValueOnce({...status,rows:[row],...change});
  expect(await readCursorRenameTarget("left",3,read,()=>true)).toBeNull();
});

it("does not open after the originating tab or pane changes", async () => {
  let current=true;
  const read=vi.fn(async()=>{current=false;return status;});
  expect(await readCursorRenameTarget("left",3,read,()=>current)).toBeNull();
  expect(read).toHaveBeenCalledTimes(1);
});
