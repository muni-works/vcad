import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    // `tsc` compiles src/__tests__ into dist/__tests__ (tsconfig includes all
    // of src so the tests are typechecked). Vitest <= 3 excluded dist/ by
    // default; since v4 only node_modules and .git are excluded, so without
    // this every test would run twice: once from src and once from the
    // compiled copy in dist.
    include: ["src/**/*.test.ts"],
  },
});
