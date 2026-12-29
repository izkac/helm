import {expect,it,vi} from "vitest";
const {query,send}=vi.hoisted(()=>({query:vi.fn(),send:vi.fn(async()=>null)}));
vi.mock("../api",()=>({query}));
vi.mock("../coreCommandBridge",()=>({sendCoreCommand:send}));
import {ChordResolver} from "../keys/resolver";
import {claimsNativeDefault,routeKeyDown} from "../keys/keyboardRoute";
it("captures shell context before key resolution and bypasses Execute for native commands",async()=>{
 let resolve!:(value:unknown)=>void;
 query.mockReturnValueOnce(new Promise(r=>{resolve=r}));
 let source="A"; const landed:string[]=[];
 const resolver=new ChordResolver({captureShellAction:()=>{const captured=source;return async(id:string)=>{if(id!=="file.clipboard_copy")return false;landed.push(captured);return true;}}});
 const pending=resolver.feed({key:"c",ctrlKey:true,altKey:false,shiftKey:false});
 source="B";resolve({ChordResolution:{Command:{id:"file.clipboard_copy"}}});
 expect(await pending).toMatchObject({kind:"executed",id:"file.clipboard_copy"});
 expect(landed).toEqual(["A"]);expect(send).not.toHaveBeenCalled();
});
it("claims file clipboard defaults synchronously but leaves editable targets untouched",async()=>{
 for(const key of ["c","x","v"]) expect(claimsNativeDefault({key,ctrlKey:true,shiftKey:false,altKey:false})).toBe(true);
 const feed=vi.fn(); const preventDefault=vi.fn();
 for(const target of [{tagName:"INPUT"},{tagName:"SELECT"},{isContentEditable:true}]) {
  await routeKeyDown({key:"v",ctrlKey:true,altKey:false,shiftKey:false,target,preventDefault} as any,{feed} as any);
 }
 expect(feed).not.toHaveBeenCalled();expect(preventDefault).not.toHaveBeenCalled();
});
