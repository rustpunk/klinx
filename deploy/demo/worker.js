// The public demo on Pages. The start page and the editor are files here. Only
// the demo's own requests and the Temporal sample go to the demo host.
const service = "https://demo-klinx.rustpunk.rs";
const sites = ["https://klinx-demo.pages.dev", "https://live-check.klinx-demo.pages.dev"];
const temporalCookie = /^__Secure-klinx-temporal$/;
const policies = {
  "/": "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
  "/demo/": "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
};

function denied(status = 403) {
  return new Response("Demo request unavailable", { status, headers: { "cache-control": "no-store" } });
}

async function page(request, env, path) {
  const file = await env.ASSETS.fetch(request);
  const response = new Response(file.body, file);
  response.headers.set("content-security-policy", policies[path]);
  // The next visit must get the page of the current release.
  response.headers.set("cache-control", "no-cache");
  return response;
}

async function route(request, env) {
  const url = new URL(request.url);
  const { origin, pathname: path } = url;
  const { method } = request;
  if (!sites.includes(origin) || !["GET", "HEAD", "POST"].includes(method)) return denied();
  if (method === "POST" && request.headers.get("origin") !== origin) return denied();
  if (path === "/temporal" || path === "/demo") return Response.redirect(`${origin}${path}/${url.search}`, 308);
  const reads = method !== "POST";
  if (reads && Object.hasOwn(policies, path)) return page(request, env, path);
  if (reads && (path.startsWith("/assets/") || path === "/recordings/" || path === "/explorer/" ||
      /^\/temporal\/(retry|success)\/(traces|logs|metrics)\.pb$/.test(path)))
    return env.ASSETS.fetch(request);
  const demo = !reads && /^\/api\/v1\/demo\/[a-z/-]+$/.test(path);
  const temporal = ["/temporal/", "/temporal/api/latest", "/temporal/api/run"].includes(path) ||
    /^\/temporal\/(?:assets\/[\w.-]+|api\/otlp\/[a-f0-9]+\/(?:logs|metrics|traces))$/.test(path);
  if (!demo && !temporal) return denied(404);

  const target = new URL(path + url.search, service);
  const headers = new Headers();
  if (!reads) headers.set("origin", service);
  for (const name of ["content-type", "x-klinx", "accept"])
    if (request.headers.has(name)) headers.set(name, request.headers.get(name));
  const named = (cookie) => temporalCookie.test(cookie.split("=")[0].trim());
  const cookies = temporal ? (request.headers.get("cookie") ?? "").split(";").filter(named) : [];
  if (cookies.length) headers.set("cookie", cookies.map((c) => c.trim()).join("; "));
  const upstream = await fetch(target, { method, headers, redirect: "manual", body: request.body, cache: "no-store" });
  if (upstream.headers.has("location")) return denied(502);
  const answer = new Headers({ "cache-control": "private, no-store", "referrer-policy": "same-origin",
    "x-content-type-options": "nosniff", "x-robots-tag": "noindex" });
  for (const name of ["content-type", "content-disposition", "content-security-policy", "retry-after"])
    if (upstream.headers.has(name)) answer.set(name, upstream.headers.get(name));
  if (temporal)
    for (const value of upstream.headers.getAll("Set-Cookie"))
      if (named(value) && /; Secure(?:;|$)/i.test(value) && !/;\s*Domain=/i.test(value)) answer.append("set-cookie", value);
  const result = new Response(upstream.body, { status: upstream.status, headers: answer });
  if (!answer.get("content-type")?.startsWith("text/html")) return result;
  // Only the scripts of the page itself, none that a proxy on the way adds.
  return new HTMLRewriter().on("script", {
    element(e) {
      if (!/^\/temporal\/assets\/[\w-]+\.js$/.test(e.getAttribute("src") ?? "")) e.remove();
    },
  }).transform(result);
}

export default {
  async fetch(request, env) {
    try {
      return await route(request, env);
    } catch {
      return denied(502);
    }
  },
};
