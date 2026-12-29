import { expect, it } from "vitest";
import { CoreCommandGateway } from "./coreCommandGateway";
it("6.2 folders.cancel reaches the native sender while an explicit activation is still awaiting its first reply", async () => {
  const ids: string[] = []; let release!: () => void;
  const gateway = new CoreCommandGateway(async command => {
    if (typeof command === "string" || !("Execute" in command)) return null;
    ids.push(command.Execute.id);
    if (command.Execute.id === "folders.open") await new Promise<void>(resolve => { release = resolve; });
    return null;
  });
  const open = gateway.execute("folders.open", { intent: "owned" }); await Promise.resolve(); await Promise.resolve();
  const cancel = gateway.execute("folders.cancel", { intent: "owned" }); await Promise.resolve(); await Promise.resolve();
  const beforeRelease = [...ids]; release(); await Promise.all([open, cancel]);
  expect(beforeRelease).toEqual(["folders.open", "folders.cancel"]);
});
