import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// In development skywin-server runs separately on 127.0.0.1:8720; Vite proxies the API to it.
// In production the server serves the built pages itself (web_dir in server.yaml).
export default defineConfig({
  plugins: [react()],
  server: {
    port: 5181,
    strictPort: true,
    proxy: { "/api": { target: "http://127.0.0.1:8720" } },
  },
});
