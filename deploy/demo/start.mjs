import { readFileSync } from "node:fs";

// Writes the start page of the public demo. It has the editor's colours and no
// script.
const colours = readFileSync(new URL("../../web/src/tokens.css", import.meta.url), "utf8");

// The records of the order_fulfillment sample, as its test run shows them.
const orders = [
  { id: 1, quantity: 5, unit_price: "29.99", product_code: "PROD-A", line_total: "149.95", product: "Widget", level: "urgent", first: true },
  { id: 2, quantity: 10, unit_price: "15.5", product_code: "PROD-B", line_total: "155.0", product: "Gadget", level: "normal" },
  { id: 3, quantity: 2, unit_price: "99.99", product_code: "PROD-X", line_total: "199.98", level: "high", first: true },
  { id: 4, quantity: 1, unit_price: "49.99", product_code: "PROD-A", line_total: "49.99", product: "Widget", level: "low" },
  { id: 5, quantity: 8, unit_price: "12.0", product_code: "PROD-B", line_total: "96.0", product: "Gadget", level: "normal" },
];
const chosen = 3;
const steps = [
  ["orders", "Reads orders.csv", (o) => fields({ quantity: o.quantity, unit_price: o.unit_price, product_code: o.product_code })],
  ["normalize_fields", "Works out new fields", (o) => fields({ line_total: o.line_total })],
  ["product_lookup", "Looks up the product", (o) => o.product
    ? fields({ product_name: o.product })
    : fields({ product_name: "<i>empty</i>" }) + `<p class="miss">No match for ${o.product_code}</p>`],
  ["route_priority", "Splits by priority", (o) => fields({ priority_level: o.level })],
  ["outputs", "Writes two files", (o) => `<p>Ends up in<br><b>${o.first ? "priority_report.json" : "fulfilled_orders.csv"}</b></p>`],
];

function fields(values) {
  return `<dl>${Object.entries(values).map(([name, value]) => `<dt>${name}</dt><dd>${value}</dd>`).join("")}</dl>`;
}

// One line per record. Lines part at the fourth step, where the pipeline splits.
function thread(order, index) {
  const y = 34 + index * 18;
  const together = orders.filter((other) => other.first === order.first);
  const end = (order.first ? 16 : 98) + together.indexOf(order) * 18;
  const start = `M0 ${y}H400`;
  const rest = `M400 ${y}H620C710 ${y} 710 ${end} 800 ${end}H1000`;
  return `<path d="${start}"/><path${order.product ? "" : ' class="missed"'} d="${rest}"/>`;
}

const figure = `<section class="follow" aria-labelledby="follow-title">
<div class="pick"><h2 id="follow-title">Five orders go through a pipeline. Follow one.</h2>
<fieldset><legend>Order</legend>${orders.map(({ id }) =>
  `<label><input type="radio" name="order" id="o${id}"${id === chosen ? " checked" : ""}><span>${id}</span></label>`).join("")}</fieldset></div>
<div class="map"><svg viewBox="0 0 1000 150" preserveAspectRatio="none" aria-hidden="true">
${orders.map((order, index) => `<g>${thread(order, index)}</g>`).join("")}
${orders.map((order, index) => `<g class="chosen for-${order.id}">${thread(order, index)}</g>`).join("")}</svg>
<ol>${steps.map(([name, does, shows]) => `<li><h3>${name}</h3><p class="does">${does}</p>
${orders.map((order) => `<div class="for-${order.id}">${shows(order)}</div>`).join("")}</li>`).join("")}</ol></div>
</section>
<section class="more"><h2>In the demo</h2><dl>
<dt>Follow a record</dt><dd>Pick any record and see its values at every step.</dd>
<dt>Find what went wrong</dt><dd>See how many records were left out, rejected or not matched, and open exactly those.</dd>
<dt>Change a step</dt><dd>Use a form or edit the YAML. Both change the same file.</dd>
<dt>Check your change</dt><dd>Test it, then compare it with the saved version before you keep it.</dd>
</dl></section>`;

