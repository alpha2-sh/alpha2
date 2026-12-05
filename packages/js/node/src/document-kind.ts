import type { DiagnoseDocument } from "./index.js";

export function documentKind(text: string): DiagnoseDocument {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    value = undefined;
  }
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    const fields = value as Record<string, unknown>;
    if ("schema_version" in fields && "timeline" in fields) return "project";
    if ("template" in fields) return "template";
    if (
      typeof fields.abi === "string" &&
      fields.abi.startsWith("alpha2-plugin/")
    )
      return "plugin_manifest";
    return "spec";
  }
  if (/"schema_version"\s*:/.test(text) && /"timeline"\s*:/.test(text))
    return "project";
  if (/"template"\s*:/.test(text)) return "template";
  if (/"abi"\s*:\s*"alpha2-plugin\//.test(text)) return "plugin_manifest";
  return "spec";
}
