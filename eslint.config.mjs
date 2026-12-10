// Lints `packages/` and the editor consumer fixture under `tests/fixtures/`, not `scripts/`.

import js from "@eslint/js";
import prettier from "eslint-config-prettier/flat";
import globals from "globals";
import tseslint from "typescript-eslint";

// Rest siblings are how these modules omit a key.
const unusedVars = {
  argsIgnorePattern: "^_",
  varsIgnorePattern: "^_",
  ignoreRestSiblings: true,
};

export default tseslint.config(
  {
    ignores: [
      "**/dist/**",
      "**/wasm/**",
      "**/node_modules/**",
      "**/target/**",
      ".local/**",
    ],
  },
  {
    files: ["packages/js/*/src/**/*.{ts,tsx}"],
    extends: [js.configs.recommended, tseslint.configs.recommendedTypeChecked],
    languageOptions: {
      parserOptions: {
        projectService: true,
        tsconfigRootDir: import.meta.dirname,
      },
      globals: { ...globals.browser, ...globals.worker },
    },
    rules: {
      "@typescript-eslint/no-unused-vars": ["error", unusedVars],
      "prefer-const": ["error", { ignoreReadBeforeAssign: true }],
    },
  },
  {
    files: ["packages/js/*/test/**/*.mjs", "packages/js/*/scripts/**/*.mjs"],
    extends: [js.configs.recommended],
    languageOptions: {
      ecmaVersion: 2023,
      sourceType: "module",
      globals: { ...globals.node },
    },
    rules: {
      "no-unused-vars": ["error", unusedVars],
    },
  },
  {
    files: [
      "packages/js/editor/src/**/*.js",
      "tests/fixtures/editor-consumer/*.js",
    ],
    extends: [js.configs.recommended],
    languageOptions: {
      ecmaVersion: 2023,
      sourceType: "module",
      globals: { ...globals.browser, ...globals.worker },
    },
    rules: { "no-unused-vars": ["error", unusedVars] },
  },
  prettier,
);
