/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import solid from "vite-plugin-solid";

export default defineConfig({
  // No HMR runtime under vitest: its virtual `@solid-refresh` id fails to
  // resolve as a file URL on Windows and fails whole .dom test files.
  plugins: [solid({ hot: !process.env.VITEST })],
  // Tauri serves the built assets from disk via `frontendDist`; relative
  // paths are required or the webview resolves them against the wrong root.
  base: "./",
  build: {
    target: "es2022",
    minify: "esbuild",
    // Built like production on purpose: the acceptance run measures frame
    // times, and a sourcemap changes what the JIT sees.
    sourcemap: false,
  },
  test: {
    // `node`, not `jsdom`. The panel's windowing contract — what crosses the
    // IPC boundary, and where the cursor is — is arithmetic, and it is
    // deliberately written as pure functions so it can be tested without a
    // DOM. Pulling in jsdom would let a future test quietly start asserting
    // against a simulated browser instead, which is a slower and much weaker
    // check than the one these tests make.
    environment: "node",
    // One narrow exception, added with the catalogue pane: the files named
    // `*.dom.test.ts` opt into jsdom with their own
    // `@vitest-environment jsdom` docblock. The rule above still stands for
    // everything else — a simulated browser is a weaker check than arithmetic
    // on the real contract. What it buys here is the handful of claims that
    // cannot be made any other way: that a rendered row actually activates,
    // that a refused open actually puts its reason on screen, and that the
    // narrow layout leaves as many header cells as body cells. Source-text
    // greps let all three pass while broken.
    include: ["src/**/*.test.ts", "e2e/**/*.test.ts"],
  },
});