const style = `${colours}
@font-face{font-family:Geist;src:url(/assets/geist.woff2) format("woff2");font-weight:100 900;font-display:swap}
@font-face{font-family:"Geist Mono";src:url(/assets/geist-mono.woff2) format("woff2");font-weight:100 900;font-display:swap}
*{box-sizing:border-box}
h1,h2,h3,p,dl,dd,ol,fieldset{margin:0;padding:0}
body{margin:0;min-height:100svh;display:flex;flex-direction:column;background:var(--ground);color:var(--text);font:16px/1.5 Geist,system-ui,sans-serif}
header,main>*,footer{padding-inline:max(20px,(100vw - 1120px)/2)}
header{display:flex;gap:10px;align-items:center;padding-block:14px;font-weight:600;font-size:18px}
header span{font-weight:400}
main{flex:1}
.intro{padding-block:clamp(40px,8vw,88px) clamp(36px,6vw,64px)}
h1{max-width:15ch;font-size:clamp(36px,7vw,68px);line-height:1.02;letter-spacing:-.035em;font-weight:600;text-wrap:balance}
.intro p{max-width:56ch;margin-top:20px;color:var(--text-2);font-size:18px}
.open{display:inline-block;margin-top:28px;padding:11px 24px;border-radius:4px;background:var(--text);color:var(--on-text);font-weight:600;font-size:17px;text-decoration:none}
.open:hover{background:var(--text-2)}
a{color:inherit;text-underline-offset:3px}
:focus-visible{outline:2px solid var(--draft-text);outline-offset:3px}
.intro .terms{margin-top:14px;font-size:14px;color:var(--text-3)}
h2{font-size:20px;line-height:1.3;letter-spacing:-.01em;font-weight:600;text-wrap:balance}
.follow{padding-block:28px 36px;background:var(--surface);border-block:1px solid var(--line-1)}
.pick{display:flex;flex-wrap:wrap;gap:12px 28px;align-items:center;justify-content:space-between;margin-bottom:24px}
fieldset{display:flex;flex-wrap:wrap;align-items:center;gap:6px;border:0;min-width:0}
legend{float:left;margin-right:8px;padding:0;color:var(--text-2)}
label{position:relative;cursor:pointer}
input{position:absolute;inset:0;width:100%;height:100%;margin:0;opacity:0;cursor:pointer}
label span{display:grid;place-items:center;width:44px;height:44px;border:1px solid var(--control-line);border-radius:4px;font:500 15px "Geist Mono",monospace}
label:hover span{background:var(--fill-1)}
input:checked+span{background:var(--text);border-color:var(--text);color:var(--on-text)}
input:focus-visible+span{outline:2px solid var(--draft-text);outline-offset:2px}
.map{position:relative}
svg{display:block}
.map svg{position:absolute;inset:0 0 auto;width:100%;height:150px}
.map path{fill:none;stroke:var(--control-line);stroke-width:1.5;vector-effect:non-scaling-stroke}
.map .chosen path{stroke:var(--text);stroke-width:5}
.map .chosen .missed{stroke:var(--problem)}
.map .chosen{animation:run .9s cubic-bezier(.3,0,.2,1)}
@keyframes run{from{clip-path:inset(-10px 100% -10px 0)}to{clip-path:inset(-10px 0 -10px 0)}}
ol{display:grid;grid-template-columns:repeat(5,minmax(0,1fr));list-style:none}
li{padding:166px 12px 0 14px;border-left:1px solid var(--line-1);min-width:0}
h3{font:600 14px/20px "Geist Mono",monospace;overflow-wrap:anywhere}
.does{color:var(--text-3);font-size:14px;margin-bottom:14px}
li dl{font:14px/20px "Geist Mono",monospace}
li dt{color:var(--text-3)}li dd{margin-bottom:8px;font-weight:600}
li div p{font-size:14px}li b{font:600 13px/20px "Geist Mono",monospace;overflow-wrap:anywhere}
i{font-weight:400}
.miss{width:fit-content;padding:2px 8px;border-radius:4px;background:var(--problem-tint);color:var(--on-problem-tint)}
${orders.map(({ id }) => `.follow:not(:has(#o${id}:checked)) .for-${id}`).join(",")}{display:none}
.more{padding-block:40px 56px}
.more dl{display:grid;grid-template-columns:minmax(0,220px) minmax(0,60ch);gap:0 24px;margin-top:14px}
.more dt{font-weight:600;padding-block:10px}.more dd{color:var(--text-2);padding-block:10px}
footer{padding-block:20px;border-top:1px solid var(--line-1);color:var(--text-2);font-size:14px}
@media (max-width:900px){
.map svg{display:none}
ol{display:block}
li{position:relative;padding:0 0 22px 26px;margin-left:6px;border-left:2px solid var(--control-line)}
li:last-child{border-color:transparent;padding-bottom:0}
li::before{content:"";position:absolute;left:-7px;top:4px;width:12px;height:12px;border-radius:50%;background:var(--surface);box-shadow:inset 0 0 0 2px var(--text)}
.does{margin-bottom:6px}
li dl{display:grid;grid-template-columns:max-content minmax(0,1fr);gap:2px 14px}li dd{margin:0}
.miss{margin-top:6px}
.more dl{display:block}.more dt{padding-block:12px 0}.more dd{padding-block:2px 0}
}
@media (max-width:350px){legend{width:100%}}
@media (prefers-reduced-motion:reduce){.map .chosen{animation:none}}`;

const title = "See what happened to every record";
process.stdout.write(`<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="color-scheme" content="light dark"><link rel="icon" href="data:,">
<title>${title} · Klinx</title>
<style>${style}</style></head>
<body><header>Klinx <span>demo</span></header>
<main><section class="intro"><h1>${title}</h1>
<p>Klinx tests a data pipeline and shows you its records at each step: what was read, what changed, what found no match and where each one went.</p>
<a class="open" href="/demo/">Open the demo</a>
<p class="terms">No sign-up. Use sample data only. Your changes and the files you choose are sent to our server to be tested but not saved, so download anything you want to keep.</p></section>
${figure}</main>
<footer>Also here: <a href="/temporal/">run a Temporal workflow and see its telemetry</a></footer>
</body></html>
`);
