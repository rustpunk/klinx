import { defineConfig } from "vite";

// The server's content policy allows fonts from its own origin only, so no
// asset may be inlined as a data URL.
export default defineConfig({ build: { assetsInlineLimit: 0 } });
