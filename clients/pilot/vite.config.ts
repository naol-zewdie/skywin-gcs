import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// In development the core runs separately on 127.0.0.1:8710; Vite proxies the API to it.
// In the field the core serves the built station itself (static_dir in station.yaml).
export default defineConfig({
  plugins: [react()],
  server: {
    port: 5180,
    strictPort: true,
    proxy: {
      "/ws": { target: "ws://127.0.0.1:8710", ws: true },
      "/api": { target: "http://127.0.0.1:8710" },
      "/maps": { target: "http://127.0.0.1:8710" },
    },
  },
  build: { chunkSizeWarningLimit: 1500 },
});
