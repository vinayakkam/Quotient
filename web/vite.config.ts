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
        dashboard: resolve(__dirname, "dashboard.html"),
        approvals: resolve(__dirname, "approvals.html"),
        enquiries: resolve(__dirname, "enquiries.html"),
        orders: resolve(__dirname, "orders.html"),
        customers: resolve(__dirname, "customers.html"),
        approval: resolve(__dirname, "approval.html"),
        login: resolve(__dirname, "login.html"),
        portal: resolve(__dirname, "portal.html"),
        data: resolve(__dirname, "data.html"),
        editQuote: resolve(__dirname, "edit-quote.html"),
        catalog: resolve(__dirname, "catalog.html"),
        database: resolve(__dirname, "database.html"),
        metrics: resolve(__dirname, "metrics.html"),
        audit: resolve(__dirname, "audit.html"),
      },
    },
  },
});
