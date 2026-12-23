import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const server = "http://127.0.0.1:8080";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  // `/assets/` already serves the old embedded files.
  build: { assetsDir: "static" },
  // The Host header is kept, so the server's same-origin check still passes.
  server: {
    proxy: { "/api": server, "/session": server },
    fs: { allow: [".."] },
  },
});
