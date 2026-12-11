// baseUrl, apiKey and initial are injected into the session-private extension.
export default function (pi) {
  const models = ids => ids.map(id => ({
    id, name: id, reasoning: false, input: ["text"],
    cost: {input: 0, output: 0, cacheRead: 0, cacheWrite: 0},
    contextWindow: 128000, maxTokens: 16384,
  }));
  const register = ids => pi.registerProvider("wmlm", {
    baseUrl, apiKey, api: "openai-completions", models: models(ids),
  });
  register(initial);
  let previous = JSON.stringify(initial);
  let timer;
  let stopped = false;
  async function refresh() {
    try {
      const reply = await fetch(baseUrl + "/models", {
        headers: {Authorization: "Bearer " + apiKey}, signal: AbortSignal.timeout(5000),
      });
      if (!reply.ok || stopped) return;
      const {data} = await reply.json();
      const ids = data.map(entry => entry.id);
      const next = JSON.stringify(ids);
      if (!stopped && next !== previous) {
        register(ids);
        previous = next;
      }
    } catch (error) {
      if (!stopped) console.error("wmlm: could not refresh Pi model list:", error.message);
    } finally {
      if (!stopped) timer = setTimeout(refresh, 1000);
    }
  }
  pi.on("session_start", () => { stopped = false; timer = setTimeout(refresh, 1000); });
  pi.on("session_shutdown", () => { stopped = true; clearTimeout(timer); });
}
