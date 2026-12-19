// Loaded with `node --import` before a harness file: `import "@mafold/harness"`
// resolves to the SDK the CLI carries (index.mjs beside this file), whatever
// is or isn't installed in the agent's folder — the SDK that speaks this
// CLI's protocol. Every file the harness loads is noted, so the daemon can
// tell when a loop kept alive is running code that changed on disk.
import { registerHooks } from "node:module";

const sdk = new URL("./index.mjs", import.meta.url).href;
const sources = (globalThis.__mafoldSources ??= new Set());

registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "@mafold/harness") return { url: sdk, shortCircuit: true };
    const r = next(specifier, context);
    if (r?.url?.startsWith("file:")) sources.add(r.url);
    return r;
  },
});
