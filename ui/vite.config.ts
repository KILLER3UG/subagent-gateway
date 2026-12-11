import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  server: {
    proxy: {
      "/jobs": "http://127.0.0.1:8077",
      "/providers": "http://127.0.0.1:8077",
      "/models": "http://127.0.0.1:8077",
      "/events": "http://127.0.0.1:8077",
      "/health": "http://127.0.0.1:8077",
      "/reviews": "http://127.0.0.1:8077",
    },
  },
});
