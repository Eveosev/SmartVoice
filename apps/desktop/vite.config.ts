import { resolve } from "node:path";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react()],
  base: "./",
  clearScreen: false,
  build: {
    rollupOptions: {
      input: {
        main: resolve(__dirname, "src/windows/main/index.html"),
        overlay: resolve(__dirname, "src/windows/recording-overlay/index.html"),
        ask: resolve(__dirname, "src/windows/ask-card/index.html"),
      },
    },
  },
  server: {
    port: 1420,
    strictPort: true,
  },
});
