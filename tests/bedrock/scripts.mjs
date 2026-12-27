// Node 22.15+ can run the shipped add-on modules unchanged, substituting only the game API.
import { registerHooks } from "node:module";

export async function importScript(filename, server) {
  const scripts = new URL("../../assets/minecraft/bedrock_addon/scripts/", import.meta.url);
  const stub = `export const { ${Object.keys(server).join(", ")} } = globalThis.bedrockServer;`;
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      if (specifier === "@minecraft/server") {
        return { url: "data:text/javascript," + encodeURIComponent(stub), shortCircuit: true };
      }
      return next(specifier, context);
    },
  });
  globalThis.bedrockServer = server;
  try {
    return await import(new URL(filename, scripts));
  } finally {
    hooks.deregister();
    delete globalThis.bedrockServer;
  }
}
