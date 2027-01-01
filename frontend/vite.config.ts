/// <reference types="vitest/config" />
import { materialIcons } from "./materialIcons";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const apiTarget = process.env.CORANTO_API_TARGET ?? "http://127.0.0.1:3737";

export default defineConfig({
  plugins: [react(), tailwindcss(), materialIcons()],
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      "/api": {
        target: apiTarget,
        ws: true,
        // Keep `changeOrigin: false` so `corantod` sees matching `Host` and
        // `Origin` headers for both local dev and SSH port forwarding.
        changeOrigin: false,
      },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: "./src/test/setup.ts",
    css: false,
  },
});
