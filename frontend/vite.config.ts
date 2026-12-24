import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const server = "http://127.0.0.1:8080";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  // `/assets/` already serves the old embedded files.
  build: { assetsDir: "static" },
  // `changeOrigin: false` keeps the Host header, so the server's same-origin
  // and loopback checks still pass.
  server: {
    proxy: { "/api": { target: server, changeOrigin: false } },
    fs: { allow: [".."] },
  },
});
