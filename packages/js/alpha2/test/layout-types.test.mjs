import assert from "node:assert/strict";
import { join, resolve } from "node:path";
import test from "node:test";

import ts from "typescript";

const packageDirectory = resolve(import.meta.dirname, "..");

function typeErrors(source) {
  const file = join(packageDirectory, "test/layout-props-check.ts");
  const options = {
    strict: true,
    noEmit: true,
    target: ts.ScriptTarget.ES2022,
    module: ts.ModuleKind.NodeNext,
    moduleResolution: ts.ModuleResolutionKind.NodeNext,
    skipLibCheck: true,
    types: ["node"],
  };
  const host = ts.createCompilerHost(options);
  const isChecked = (name) => resolve(name) === file;
  const getSourceFile = host.getSourceFile.bind(host);
  host.getSourceFile = (name, language, ...rest) =>
    isChecked(name)
      ? ts.createSourceFile(name, source, language)
      : getSourceFile(name, language, ...rest);
  const fileExists = host.fileExists.bind(host);
  host.fileExists = (name) => isChecked(name) || fileExists(name);
  const program = ts.createProgram([file], options, host);
  const checked = program.getSourceFile(file);
  assert.ok(checked, `${file} is not in the program`);
  return [
    ...program.getSyntacticDiagnostics(checked),
    ...program.getSemanticDiagnostics(checked),
  ].map((diagnostic) =>
    ts.flattenDiagnosticMessageText(diagnostic.messageText, "\n"),
  );
}

test("text and box accept the own-text fields the layout model takes", () => {
  assert.deepEqual(
    typeErrors(`
import { box, text } from "../dist/layout.js";

export const clamped = text("A long headline", { font_size: 0.1, line_clamp: { max_lines: 2 } });
export const fitted = text("A long headline", { font_size_fit: { min: 0.04 } });
export const animated = text("Wave", { text_animators: [] });
export const grouped = text("Wave", { text_animator_grouping: "word" });
export const pivoted = text("Wave", { text_animator_pivot: { x: 0.5, y: 0.8 } });
export const heavier = text("Heavy", { embolden: 0.05 });
export const inBox = box({ line_clamp: { max_lines: 3 } });
`),
    [],
  );
});
