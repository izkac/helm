import { createSignal } from "solid-js";
import type { IconSet, UiSettingsSnapshot } from "../generated/api";

export type IconOptions = Required<Pick<UiSettingsSnapshot,
  "file_icon_set" | "toolbar_icon_set" | "native_app_icons" | "folder_color" | "icon_pack">>;

export const iconDefaults: IconOptions = {
  file_icon_set: "outline", toolbar_icon_set: "outline", native_app_icons: true, folder_color: "", icon_pack: {},
};

export function iconOptions(ui: UiSettingsSnapshot): IconOptions {
  return {
    file_icon_set: ui.file_icon_set ?? "outline",
    toolbar_icon_set: ui.toolbar_icon_set ?? "outline",
    native_app_icons: ui.native_app_icons ?? true,
    folder_color: ui.folder_color ?? "",
    icon_pack: ui.icon_pack ?? {},
  };
}

export const [icons, applyIcons] = createSignal<IconOptions>(iconDefaults);
export const setNames: Record<IconSet, string> = {
  outline: "Outline", linea: "Linea", offset: "Offset", prism: "Prism",
  solid: "Solid", system: "System", imported: "Imported",
};

export const roleColors = {
  folder: "orange", file: "muted", image: "teal", pdf: "red", archive: "purple",
  code: "blue", audio: "pink", video: "purple", text: "muted", document: "blue",
  sheet: "green", database: "teal", application: "blue", font: "orange", slides: "orange",
};
export type FileRole = keyof typeof roleColors;

const extensions: Partial<Record<FileRole, string>> = {
  image: "png jpg jpeg gif webp svg avif bmp ico tiff tif heic heif raw psd ai dng cr2 jxl",
  pdf: "pdf",
  archive: "zip gz bz2 xz tar 7z rar zst cab iso dmg tgz lz lzh jar",
  code: "rs js jsx ts tsx mjs cjs json toml yaml yml xml html css scss py sh bash c h cpp hpp go java rb php sql cs pas swift kt vue svelte lua ps1 bat cmd ini conf",
  audio: "mp3 wav flac ogg m4a aac opus wma mid aiff",
  video: "mp4 webm mov mkv avi m4v mpg mpeg wmv flv",
  text: "txt md markdown log rst rtf tex",
  document: "doc docx docm odt pages epub",
  sheet: "csv tsv xls xlsx xlsm ods numbers",
  database: "db sqlite sqlite3 mdb accdb dbf",
  application: "exe msi com app desktop lnk scr apk dll bin",
  font: "ttf otf woff woff2 eot",
  slides: "ppt pptx pptm odp key",
};
const roleByExt = new Map<string, FileRole>();
for (const role of Object.keys(extensions) as FileRole[]) {
  for (const ext of extensions[role]!.split(" ")) roleByExt.set(ext, role);
}

export function fileRole(key: string): FileRole {
  return key === "/directory" ? "folder" : roleByExt.get(key) ?? "file";
}

export const MAX_PACK_BYTES = 32768;

// Mirror the core's restricted 64 x 64 geometry format so invalid artwork
// never reaches the preview. Rendering only sets an SVG path's d attribute.
const pathArity = new Map([["M",2],["L",2],["H",1],["V",1],["Q",4],["C",6],["Z",0]]);

function validPath(path: unknown): path is string {
  if (typeof path !== "string" || path.length > 1024 || !path.startsWith("M ")) return false;
  const tokens = path.split(/[ \t\n\r\f]+/);
  if (!tokens.at(-1)) tokens.pop();
  let drawn = false;
  for (let i = 0; i < tokens.length;) {
    const cmd = tokens[i++]!;
    const count = pathArity.get(cmd);
    if (count === undefined) return false;
    if (cmd !== "M" && cmd !== "Z") drawn = true;
    for (let j = 0; j < count; j++) {
      const arg = tokens[i++];
      if (!arg || !/^\d+$/.test(arg) || Number(arg) > 64) return false;
    }
  }
  return drawn;
}

export function parsePack(text: string): Record<string, string> {
  let data: unknown;
  try { data = JSON.parse(text); }
  catch { throw new Error("Choose a JSON file containing file roles and SVG paths."); }
  if (!data || typeof data !== "object" || Array.isArray(data) || !Object.keys(data).length) {
    throw new Error("Include at least one file role, such as folder or image.");
  }
  const pack: Record<string, string> = {};
  for (const [role, path] of Object.entries(data)) {
    if (!Object.hasOwn(roleColors, role)) throw new Error("Unknown icon role. Use a role listed under the pack example.");
    if (!validPath(path)) throw new Error("Check the " + role + " path. Use space-separated M, L, H, V, Q, C or Z and whole numbers from 0 to 64 (up to 1,024 characters).");
    pack[role] = path;
  }
  return pack;
}
