import { describe, expect, it } from "vitest";

import { displayPath, displayPathText, logicalPath } from "./nativePath";

/** `|` stands for a backslash, so expectations read like the screen. */
const win = (text: string) => text.replace(/\|/g, String.fromCharCode(92));

describe("native path presentation (UX-21)", () => {
  it("spells drive-rooted VPaths natively on Windows only", () => {
    expect(displayPath("/C/Users/me", "windows")).toBe(win("C:|Users|me"));
    expect(displayPath("/C", "windows")).toBe(win("C:|"));
    expect(displayPath("/C/", "windows")).toBe(win("C:|"));
    expect(displayPath("/C/out/", "windows")).toBe(win("C:|out|"));
    expect(displayPath("/D/a.zip/inner", "windows")).toBe(win("D:|a.zip|inner"));
    expect(displayPath(win("C:|Users"), "windows")).toBe(win("C:|Users"));
    expect(displayPath("/", "windows")).toBe("/");
    expect(displayPath("/remote/sftp/host/22/me", "windows")).toBe("/remote/sftp/host/22/me");
    expect(displayPath("/remote/smb/atheneum.local/MULTIMEDIA", "windows")).toBe(
      "\\\\atheneum.local\\MULTIMEDIA",
    );
    expect(displayPath("/remote/smb/atheneum.local/MULTIMEDIA/Movies", "windows")).toBe(
      "\\\\atheneum.local\\MULTIMEDIA\\Movies",
    );
    expect(logicalPath("\\\\atheneum.local\\MULTIMEDIA\\Movies", "windows")).toBe(
      "/remote/smb/atheneum.local/MULTIMEDIA/Movies",
    );
    expect(displayPath("/Cache/x", "windows")).toBe("/Cache/x");
    expect(displayPath("/C/Users/me", "posix")).toBe("/C/Users/me");
  });

  it("reads a typed native path back as the logical form on Windows", () => {
    expect(logicalPath(win("C:|Users|me"), "windows")).toBe("/C/Users/me");
    expect(logicalPath("c:/x/", "windows")).toBe("/C/x/");
    expect(logicalPath("C:", "windows")).toBe("/C");
    expect(logicalPath("/C/x", "windows")).toBe("/C/x");
    expect(logicalPath(win("C:|x"), "posix")).toBe(win("C:|x"));
  });

  it("rewrites drive paths embedded in core sentences", () => {
    expect(displayPathText("access denied: /C/Users/me/secret", "windows")).toBe(win("access denied: C:|Users|me|secret"));
    expect(displayPathText("`/C/Program Files/x` is not a usable folder path: gone", "windows"))
      .toBe(win("`C:|Program Files|x` is not a usable folder path: gone"));
    expect(displayPathText("cannot move /C/a b into /D/c.", "windows")).toBe(win("cannot move C:|a b into D:|c."));
    expect(displayPathText("Undo needs /C/x (the original) back", "windows")).toBe(win("Undo needs C:|x (the original) back"));
    expect(displayPathText("in /C/Copy (2)", "windows")).toBe(win("in C:|Copy (2)"));
    expect(displayPathText("open /C", "windows")).toBe(win("open C:|"));
    expect(displayPathText("and/or /remote/x", "windows")).toBe("and/or /remote/x");
    expect(displayPathText("access denied: /C/x", "posix")).toBe("access denied: /C/x");
  });
});

it("shows ordinary drive and UNC paths in labels and embedded Windows errors", () => {
  const local = win("||?|C:|two files|x.zip");
  const share = win("||?|UNC|server|share|y.zip");
  expect(displayPath(local, "windows")).toBe(win("C:|two files|x.zip"));
  expect(displayPath(share, "windows")).toBe(win("||server|share|y.zip"));
  expect(displayPathText(`From \`${local}\` to \`${share}\``, "windows"))
    .toBe(win("From `C:|two files|x.zip` to `||server|share|y.zip`"));
  expect(displayPath(local, "posix")).toBe(local);
  expect(displayPath(win("||?|Volume{123}|x"), "windows")).toBe(win("||?|Volume{123}|x"));
});
