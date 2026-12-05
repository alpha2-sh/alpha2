import { cpSync, rmSync } from "node:fs";
import { join } from "node:path";

const target = join(import.meta.dirname, "..", "schema");
rmSync(target, { recursive: true, force: true });
cpSync(join(import.meta.dirname, "..", "..", "..", "..", "schema"), target, {
  recursive: true,
});
