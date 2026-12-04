import { resolve } from "node:path";
import { defineConfig } from "vite";

export default defineConfig({
  server: { proxy: { "/api": "http://localhost:3000" } },
  build: {
    rollupOptions: {
      input: {
        main: resolve(__dirname, "index.html"),
        chat: resolve(__dirname, "chat.html"),
        owner: resolve(__dirname, "owner.html"),
        inventory: resolve(__dirname, "inventory.html"),
        database: resolve(__dirname, "database.html"),
      },
    },
  },
});
