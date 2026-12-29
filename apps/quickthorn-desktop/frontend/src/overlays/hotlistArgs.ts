import { HOTLIST_GO_ARGUMENT_SCHEMA, type HotlistGoCommandArgs } from "../generated/api";

type Schema = {
  $ref?: string; type?: string | readonly string[]; anyOf?: readonly Schema[]; allOf?: readonly Schema[];
  oneOf?: readonly Schema[];
  enum?: readonly unknown[]; properties?: Record<string, Schema>; required?: readonly string[];
  additionalProperties?: boolean; minimum?: number; maximum?: number; format?: string;
};
const definitions: Record<string, Schema> = HOTLIST_GO_ARGUMENT_SCHEMA.definitions;
const supported = new Set(["$ref", "type", "anyOf", "allOf", "oneOf", "enum", "properties", "required", "additionalProperties", "minimum", "maximum", "format", "description", "title", "default", "definitions"]);

/** Small interpreter for the generated ordinary Go contract, never a second field list. */
function matches(value: unknown, schema: Schema | undefined): boolean {
  // Schema evolution must never silently bypass a new assertion. Core remains
  // the final validator when this narrow interpreter cannot classify a value.
  if (!schema || Object.keys(schema).some(key => !supported.has(key))) return false;
  if (schema.format && schema.format !== "uint64") return false;
  if (schema.$ref) return matches(value, definitions[schema.$ref.replace("#/definitions/", "")]!);
  if (schema.anyOf && !schema.anyOf.some(part => matches(value, part))) return false;
  if (schema.oneOf && schema.oneOf.filter(part => matches(value, part)).length !== 1) return false;
  if (schema.allOf && !schema.allOf.every(part => matches(value, part))) return false;
  if (schema.enum && !schema.enum.includes(value)) return false;
  const types = typeof schema.type === "string" ? [schema.type] : schema.type;
  if (types && !types.some(type => {
    if (type === "null") return value === null;
    if (type === "integer") return typeof value === "number" && Number.isInteger(value);
    if (type === "object") return typeof value === "object" && value !== null && !Array.isArray(value);
    return typeof value === type;
  })) return false;
  if (typeof value === "number" && (!Number.isFinite(value)
    || (schema.format === "uint64" && (value < 0 || value >= 2 ** 64))
    || (schema.minimum !== undefined && value < schema.minimum)
    || (schema.maximum !== undefined && value > schema.maximum))) return false;
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    const record = value as Record<string, unknown>;
    if (schema.required?.some(key => !Object.hasOwn(record, key))) return false;
    for (const [key, child] of Object.entries(record)) {
      const property = schema.properties && Object.hasOwn(schema.properties, key) ? schema.properties[key] : undefined;
      if (property ? !matches(child, property) : schema.additionalProperties === false) return false;
    }
  }
  return true;
}

export function isHotlistGoArgs(value: unknown): value is HotlistGoCommandArgs {
  return matches(value, HOTLIST_GO_ARGUMENT_SCHEMA);
}
