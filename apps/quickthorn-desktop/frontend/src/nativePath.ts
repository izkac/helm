/**
 * The one presentation formatter for paths a user reads (UX-21).
 *
 * Core addresses local folders by logical VPath on every OS: a Windows drive
 * is its first segment (`/C/Users/me`). That form stays the identity in
 * command arguments, `data-*` attributes and test ids; what a person reads on
 * Windows is the native spelling (`C:\Users\me`). Paths that are not
 * drive-rooted (remote mounts, `/`) are shown unchanged.
 *
 * The host is the webview's own: WebView2 identifies as "Windows NT". Under
 * vitest (Node or jsdom) that marker is absent, so tests see the logical form
 * unless they pass a host explicitly.
 */

export type PathHost = "windows" | "posix";

export function pathHost(): PathHost {
  return typeof navigator !== "undefined" && /Windows NT/.test(navigator.userAgent ?? "") ? "windows" : "posix";
}

const DRIVE = /^\/([A-Z])(?=\/|$)/;
const REMOTE_SMB = /^\/remote\/smb\/([^/]+)\/([^/]+)(\/.*)?$/;

// Drive and UNC paths have ordinary display spellings. Other namespaces
// (for example Volume{GUID}) need their prefix to remain meaningful.
function displayWindowsPrefixes(text: string): string {
  return text
    .replace(/\\\\\?\\UNC\\/gi, "\\\\")
    .replace(/\\\\\?\\(?=[a-z]:\\)/gi, "");
}

/**
 * `/C/Users/me` → `C:\Users\me` and `/remote/smb/host/share/dir` →
 * `\\host\share\dir` on Windows; anything else unchanged. A trailing separator
 * is kept (`/C/out/` → `C:\out\`): in an editable destination it means "into
 * this folder".
 */
export function displayPath(path: string, host: PathHost = pathHost()): string {
  if (host !== "windows") return path;
  const smb = REMOTE_SMB.exec(path);
  if (smb != null) {
    const rest = (smb[3] ?? "").replace(/\/+/g, "/").replace(/\//g, "\\");
    return `\\\\${smb[1]}\\${smb[2]}${rest}`;
  }
  const drive = DRIVE.exec(path);
  if (drive == null) return displayWindowsPrefixes(path);
  const rest = path.slice(2).replace(/\/+/g, "/").replace(/\//g, "\\");
  return `${drive[1]}:${rest === "" ? "\\" : rest}`;
}

/** A breadcrumb's text: a drive crumb (`/C`) reads `C:` on Windows. */
export function crumbLabel(crumb: { label: string; target: string }, host: PathHost = pathHost()): string {
  return host === "windows" && DRIVE.test(crumb.target) && crumb.target.length === 2 ? `${crumb.label}:` : crumb.label;
}

/**
 * The inverse, for a field that only takes logical paths: on Windows
 * `C:\Users\me` (or `C:/Users/me`) → `/C/Users/me` and
 * `\\host\share\dir` → `/remote/smb/host/share/dir`; anything else unchanged.
 */
export function logicalPath(text: string, host: PathHost = pathHost()): string {
  if (host !== "windows") return text;
  const unc = /^\\\\([^\\/]+)\\([^\\/]+)([\\/].*)?$/.exec(text);
  if (unc != null) {
    const rest = (unc[3] ?? "").replace(/\\/g, "/").replace(/\/+$/, "");
    return `/remote/smb/${unc[1]}/${unc[2]}${rest}`;
  }
  const drive = /^([A-Za-z]):(?=[\\/]|$)/.exec(text);
  if (drive == null) return text;
  return `/${drive[1]!.toUpperCase()}${text.slice(2).replace(/\\/g, "/")}`;
}

/**
 * Rewrite the drive-rooted VPaths a core-built sentence embeds ("access
 * denied: /C/x", "`/C/a b` is not a usable folder path"). A path runs to a
 * character Windows forbids in names (so a backtick, quote or `: ` ends it),
 * to the start of the next drive path, or to the end of the text.
 */
export function displayPathText(text: string, host: PathHost = pathHost()): string {
  if (host !== "windows") return text;
  return displayWindowsPrefixes(text).replace(
    /(^|[\s`'"([{=,;])(\/[A-Z](?:\/(?:(?!\s\/[A-Z](?:\/|$))[^`"<>|*?:\n])*)?)(?=$|[^\w/])/g,
    (_match, lead: string, body: string) => {
      const trailing = /[\s.,;]+$/.exec(body)?.[0] ?? "";
      let path = body.slice(0, body.length - trailing.length);
      let tail = trailing;
      // A closing parenthesis belongs to the sentence unless the path opened one.
      while (path.endsWith(")") && (path.match(/\(/g)?.length ?? 0) < (path.match(/\)/g)?.length ?? 0)) {
        path = path.slice(0, -1);
        tail = ")" + tail;
      }
      return lead + displayPath(path, host) + tail;
    },
  );
}
