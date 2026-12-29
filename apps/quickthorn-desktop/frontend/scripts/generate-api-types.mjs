/**
 * Generate the frontend's API types from `quickthorn-api`'s own schema snapshot.
 *
 * # Why generate rather than hand-write
 *
 * The frontend has to name `Command`, `Query`, `QueryResult` and friends. Typed
 * by hand, those declarations are a second, unversioned copy of the wire
 * contract — and the failure mode is silent: the Rust side changes a field, the
 * snapshot guard in `quickthorn-api` catches it there, and the TypeScript keeps
 * compiling against a shape that no longer exists. The first symptom is a
 * runtime `undefined` in a file panel.
 *
 * So the types come from `crates/quickthorn-api/src/snapshots/…​.snap` — the exact
 * artefact the Rust snapshot test already guards. Changing the API without
 * updating that snapshot fails `cargo test`; changing the snapshot reshapes
 * these types, and the frontend stops compiling until it agrees. Drift becomes
 * a build failure at both ends instead of a bug at neither.
 *
 * # Why the output is generated, never committed
 *
 * The generated file is gitignored and rebuilt on every `build`/`dev`/
 * `typecheck`. A committed copy could be stale, and a stale copy is exactly the
 * thing this script exists to prevent. It also keeps CI's "no test wrote into
 * the working tree" gate honest — a generated artefact inside the repo would
 * dirty the tree on every build.
 */
import { readFile, writeFile, mkdir } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { compile } from "json-schema-to-typescript";

const here = dirname(fileURLToPath(import.meta.url));
const SNAPSHOT = resolve(
  here,
  "../../../../crates/quickthorn-api/src/snapshots/quickthorn_api__tests__public_api_schema_snapshot.snap",
);
const OUTPUT = resolve(here, "../src/generated/api.ts");

/**
 * Strip `insta`'s YAML front matter and return the JSON Schema body.
 *
 * The snapshot is `---`, a few metadata lines, `---`, then the schema. Parsing
 * by locating the second `---` rather than by counting lines: insta has added
 * metadata fields before, and a line count would silently take the wrong slice
 * and fail somewhere far from the cause.
 *
 * Line endings are normalised first: Windows checkouts with `core.autocrlf`
 * turn the committed LF snapshot into CRLF, and a literal `\n---\n` search
 * then rejects a perfectly valid file. That is how CI on windows-latest
 * failed the frontend build on the 3A-ii push.
 */
function stripInstaHeader(text) {
  const normalised = text.replace(/\r\n/g, "\n");
  const marker = "\n---\n";
  const end = normalised.indexOf(marker, normalised.startsWith("---\n") ? 1 : 0);
  if (!normalised.startsWith("---\n") || end === -1) {
    throw new Error(
      `${SNAPSHOT} does not look like an insta snapshot (expected YAML front matter). ` +
        `If the snapshot format changed, this script must change with it.`,
    );
  }
  return normalised.slice(end + marker.length);
}

const raw = await readFile(SNAPSHOT, "utf8").catch((err) => {
  throw new Error(
    `cannot read the quickthorn-api schema snapshot at ${SNAPSHOT}: ${err.message}\n` +
      `The frontend's types are generated from it; without it there is nothing to generate.`,
  );
});

const schema = JSON.parse(stripInstaHeader(raw));

const ts = await compile(schema, "PublicApiSurface", {
  bannerComment: `/* eslint-disable */
/**
 * GENERATED — do not edit, and do not commit.
 *
 * Source: crates/quickthorn-api/src/snapshots/quickthorn_api__tests__public_api_schema_snapshot.snap
 * Regenerate: npm run generate:api
 *
 * This file is the wire contract as quickthorn-api defines it. If it disagrees with
 * the Rust side, the Rust snapshot test fails first — that is the point.
 */`,
  additionalProperties: false,
  declareExternallyReferenced: true,
  unknownAny: true,
  style: { singleQuote: false },
});

await mkdir(dirname(OUTPUT), { recursive: true });
// The picker interception must validate the same complete raw value as core.
// Export only this schema's reachable definitions, alongside its generated type.
const definitions = {};
function collect(node) {
  if (!node || typeof node !== "object") return;
  if (typeof node.$ref === "string") {
    const name = node.$ref.replace("#/definitions/", "");
    if (!(name in definitions)) {
      definitions[name] = schema.definitions[name];
      collect(definitions[name]);
    }
  }
  for (const value of Object.values(node)) collect(value);
}
const goSchema = schema.definitions.HotlistGoCommandArgs;
collect(goSchema);
await writeFile(OUTPUT, ts + `\nexport const HOTLIST_GO_ARGUMENT_SCHEMA = ${JSON.stringify({ ...goSchema, definitions })} as const;\n`, "utf8");
console.log(`generated ${OUTPUT} from the quickthorn-api schema snapshot`);
